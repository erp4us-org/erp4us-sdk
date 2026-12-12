# Inventory warehouse and stock client

This crate tracks the Inventory owner merged in Backend #531: [OpenAPI](https://github.com/erp4us-org/erp4us/blob/a3a42bb3d672fad46011e527a50b197c449217df/contracts/openapi/inventory-v1.yaml) and [warehouse guide](https://github.com/erp4us-org/erp4us/blob/a3a42bb3d672fad46011e527a50b197c449217df/services/inventory/warehouses-v1.md). It is an opt-in SDK candidate with no HTTP runtime dependency.

Bind a `Client` to a tenant/organization `Scope` and supply an application HTTP adapter. The adapter sends one copy of each scope header, authenticates the actor with a bearer token, percent-encodes query parameters and sends write bodies as JSON. Use a configured trusted Inventory origin and bounded request/response sizes and deadlines. Do not follow redirects, cache responses, log credentials or automatically retry writes. The owner returns the access decision; successful layout or stock reads confer no write authority. Inventory must run `provision-warehouse` before serving the routes.

Start with `Browse::new(prefix, limit)` and follow `Page::next` unchanged. The cursor is tied to the same scope and collection. Warehouse pages are live. If a location browse reports `LayoutChanged`, discard its partial tree and restart. To edit or deactivate a warehouse or location, use the revision of the layout the user reviewed. On a conflict or uncertain layout write, re-read and confirm a new edit with the user.

`StockSelection` selects one exact SKU and optional catalog revision; omission selects the unrevisioned item. A location selects direct evidence without descendants. A bucket without a location is the unlocated pool. `total: None` means no evidence, while an observed zero has a total. Preserve unknown physical and reserved counts on legacy pool balances, even when free stock is known. Display owner-supplied quantities directly; location free stock is outside the legacy allocation pool until returned.

## Movement journal, transfer and reversal

- `Client::journal` requires `inventory.warehouse-stock.journal.read`. Start with `JournalBrowse::new(limit)` (1–50, default 50) and follow `Page::next` unchanged within the same tenant, organization and warehouse. Inventory returns newest first. Each page observes committed rows, so refresh from the first page for new postings. An empty page can also mean there is no recorded history for that warehouse in the selected scope.
- `Client::transfer` requires `inventory.warehouse-stock.transfer`. Review the active source and destination locations and the current layout revision before submitting a `Transfer` with a distinct movement UUID, exact catalog item, 1–1,000,000 free whole EA and a business reference. Both locations must belong to the same warehouse. Inventory decides whether stock is free and the revision still matches.
- `Client::reverse_transfer` requires `inventory.warehouse-stock.reverse`. Use the original transfer ID in the path and a new movement UUID, the reviewed layout revision, and a reason. Inventory derives the original item and full quantity, swaps the endpoints and links the new posting through `references.reverses`. A posted original can be reversed once, provided both locations are active and the destination has enough free stock.

The journal preserves catalog and legacy article identities, recorded actors and available producer references. An absent endpoint is different from an endpoint with `location_id: None` (the unlocated pool). Physical postings return their signed `quantity` as `warehouse_delta`. Placements, transfers and reversals report a positive moved quantity and a zero warehouse delta. Journal entries are historical evidence; use the stock endpoint for current owner-supplied quantities.

For manual replay after an uncertain result, retain the original `Placement`, `Transfer` or `ReverseTransfer`, including the original transfer path for reversal, warehouse, scope and verified actor. The client sends each write once. `Committed` (`201`) and `Replayed` (`200`) acknowledge the movement UUID; refresh stock and the journal separately. `Conflict` (`409`) has no stable reason code. Re-read before asking the user to confirm a new intent. Re-run `inventory provision-warehouse` when upgrading from the placement-only owner; existing movements need no backfill.

## Located allocation and settlement

- `Client::reserve` requires `inventory.warehouse-stock.reserve`. Submit a `ReserveStock` with a caller-generated reservation UUID, one active bin, the reviewed layout revision, exact catalog `Item`, 1–1,000,000 whole EA and a `BusinessReference`. Inventory holds only free stock in that bin. `Allocation` reports the immutable requested, allocated and shortage amounts, including partial and zero allocations. Shortage is neither replenished automatically nor sourced from other bins, the pool or expected receipts.
- `Client::reservation` requires `inventory.warehouse-stock.reservation.read`. Read by warehouse and reservation UUID. The original amount is still held only while `settlement` is `None`. Allocation and settlement evidence includes the recorded actor and time. These facts are read here; journal paging retains its existing movement semantics.
- `Client::settle` requires `inventory.warehouse-stock.settle`. Submit a `SettleReservation` with a `SettlementAction` and `SettlementReason`. `Release` frees the entire allocated quantity in the same bin, including closing a zero allocation. `Consume` removes the entire positive allocation from physical stock, leaving free stock unchanged. Both are terminal and settle the allocation rather than the original demand. Inventory supplies the quantity and signed physical delta; no layout revision is sent for settlement.

`ReservationOutcome::Committed` (`201`) records a new fact; `Replayed` (`200`) returns the same saved fact. Persist the original intent, IDs, scope and verified actor before sending if you need to replay an uncertain write. An identical allocation replay still returns the historical allocation after settlement or layout changes. To see the current state, read the reservation and stock from Inventory. Writes are sent once; conflicts and transport/owner errors are reported without exposing response bodies or adapter details. These operations do not post legacy Sales, production or dispatch commitments.

## Runnable workflow

`examples/warehouse_workflow.rs` uses the typed client for all operations. Its first stdin line is an action, for example:

```json
{"scope":{"tenant_id":"ddcae139-c1e8-47d2-8b48-349cb6f30ce5","organization_id":"3e793fb5-75a7-45f6-8f66-45a58fcec674"},"action":"warehouses","prefix":"MAIN","limit":10}
```

For each stdout `{"headers": …, "request": …}` record, send one reply on stdin: `{"status": 200, "body": {"rows": [], "next_after": null}}` for an empty successful browse, or the real owner's JSON response (`null` for an empty error body). The example emits a final `{"result": …}` or exits with a typed error message. The adapter keeps bearer tokens outside the example protocol.

Use `action: "journal"` with `warehouse_id` and optional `limit` to traverse journal pages. For `action: "transfer"` supply `warehouse_id` and a `command` with the fields in the owner contract. For `action: "reverse_transfer"` supply `warehouse_id`, `transfer_id` and a `command` containing `movement_id`, `expected_revision` and `reason`. The example's write results are `{"outcome":"committed","movement_id":"…"}` or `{"outcome":"replayed","movement_id":"…"}`.

For `action: "reserve"` supply `warehouse_id` and a `command` containing `reservation_id`, `location_id`, `expected_revision`, `sku`, optional `revision`, `quantity` (a canonical decimal string) and `business_reference`. For `action: "reservation"` supply `warehouse_id` and `reservation_id`. For `action: "settle"` add `command`, for example `{"action":"release","reason":"Pick cancelled"}`. Allocation and settlement writes emit `{"outcome":"committed","result":…}` or `{"outcome":"replayed","result":…}` with the typed owner evidence under `result`.

The [live workflow](../../tests/integration/warehouse_workflow.py) connects the example to the real HTTP owner with synthetic signed identities and a disposable authenticated MongoDB replica set. Build the owner from a clean checkout at `a3a42bb3d672fad46011e527a50b197c449217df` with `cargo build --locked -p inventory`. From the SDK root:

```sh
cargo build --locked -p erp4us-warehouse --example warehouse_workflow
# Use the assigned project name on a disposable Docker runner.
python3 -B tests/integration/warehouse_workflow.py \
  --owner-root "$OWNER_ROOT" \
  --inventory "$OWNER_ROOT/target/debug/inventory" \
  --example target/debug/examples/warehouse_workflow
```

The workflow removes its Compose project and volumes on exit. Restart coverage restarts Inventory with the same replica set.
