# Adopt the bounded Hyper owner transport in Inventory

The [Backend #558 merge][backend], `858a0e16cb0e6da3154713ebe94840ae95297f8d`,
already uses the SDK Sales and Procurement async clients and the Manufacturing
v1 preview DTOs. Replace the plumbing in [Inventory's `owner_http.rs`][owner]
in a separate Backend PR under [Backend #511][tracking].

## Opt in at the consuming workspace

Enable `features = ["hyper-transport"]` on the consuming service's
`erp4us-owner-http` dependency at the reviewed exact SDK Git revision. The
feature is off by default. `hyper_transport::Peer::new(address, host, deadline)`
accepts a configured TCP `host:port` and separate HTTP `Host` authority.
Construct peers from the service's configuration or fixed internal endpoints.
Use private connections where plaintext HTTP is appropriate; use the abstract
adapter for deployments requiring TLS, custom headers or proxy policy.

Bind the SDK `Scope` from Inventory's verified identity (`tenant` and
`organization`) and forward the original verified `Authorization` header.
`Scope` selects the scope; the owner independently checks its grants. The
transport sends the original bearer as sensitive, adds each selector once and
uses only the configured destination. Paths come from owner operations; never
pass browser-supplied paths, hosts or full URLs. GET queries are flat objects
of unencoded strings, numbers or booleans. The adapter form-encodes them once,
without changing the already encoded path. POST takes JSON with no query.

Keep Inventory's three-second deadline across connect, handshake, response and
body collection. Dropping the exchange aborts the HTTP driver and closes its
socket; a blocking OS name lookup already started by Tokio may still finish.
The adapter applies the operation's byte ceiling before decoding with no
decompression, redirects, caching or retries. It preserves the numeric status
and each initial `Content-Type` and `Cache-Control` value separately. It
doesn't expose `Location` or trailers. Pass `&[200]` for Inventory so other
statuses are returned without waiting for their bodies.

```rust
// In Receiver::fetch, after Inventory authorization:
let peer = erp4us_owner_http::hyper_transport::Peer::new(
    procurement_address, "procurement", std::time::Duration::from_secs(3),
).map_err(|_| UNAVAILABLE)?;
let transport = erp4us_owner_http::AsyncScopedTransport::new(
    self.owner_scope(),
    |scope, request, max_bytes| peer.send(&self.bearer, scope, request, max_bytes, &[200]),
);
let source = erp4us_procurement::AsyncClient::with_transport(transport)
    .receipt_source(plan)
    .await
    .map_err(|error| match error {
        Error::Read(ReadError::Owner(OwnerError::Forbidden)) => StatusCode::FORBIDDEN,
        Error::Read(ReadError::Owner(OwnerError::NotFound)) => StatusCode::NOT_FOUND,
        _ => UNAVAILABLE,
    })?;
```

## Replace the wire calls at their existing boundaries

- **Located Sales admission** ([`read_confirmed`][sales]): use
  `erp4us_sales::AsyncClient::with_transport(transport).order(order).await`.
  Build the peer from `INVENTORY_SALES_ADMISSION_PEER`, using that same
  authority for both `address` and `host`.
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
  `procurement:8094` peer in `Owner::fetch` (retain `Host: procurement`).
  The SDK supplies a 16 KiB collection limit and requires one
  `Content-Type: application/json` and one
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
  checkpoint and timing proofs. The test-only `fetch_exact` for the Procurement
  **v3** exact-unit source keeps its own contract and metadata check.
- **Manufacturing gross preview** ([`fetch_pinned`][material-plan]): build the
  request with `Request::encode(Method::Post, GROSS_REQUIREMENTS_PATH.into(),
  Some(&demand))`, where `demand` is the existing `GrossRequirementsDemand`.
  Call `peer.send(&verified_bearer, scope, request, 256 * 1024, &[200])` with
  the internal `manufacturing:8090` peer and `Host: manufacturing`.
  Decode the 200 body as `GrossRequirements` from the
  [canonical v1 preview][manufacturing]. This is distinct from the BOM v1.1
  explosion. It carries the echoed SKU/revision/demand, pinned tree and whole-EA
  materials. Keep Inventory's status mapping, echoed-demand validation and
  local tree/quantity/stock checks when converting to the netting inputs.

Use a different adapter for contracts needing response headers beyond these
two, `Location`, specialized request headers (for example preconditions),
methods other than GET/JSON POST or query arrays. The Procurement service's
[owner HTTP adapter][procurement-adapter] currently gives its callers the full
header map and manages its deadline at the caller; verify those call sites
before migrating it. The [BOM v1.1 reads][bom] use a separate body policy to
retain structured owner problems.

## Evidence, pinning and rollback

The focused rehearsal uses real loopback sockets with synthetic responses and
Inventory's Hyper/Tokio declarations from [the #554 fixture pin][fixture],
which match #558. It verifies the original Backend lock digest, permits only a
subset of its locked registry packages and checks the exact SDK Git source for
all SDK crates in the fixture.
The synthetic responder also enables Tokio's `io-util` for its wire I/O.
It exercises same-bearer and exact-scope forwarding, absence and invalid
response metadata, status preservation, redirects, byte ceilings during
streaming, deadlines and caller cancellation. It also checks the JSON preview
POST, BOM cursor encoding and bounded conflict evidence using the
[same test][adapter]. The responder does not start business owners or prove
their authorization or Inventory's storage behavior.

```sh
# Local Git repository containing the exact #554 fixture pin.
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

[backend]: https://github.com/erp4us-org/erp4us/commit/858a0e16cb0e6da3154713ebe94840ae95297f8d
[tracking]: https://github.com/erp4us-org/erp4us/issues/511
[fixture]: https://github.com/erp4us-org/erp4us/commit/dfa24ecad6dd9d2ef7d6705e67e0b1fcaa4f3888
[adapter]: ../../tests/integration/async_owner_reads_adapter.rs
[owner]: https://github.com/erp4us-org/erp4us/blob/858a0e16cb0e6da3154713ebe94840ae95297f8d/services/inventory/src/owner_http.rs
[sales]: https://github.com/erp4us-org/erp4us/blob/858a0e16cb0e6da3154713ebe94840ae95297f8d/services/inventory/src/warehouse/order_admission/sales.rs#L71
[receiver]: https://github.com/erp4us-org/erp4us/blob/858a0e16cb0e6da3154713ebe94840ae95297f8d/services/inventory/src/receipt/source/owner.rs
[application]: https://github.com/erp4us-org/erp4us/blob/858a0e16cb0e6da3154713ebe94840ae95297f8d/services/inventory/src/receipt/application.rs
[source]: https://github.com/erp4us-org/erp4us/blob/858a0e16cb0e6da3154713ebe94840ae95297f8d/services/inventory/src/receipt/source.rs
[procurement]: https://github.com/erp4us-org/erp4us/blob/858a0e16cb0e6da3154713ebe94840ae95297f8d/contracts/openapi/procurement-v1.yaml#L918-L947
[material-plan]: https://github.com/erp4us-org/erp4us/blob/858a0e16cb0e6da3154713ebe94840ae95297f8d/services/inventory/src/material_plan.rs#L356
[manufacturing]: https://github.com/erp4us-org/erp4us/blob/858a0e16cb0e6da3154713ebe94840ae95297f8d/contracts/openapi/manufacturing-v1.yaml#L71-L115
[procurement-adapter]: https://github.com/erp4us-org/erp4us/blob/858a0e16cb0e6da3154713ebe94840ae95297f8d/services/procurement/src/owner_http.rs
[bom]: ../../crates/erp4us-manufacturing/README.md#adopt-on-the-existing-bom-paths
