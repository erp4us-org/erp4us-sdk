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
