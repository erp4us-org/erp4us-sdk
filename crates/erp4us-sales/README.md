# Sales HTTP v1 client

The transport-independent `erp4us-sales` crate follows the
[Sales v1 OpenAPI at Backend #541](https://github.com/erp4us-org/erp4us/blob/29ceaf5fad9fc18873546e66048e29fcd62c872e/contracts/openapi/sales-v1.yaml)
and the [quotation adoption contract](https://github.com/erp4us-org/erp4us/blob/29ceaf5fad9fc18873546e66048e29fcd62c872e/contracts/sales-quotation-v1.md).
Sales owns the snapshots, eligibility decisions, numbering and transactions.
The SDK preserves pieces and EUR values as exact wire strings.

For the additive multi-line Sales routes, see the [partial fulfillment guide](../../docs/migration/partial-fulfillment.md).

- Use `Client::create_draft` with a caller-generated order ID, then
  `Client::order` for the latest v1 snapshot.
- Use `Client::confirm` with a caller-generated command ID and the original
  revision. Save the exact command, order ID, scope and verified actor for
  deliberate replay after an uncertain result. Each call invokes the adapter
  once. A confirmation does not mean Inventory admitted the order or the broker
  acknowledged its event.
- Use `Client::directory` with no filter or one exact order number, order ID,
  customer ID, customer code or SKU. `Client::next_page` keeps the original
  scope, filter and page size and uses the exclusive cursor. Pages are live.
- Read the current number by technical ID through the directory. A present
  number is scoped; a null number and `OrderState::Draft` describe a draft,
  while a null number on a confirmed order denotes a legacy confirmation.
  The ordinary order detail body does not report numbering.

The adapter supplies the verified identity and the two scope headers, uses a
trusted Sales endpoint, encodes the query once, bounds deadlines and response
size, and disables redirects, caching and automatic write retries. Capture
every `Sales-Order-Number` occurrence, case-insensitively, in
`SalesResponse::order_number_headers`. A legacy confirmation has no header.
Sales enforces authorization: its v1 order bodies have no scope or actor to
echo back to the SDK. Log error categories only.

## Combined order directory and business-number lookup

Use the [Sales OpenAPI at Backend #597](https://github.com/erp4us-org/erp4us/blob/23f001dcd93d58f73486540f0842e2a88fd8648f/contracts/openapi/sales-v1.yaml)
and the [order directory contract](https://github.com/erp4us-org/erp4us/blob/23f001dcd93d58f73486540f0842e2a88fd8648f/contracts/sales-order-directory-v1.md).
The combined route uses `sales.order.read` under the caller's verified tenant
and organization. It includes partial-delivery orders when Sales enables
`ERP4US_PARTIAL_FULFILLMENT_REFERENCE`. The original `Client::directory` and
its UUID pagination remain available for single-line orders.

```rust,ignore
let sales = AsyncClient::with_transport(AsyncScopedTransport::new(
    scope,
    |scope, request, cap| peer.send(&bearer, scope, request, cap, &[200, 409]),
));
let number: OrderNumber = "SO-00000042".parse()?;
let found = sales.lookup_order_number(&number).await?;

let query = CombinedDirectoryQuery::new(Some(DirectoryFilter::Sku("NM-1000".into())), Some(25))?;
let first = sales.combined_directory(&query).await?;
let next = sales.next_combined_page(&first).await?;
```

- Lookup is exact and case-sensitive. `Ok(None)` means no visible match.
  `Error::AmbiguousOrderNumber` means Sales returned `409` with its ambiguity
  code. The SDK selects no row. Authentication, authorization and storage
  unavailability have distinct error variants.
- A query accepts one exact number, order UUID, customer UUID, customer code,
  or SKU (any saved line), or no filter. Page size is 1–50, default 25. For
  non-number searches, continue with the same page and scope. The SDK preserves
  the filter and limit, passing through the opaque owner cursor. Pages are live.
- Key rows by `(kind, order.id)`. `Legacy` holds an `Order`; a null number
  distinguishes a draft or pre-numbering confirmation according to `OrderState`.
  `PartialDelivery` holds a `PartialOrder`; the wrapper number agrees with the
  detail state. Use `AsyncClient::order` or `AsyncClient::partial_order` for the
  respective detail. Neither confirmation state reports fulfillment.

The adapter supplies the verified bearer, applies bounded connection and
exchange deadlines, and enforces the SDK's 2 MiB response ceiling while
collecting. Both JSON response statuses (`200` and `409`) require a single
`Content-Type: application/json` and `Cache-Control: no-store`. The SDK sends
one request per call. The `sales-directory-owner` CI job exercises the exact
Git consumer against the pinned Sales and disposable MongoDB owners; the
`contracts` job validates [the synthetic fixtures](../../contracts/examples/sales-order-directory-v1.json)
against the independently pinned OpenAPI and referenced profile schema.

## Quotation to order

- Create a quotation with `Client::create_quotation`, a stable caller-generated
  UUID and a one-line `OfferInput`. Sales resolves the customer, product and
  price. Use `Client::update_quotation` to replace a draft offer with fresh
  snapshots at the displayed revision. Exact creation replay by the original
  actor returns the original draft; use `Client::quotation` for current state.
- Use `Client::quotations` and `Client::next_quotation_page` for live scoped
  pages. Use `Client::issue_quotation` to freeze a draft with an exclusive
  RFC 3339 deadline. `QuotationState` carries the observed lifecycle and
  evidence, including the scoped `SQ` number after issuance. Sales evaluates
  expiry; the SDK uses the returned state. Use `Client::record_decision` with
  `Decision::Accepted` or `Decision::Declined` and the displayed issued revision.
- Use `Client::convert_quotation` with the accepted revision and stable command
  and order IDs. Preserve the exact command, quotation ID, scope and verified
  actor. The order draft contains `source_quotation` with the quotation ID,
  number and accepted revision. Older and ordinary orders omit that field.
  Rust callers constructing `Order` literals set `source_quotation: None` for
  ordinary orders. Order confirmation remains a separate command and is where
  Sales assigns the `SO` number.

On `409`, reload the quotation and present the current owner data. After a
timeout, unavailable owner or unusable write response, a write may already
have committed. Read the quotation after an uncertain edit, issue or decision
before offering a new action. After uncertain conversion, read the quotation
and follow its `conversion.order_id` through `Client::order` for the current
order. Exact conversion replay returns the original draft even when the
current order is confirmed. Each write invokes the adapter once.

Use an owner that implements the quotation contract and grant the chosen
`sales.quotation.*` permissions explicitly. Conversion also requires
`sales.order.draft.create`; order read and confirmation grants are separate.
Quotation drafts require the existing upstream customer and product reads.

## Ship-complete dispatch preview

Use the [proposed Sales v1 dispatch routes][dispatch-openapi] only on an owner
with the [execution preview][dispatch-contract] enabled. Both operations use
the exact technical order and line IDs. `AsyncClient::dispatch` requires
`sales.order.read`; `AsyncClient::request_dispatch` also requires
`sales.order.dispatch` and the owner's configured dispatcher binding. Use the
selected tenant and organization from verified caller context and forward
that caller's bearer. The selectors and the SDK types grant no access.

Build `RequestDispatch` from the reviewed confirmed order revision, the full
whole-EA quantity, and a stable caller-generated command ID. Sales checks
current authorization and persisted ship-complete eligibility. Save the IDs,
complete body, scope and verified actor before sending. `202 Accepted` means
Sales saved one **pending** intent and its Inventory command. A deliberate,
identical replay by the original authorized actor returns `200 Replayed` with
the current state. `Error::DispatchConflict` distinguishes stale revision,
ineligible line, non-full quantity and a conflicting command or actor.

The shared `AsyncScopedTransport` passes the response limit to the configured
Sales peer, which enforces that limit and its configured deadline. For
example, with `erp4us-owner-http/hyper-transport`
and an existing `Peer` and verified bearer:

```rust,ignore
let sales = AsyncClient::with_transport(AsyncScopedTransport::new(
    scope,
    |scope, request, cap| peer.send(&bearer, scope, request, cap, &[200, 202, 409]),
));
let dispatch = sales.dispatch(order_id, line_id).await?;
```

Each call sends once. A transport failure, `503`, or unusable write response
is `DispatchOutcomeUnknown`. If the caller cancels an in-flight write, its
outcome may likewise be unknown. Read the original line before deciding what
to do; if replay is needed, reuse the exact saved command and context, with
no automatic or replacement write. A `404` is a scoped observation of no
visible record at read time, not proof that an in-flight request rolled back.

`Pending` means Sales has not accepted a matching Inventory result. The
owner publishes no terminal `failed` state; a rejected or quarantined
Inventory command can leave Sales pending. `Shipped` records the Inventory
posting ID and time. It attests to stock posting only. Partial fulfillment
and backorders are separate work in [Backend #587][partial]; neither carrier
handoff nor customer receipt can be inferred from this API.

### Corroborate the stock posting

If Sales reports `Shipped`, use a separately authorized Inventory
`Client::extended_journal` read in the **same verified scope** and the
warehouse selected from trusted Inventory context. The journal requires
`inventory.warehouse-stock.journal.read`. Sales does not return a warehouse
ID, and the journal does not echo the Sales order/line or scope. The shared
references are the dispatch ID and the Inventory posting ID:

```rust,ignore
if let DispatchState::Shipped { posting_id, posted_at } = &dispatch.state {
    let line = &dispatch.snapshot;
    let posting = erp4us_warehouse::DispatchPosting {
        dispatch_id: line.dispatch_id,
        posting_id: *posting_id,
        sku: &line.sku,
        product_revision: &line.product_revision,
        quantity: erp4us_warehouse::Each::try_from(line.pieces.as_str().to_owned())?,
        posted_at,
    };
    let corroborated = page.rows.iter().any(|row| row.matches_dispatch_posting(&posting));
}
```

The matcher checks both IDs, pinned SKU/revision, the entire signed EA debit,
and the posting instant. Follow the journal's `next` values within the
original scope and warehouse. A denied read, a missing match or a historical
row without both references leaves the journal evidence unverified; it does
not override Sales. The two reads are separate observations.

### Dispatch owner evidence pin

Dispatch targets Backend `main` at
[`2f374404ce21b405cd0099e9145c2f76b3d0694e`][dispatch-owner].
The [owner's `Cargo.lock`][dispatch-lock] SHA-256 is
`76d43016f755f8889fe1a5126c591b8e76a18909072206ea132fe43fbe233a4b`.
The owner's manifest and lock retain their SDK Git pin
`93fa8298c4cf6ef27f7d9200e773cb92b4dcfebd`.
The SDK tests use the byte-identical [owner HTTP example][dispatch-example].

The exact Backend revision passed the [locked Rust suite][dispatch-rust],
including Sales HTTP scope and actor checks, the [real replica-set proof][dispatch-intent]
of one saved intent after an uncertain insert and relay restart, and the
[joined owner proof][dispatch-joined] of the debit and Sales readback across
JetStream restarts. These are owner results. The SDK's focused tests cover the
HTTP adapter boundary (including a lost response over a loopback socket in
the pinned HTTP consumer test) and matching Warehouse journal rows. They do
not connect the new SDK calls to those live owners.

[dispatch-owner]: https://github.com/erp4us-org/erp4us/commit/2f374404ce21b405cd0099e9145c2f76b3d0694e
[dispatch-openapi]: https://github.com/erp4us-org/erp4us/blob/2f374404ce21b405cd0099e9145c2f76b3d0694e/contracts/openapi/sales-v1.yaml#L308-L364
[dispatch-contract]: https://github.com/erp4us-org/erp4us/blob/2f374404ce21b405cd0099e9145c2f76b3d0694e/contracts/dispatch-preview-v1.md
[dispatch-lock]: https://github.com/erp4us-org/erp4us/blob/2f374404ce21b405cd0099e9145c2f76b3d0694e/Cargo.lock
[dispatch-example]: https://github.com/erp4us-org/erp4us/blob/2f374404ce21b405cd0099e9145c2f76b3d0694e/contracts/examples/sales/novamotion-ship-complete-v1.json
[dispatch-rust]: https://github.com/erp4us-org/erp4us/actions/runs/49128002759/job/151124214688#step:5:1
[dispatch-intent]: https://github.com/erp4us-org/erp4us/actions/runs/49128002759/job/151124214688#step:14:1
[dispatch-joined]: https://github.com/erp4us-org/erp4us/actions/runs/49128002759/job/151124214688#step:15:1
[partial]: https://github.com/erp4us-org/erp4us/issues/587

## Live owner checks

The `sales-order-owner` CI job uses real Sales, Master Data, Manufacturing and
Inventory binaries built with the #537 lock and an isolated MongoDB replica
set. It exercises the SDK's draft and confirmation replay after lost replies,
search filters and pagination, scope denials, and numbered and legacy
readback after restarting Sales. It also reruns the warehouse admission and
settlement scenario against the same Sales version. The Sales HTTP test
observes the durable confirmation and event identity; it does not run the
Sales JetStream relay.

For a disposable Linux runner with the pinned Rust toolchain, Docker and an
assigned `COMPOSE_PROJECT_NAME`, use a clean `$OWNER_CHECKOUT` at the commit
[`0936a48` (Backend #537)](https://github.com/erp4us-org/erp4us/commit/0936a48a2cb0768558880343340fa1006be3b109).
The owners' catalog endpoints use loopback ports 8080 and 8090 in these
tests; those ports must be free.

```sh
export CARGO_TARGET_DIR="$TMPDIR/sdk-target"
cargo build --locked -p erp4us-sales --example sales_orders
cargo build --locked -p erp4us-warehouse --example warehouse_workflow
CARGO_TARGET_DIR="$TMPDIR/sales-owner-target" \
  cargo build --locked --manifest-path "$OWNER_CHECKOUT/Cargo.toml" \
    -p sales -p master-data -p manufacturing -p inventory
python3 -B tests/integration/sales_order_workflow.py \
  --owner-root "$OWNER_CHECKOUT" \
  --sales "$TMPDIR/sales-owner-target/debug/sales" \
  --master-data "$TMPDIR/sales-owner-target/debug/master-data" \
  --manufacturing "$TMPDIR/sales-owner-target/debug/manufacturing" \
  --inventory "$TMPDIR/sales-owner-target/debug/inventory" \
  --example "$CARGO_TARGET_DIR/debug/examples/sales_orders" \
  --warehouse-example "$CARGO_TARGET_DIR/debug/examples/warehouse_workflow"
```

The `sales-quotation-owner` CI job uses the same adapter with real Sales,
Master Data and Manufacturing binaries at Backend #541, built with their
committed lock. Its isolated MongoDB replica set exercises permission and
scope denials, stale decisions, expiry, repricing, competing retries, lost
responses, restart and numbered-order readback. To run it on the disposable
runner, set `$QUOTATION_OWNER_CHECKOUT` to a clean checkout at `29ceaf5` and use:

```sh
export CARGO_TARGET_DIR="$TMPDIR/sdk-target"
cargo build --locked -p erp4us-sales --example sales_orders
CARGO_TARGET_DIR="$TMPDIR/quotation-owner-target" \
  cargo build --locked --manifest-path "$QUOTATION_OWNER_CHECKOUT/Cargo.toml" \
    -p sales -p master-data -p manufacturing
python3 -B tests/integration/sales_quotation_workflow.py \
  --owner-root "$QUOTATION_OWNER_CHECKOUT" \
  --sales "$TMPDIR/quotation-owner-target/debug/sales" \
  --master-data "$TMPDIR/quotation-owner-target/debug/master-data" \
  --manufacturing "$TMPDIR/quotation-owner-target/debug/manufacturing" \
  --example "$CARGO_TARGET_DIR/debug/examples/sales_orders"
```
