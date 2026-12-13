# Adopt the partial order and fulfillment clients

The additive HTTP v1 operations come from [Sales OpenAPI][sales] and
[Inventory OpenAPI][inventory] at Backend [#588][owner-pr], merge
`00cc878317a2c984f1fedaaff316ad1686b99f8f`. They are separate from v1
single-line orders, ship-complete dispatch and terminal settlements.

Bind each `AsyncClient` to an `erp4us_owner_http::AsyncScopedTransport` for
its configured owner. Use `Peer::send` with `hyper-transport` for a trusted
internal plaintext hop, the original verified bearer, the selected scope,
the client's response byte limit, and body statuses `[200, 201]`. Both
owners enforce their own grants and return `application/json` and `no-store`
on the successful responses. No client chooses a host from a response or
retries a write. Tenant and organization are selectors checked by each owner;
the success bodies do not echo them.

| Client operation | Owner permission |
|---|---|
| Sales `create_partial_order` | `sales.order.draft.create` and scoped catalog read grants |
| Sales `confirm_partial_order` | `sales.order.confirm` |
| Sales `partial_order`, `confirmed_partial_line` | `sales.order.read` |
| Inventory `admit_partial_order_line` | `inventory.warehouse-stock.reserve` and a successful scoped Sales line read on first admission |
| Inventory `fulfillment_status`, `fulfillment_entry` | `inventory.reservation.read` |
| Inventory `apply_fulfillment` allocation | `inventory.warehouse-stock.reserve` |
| Inventory `apply_fulfillment` dispatch | `inventory.warehouse-stock.settle` |

1. Create a draft with explicit `PartialDelivery::Allowed`, two to eight
   pinned catalog lines and positive whole-EA `Pieces` strings (1–1000).
   Confirm with a stable command ID and the reviewed draft revision. Sales
   returns the frozen revision 2 and scoped `SO-…` number in the body. The
   confirmation does not reserve anything or guarantee broker delivery.
2. Read the immutable `ConfirmedPartialLine` by order and line IDs. For
   admission provide the reviewed Sales revision and warehouse layout
   revision. Inventory independently reads the Sales fact and decides where
   and how much to hold. The original `OrderAdmission` remains historical.
3. Use `fulfillment_status` for the current line revision, current layout
   revision and owner-reported `shipped + held + backordered = ordered`.
   Apply an explicit allocation or dispatch using both reviewed revisions.
   Allocation has no `pieces` field. Dispatch supplies an exact positive
   whole-EA string and posts physical outflow from the line's own holds.
4. `Committed` (`201`), `Replayed` (`200`) and `fulfillment_entry` return
   the immutable journal result and its **position at commit**. The journal
   read path includes the scoped order, line and command IDs; the response
   echoes the command ID but omits the order and line. Dispatch is stock
   posting evidence, not carrier delivery or customer acceptance.

On `PartialOrderOutcomeUnknown` or `FulfillmentOutcomeUnknown` (for example
timeout, `503`, or an unusable acknowledgement), preserve the original
identifiers, scope, verified actor, revisions and intent. Reopen the Sales
order or Inventory status; for allocation and dispatch read the journal by
the original command ID. The owner allows an exact authorized replay within
seven days and retains Inventory journal readback after expiry. Only the
caller may choose that exact replay. A transport failure or missing readback
does not prove rollback. A `409` at a write can indicate stale revisions,
incompatible claim or stock, changed intent/actor, or expired replay; this
wire contract does not distinguish those cases. Refresh and review changed
intent before submitting a different command.

## Backend adoption

The first production-code migration candidate is Inventory's existing
[`warehouse/order_admission/sales.rs::read_partial`][read-partial]. It
currently owns an HTTP read and a local `PartialLine` wire mirror alongside
the legacy `AsyncClient::order` call. In a separate Backend PR, advance the
coordinated SDK Git pins to an immutable reviewed SDK commit and reconcile
Backend `Cargo.lock`. Use `AsyncClient::confirmed_partial_line` over the
existing trusted peer and original bearer. Preserve the 401/403/404/409
mapping, reviewed-revision conflict, conversion to Inventory's local
`ConfirmedLine`, Inventory SKU validation and all owner-side eligibility,
claim, transaction and journal decisions. The new reader retains the
2 KiB and no-store checks used by this peer. Keep the existing single-line
reader and all grants. Rehearse the locked Backend owners and the
`compose-business` fixture before switching. Inventory's new SDK client can
then serve scoped callers of the located fulfillment endpoints; Sales
does not need to project Inventory state.

The [owner's reference and rollback][reference] use internal inter-warehouse
stock transfer to replenish the remaining line. Keep the legacy automatic
reservation worker off that isolated scope so both workflows do not compete
for one line. The reference does not define commercial cancellation, returns,
fractional quantities or external procurement. Withdrawing opt-in or write
grants stops new actions; retain compatible readers, existing holds and
immutable postings for reconciliation. SDK integration does not activate the
reference or change deployment pins.

## Evidence

The [synthetic exchanges](../../contracts/examples/partial-fulfillment-v1.json)
are checked against the exact Backend OpenAPI blobs by
`python -B tests/contracts/partial_fulfillment.py "$OWNER_CHECKOUT"`.
The existing SDK `sales-order-owner` job also runs
`tests/integration/partial_fulfillment_live.py` with the exact SDK head as a
Cargo Git dependency, Backend's reviewed lock as the resolution seed and
native Sales, Inventory, Master Data and Manufacturing binaries from that
Backend merge. The proof uses the shared bounded transport and an isolated
MongoDB replica set. It checks a lost committed reply, exact replay after
the position moves on, stale revision, insufficient role grants,
independently granted foreign tenant and organization, and internal
replenishment. The separate [Backend live CI][owner-ci] covers the broker,
restart and journal retention/expiry behavior of the owner implementation.

To run the same proof locally, use a clean checkout of the Backend merge, a
pushed SDK commit, and your assigned disposable `COMPOSE_PROJECT_NAME`:

```sh
export CARGO_TARGET_DIR="$TMPDIR/partial-owner-target"
cargo build --manifest-path "$OWNER_CHECKOUT/Cargo.toml" --locked \
  -p sales -p inventory -p master-data -p manufacturing
python3 -B tests/integration/partial_fulfillment_live.py \
  "$OWNER_CHECKOUT" "$(git rev-parse HEAD)" --owner-binaries "$CARGO_TARGET_DIR/debug"
```

Omit `--owner-binaries` for the locked Git consumer and its synthetic tests
without Docker. The live fixture removes its Compose project and volumes.

[sales]: https://github.com/erp4us-org/erp4us/blob/00cc878317a2c984f1fedaaff316ad1686b99f8f/contracts/openapi/sales-v1.yaml
[inventory]: https://github.com/erp4us-org/erp4us/blob/00cc878317a2c984f1fedaaff316ad1686b99f8f/contracts/openapi/inventory-v1.yaml
[owner-pr]: https://github.com/erp4us-org/erp4us/pull/588
[read-partial]: https://github.com/erp4us-org/erp4us/blob/00cc878317a2c984f1fedaaff316ad1686b99f8f/services/inventory/src/warehouse/order_admission/sales.rs
[reference]: https://github.com/erp4us-org/erp4us/blob/00cc878317a2c984f1fedaaff316ad1686b99f8f/contracts/partial-fulfillment-reference.md
[owner-ci]: https://github.com/erp4us-org/erp4us/actions/runs/49141734270
