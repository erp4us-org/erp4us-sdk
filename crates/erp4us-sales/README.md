# Sales order HTTP v1 client

The transport-independent `erp4us-sales` crate follows the
[Sales v1 contract at Backend #537](https://github.com/erp4us-org/erp4us/blob/0936a48a2cb0768558880343340fa1006be3b109/contracts/openapi/sales-v1.yaml).
Sales owns the snapshots, eligibility decisions, order numbers and confirmation
transaction. The SDK preserves pieces and EUR values as exact wire strings.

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

## Live owner check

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
linked above. The owners' catalog endpoints use loopback ports 8080 and 8090
in this test; those ports must be free.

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
