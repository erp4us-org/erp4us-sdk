# Adopt awaitable owner reads in Inventory

The public Backend baseline is [the #554 merge][backend],
`dfa24ecad6dd9d2ef7d6705e67e0b1fcaa4f3888`. The existing Sales call already
uses the SDK `Order` DTO; the Procurement v1 source call still decodes its own
wire types. Adopt the clients in a separate Backend PR under [Backend #511][tracking].

## Reuse the bounded Hyper exchange

Use `erp4us_owner_http::AsyncScopedTransport` for each owner peer. Bind
the SDK `Scope` from the verified Inventory identity (`tenant` and
`organization`), and capture the configured peer and original bearer in the
adapter. `Scope` only selects the scope: the owner independently authorizes
the caller. The adapter sends the same bearer and `scope.headers()` exactly
once, with an origin-form request and an operator-selected `Host`.

The transport awaits the adapter directly. Retain the three-second deadline
around connect, handshake, response and body collection. Retain the
connection's `JoinSet` in the same future so timeout or caller cancellation
aborts the connection driver. Apply the operation's `max_bytes` with
`http_body_util::Limited` while collecting; the SDK also checks the collected
size before decoding. Route once, with no redirects, caching or retries. Keep
the bearer sensitive and map network errors to redacted categories.

The existing Hyper response can be split using `into_parts()`. Populate
`ResponseWithMetadata` with the status and bytes, and capture all initial
`Content-Type` and `Cache-Control` values from `HeaderMap::get_all` with
`HeaderValue::as_bytes`. Preserve absence, duplicates and combined values as
received from Hyper. Discard non-200 bodies; the clients map status before
validating the successful reply. The [loopback adapter][adapter] demonstrates
this exchange with the Backend's existing HTTP dependencies.

```rust
// Inside the existing async handler, after Inventory authorization:
let scope = erp4us_owner_http::Scope {
    tenant_id: identity.tenant,
    organization_id: identity.organization,
};
let transport = erp4us_owner_http::AsyncScopedTransport::new(
    scope,
    |scope, request, max_bytes| peer.get(scope, request, max_bytes),
);
let source = erp4us_procurement::AsyncClient::with_transport(transport)
    .receipt_source(stored_plan_id)
    .await?;
```

## Replace the wire calls at their existing boundaries

- **Located Sales admission** ([`read_confirmed`][sales]): use
  `erp4us_sales::AsyncClient::with_transport(transport).order(order).await`.
  This builds the v1 GET, requires exact JSON and the returned order ID, and
  supplies the existing 32 KiB collection limit. Keep Inventory's `eligible`
  checks for the line, confirmed revision, shipment terms, item and requested
  quantity. Keep Sales `Forbidden` and `NotFound` mapped to 403 and 404;
  other upstream failures remain 503. Re-run the existing owner tests for
  scope/grant denial, outage without an Inventory write, and recovery/replay.
- **Procurement v1 receipt source** ([`Receiver::fetch`][receiver] via
  [`Owner::fetch`][application]): preserve `Receiver::verify`/`verify_read`,
  including the verified actor, Inventory grant and canonical scope headers.
  Use the stored plan and `AsyncClient::receipt_source` with the existing
  configured Procurement peer. The SDK supplies a 16 KiB collection limit and
  requires exactly one `Content-Type: application/json` and one
  `Cache-Control: no-store` on 200, per the [v1 owner contract][procurement].
  Missing, wrong, repeated or combined values fail closed with distinct
  missing versus invalid metadata errors. The synchronous body-only
  `Client::receipt_source` and `PurchaseReceiptSource::decode` remain available
  for callers that check HTTP metadata themselves.
- **Select receipt evidence** ([`receipt/source.rs`][source]): use
  `source.line(PurchaseLineKey { purchase_order_id, purchase_line_id })` with
  both selected IDs. Missing tuples stay 404. Construct `Selected`/`IssuedLine`
  with Inventory's verified actor and scope, stored plan, source SKU and
  revision, and `ordered_pieces.get()` (bounded to 1,000,000 EA). Keep
  upstream 403/404; an upstream 401, invalid source/metadata or transport
  failure remains 503 after Inventory authentication. The owner still checks
  its source grant and separation of duties. This issuance snapshot provides
  neither permission to post nor a balance. Re-run receipt posting, intent,
  checkpoint and timing proofs. `fetch_exact` for the different Procurement
  **v3** exact-unit source keeps its own contract and metadata check.
- **Manufacturing gross preview** ([`fetch_pinned`][material-plan]): build the
  JSON body with `GrossRequirementsDemand::new` and send it as a POST to
  `GROSS_REQUIREMENTS_PATH` with the existing async adapter and 256 KiB cap.
  Decode the 200 body as `GrossRequirements` from the
  [canonical v1 preview][manufacturing]. This is distinct from the BOM v1.1
  explosion. It carries the echoed SKU/revision/demand, pinned tree and whole-EA
  materials. Keep Inventory's status mapping, echoed-demand validation and
  local tree/quantity/stock checks when converting to the netting inputs.

## Evidence, pinning and rollback

The focused rehearsal uses real loopback sockets with synthetic responses and
Inventory's Hyper/Tokio dependency declarations at the Backend pin. It verifies
the original Backend lock digest, permits only a subset of its locked registry
packages and checks the exact SDK Git source for all SDK crates in the fixture.
The synthetic responder also enables Tokio's `io-util` for its wire I/O.
It exercises same-bearer and exact-scope forwarding, absence and invalid
response metadata, status preservation, redirects, byte ceilings during
streaming, deadlines and caller cancellation. It does not start business
owners or prove their authorization or Inventory's storage behavior.

```sh
# Local Git repository containing the public Backend merge above.
export CARGO_TARGET_DIR="$TMPDIR/sdk-owner-http-target"
export CARGO_NET_GIT_FETCH_WITH_CLI=true
python3 -B tests/integration/async_owner_reads.py "$OWNER_CHECKOUT" "$(git rev-parse HEAD)"
```

Use the reviewed merged SDK SHA as the common Cargo Git `rev` for the adopting
Backend workspace; add only the needed direct SDK dependencies. Regenerate
and review `Cargo.lock` alongside the pins, retain the Backend's root nkeys
patch, and verify exact sources with `cargo metadata --locked --format-version 1`
and the affected locked Inventory tests. Roll back the call sites, Cargo
declarations and lock together; the receipt store needs no data conversion.

[backend]: https://github.com/erp4us-org/erp4us/commit/dfa24ecad6dd9d2ef7d6705e67e0b1fcaa4f3888
[tracking]: https://github.com/erp4us-org/erp4us/issues/511
[adapter]: ../../tests/integration/async_owner_reads_adapter.rs
[sales]: https://github.com/erp4us-org/erp4us/blob/dfa24ecad6dd9d2ef7d6705e67e0b1fcaa4f3888/services/inventory/src/warehouse/order_admission/sales.rs#L77
[receiver]: https://github.com/erp4us-org/erp4us/blob/dfa24ecad6dd9d2ef7d6705e67e0b1fcaa4f3888/services/inventory/src/receipt/source/owner.rs
[application]: https://github.com/erp4us-org/erp4us/blob/dfa24ecad6dd9d2ef7d6705e67e0b1fcaa4f3888/services/inventory/src/receipt/application.rs
[source]: https://github.com/erp4us-org/erp4us/blob/dfa24ecad6dd9d2ef7d6705e67e0b1fcaa4f3888/services/inventory/src/receipt/source.rs
[procurement]: https://github.com/erp4us-org/erp4us/blob/dfa24ecad6dd9d2ef7d6705e67e0b1fcaa4f3888/contracts/openapi/procurement-v1.yaml#L918-L947
[material-plan]: https://github.com/erp4us-org/erp4us/blob/dfa24ecad6dd9d2ef7d6705e67e0b1fcaa4f3888/services/inventory/src/material_plan.rs#L351
[manufacturing]: https://github.com/erp4us-org/erp4us/blob/dfa24ecad6dd9d2ef7d6705e67e0b1fcaa4f3888/contracts/openapi/manufacturing-v1.yaml#L71-L115
