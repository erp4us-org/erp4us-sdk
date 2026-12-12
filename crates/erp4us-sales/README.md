# Sales HTTP v1 client

The transport-independent `erp4us-sales` crate follows the
[Sales v1 OpenAPI at Backend #541](https://github.com/erp4us-org/erp4us/blob/29ceaf5fad9fc18873546e66048e29fcd62c872e/contracts/openapi/sales-v1.yaml)
and the [quotation adoption contract](https://github.com/erp4us-org/erp4us/blob/29ceaf5fad9fc18873546e66048e29fcd62c872e/contracts/sales-quotation-v1.md).
Sales owns the snapshots, eligibility decisions, numbering and transactions.
The SDK preserves pieces and EUR values as exact wire strings.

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
