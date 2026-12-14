# Inventory warehouse and stock client

This opt-in SDK candidate tracks the Inventory owner's [v1 OpenAPI](https://github.com/erp4us-org/erp4us/blob/5c822ff9b34748ad27a2823002bb34a3c0903809/contracts/openapi/inventory-v1.yaml) and [warehouse guide](https://github.com/erp4us-org/erp4us/blob/5c822ff9b34748ad27a2823002bb34a3c0903809/services/inventory/warehouses-v1.md). Stock count and paired transfer readback target Backend [#574](https://github.com/erp4us-org/erp4us/pull/574) and [#576](https://github.com/erp4us-org/erp4us/pull/576) at `5c822ff9b34748ad27a2823002bb34a3c0903809`. Existing stock, directory and journal callers retain their APIs. This crate has no HTTP runtime dependency.

Bind a `Client` to a tenant/organization `Scope` and supply an application HTTP adapter. The adapter sends one copy of each scope header, authenticates the actor with a bearer token, percent-encodes query parameters and sends write bodies as JSON. Use a configured trusted Inventory origin and bounded request/response sizes and deadlines. Do not follow redirects, cache responses, log credentials or automatically retry writes. The owner returns the access decision; successful layout or stock reads confer no write authority. Inventory must run `provision-warehouse` before serving the routes.

For the additive located line admission, position, allocation, dispatch and journal readback routes, see the [partial fulfillment guide](../../docs/migration/partial-fulfillment.md).

Start with `Browse::new(prefix, limit)` and follow `Page::next` unchanged. The cursor is tied to the same scope and collection. Warehouse pages are live. If a location browse reports `LayoutChanged`, discard its partial tree and restart. To edit or deactivate a warehouse or location, use the revision of the layout the user reviewed. On a conflict or uncertain layout write, re-read and confirm a new edit with the user.

`StockSelection` selects one exact SKU and optional catalog revision; omission selects the unrevisioned item. A location selects direct evidence without descendants. A bucket without a location is the unlocated pool. `total: None` means no evidence, while an observed zero has a total. Preserve unknown physical and reserved counts on legacy pool balances, even when free stock is known. Display owner-supplied quantities directly; location free stock is outside the legacy allocation pool until returned.

## Stock directory

`Client::stock_directory` requires `inventory.warehouse-stock.directory.read`, independently of the single-warehouse stock grant. Start with `StockDirectoryBrowse::new(query)`. Choose exact `sku` or `sku_prefix`; `revision` requires an exact SKU. Omitting the revision in this directory includes all matching revisions. Filter by warehouse, direct location, or `StockPlacement::Located` / `StockPlacement::Pool`. A direct location cannot be combined with pool placement. Set `include_empty` to include counted empty buckets.

The default sort is article ascending (SKU, revision, warehouse, location). The owner also sorts by physical or available pieces in either direction; unknown physical counts sort below known values in ascending order. The limit is 1–50 (default 50). Follow `Page::next` unchanged with the same scope, filters and sort. Each page is a committed snapshot; refresh from the first page to see new stock and do not treat the traversal as one snapshot.

Rows carry layout codes and names and a root-to-leaf path where available. `location_id: None` denotes a pool row. Its optional physical and reserved quantities remain `None` when the owner never recorded a physical count, even if available pieces are known. `InvalidRequest`, `Unauthorized`, `Forbidden` and `Unavailable` carry the owner's status category.

## Count and reconcile an exact bin

| Client operations | Required owner grant |
| --- | --- |
| `stock_for_count` | `inventory.warehouse-stock.read` |
| `record_stock_count` | `inventory.warehouse-stock.count.record` |
| `stock_counts`, `stock_count`, `stock_count_reconciliation` | `inventory.warehouse-stock.count.read` |
| `reconcile_stock_count` | `inventory.warehouse-stock.count.reconcile` |

1. Select the warehouse and a `StockCountPosition` (direct bin, SKU and exact catalog revision). Call `stock_for_count` **before** counting and keep the returned `count_snapshot` unchanged. The two integer revisions identify the reviewed layout and the exact bin balance. Zero is a valid stock revision for historical balances. If the owner omits the snapshot (for example an older owner, no balance, or an inactive bin), there is no countable snapshot.
2. Record `RecordStockCount` with a caller-generated `count_id`, the same position and snapshot, the observed quantity, `Unit::Each` and a reason. The owner accepts 0 through 2,147,483,647 whole EA as canonical decimal strings. The returned signed variance is observed minus expected physical stock. Recording alone changes no stock: the status is `Matched` for zero variance and `Discrepancy` otherwise.
3. Use `StockCountBrowse::new(position, limit)` with an optional exact position and a limit of 1–50 (default 50). Follow `Page::next` for ascending count UUID order with the same filter, scope and warehouse. Use `stock_count` for one observation. The status includes `Reconciled` and a movement UUID once a posting exists; an unposted count has no reconciliation (`NotFound` on that read).
4. To approve a discrepancy, call `reconcile_stock_count` with its count UUID, a new movement UUID and an approval reason. Inventory checks the recorded snapshot, preserves holds and posts one signed adjustment. Read the immutable actor, time, reason, delta and before/after balances with `stock_count_reconciliation`. Count adjustments are read through this route.

`StockCountOutcome::Committed` means HTTP `201`; `Replayed` means `200`. A count replay returns its original observation with the **current** status, so it can already be `Reconciled`. An adjustment replay returns the original posting. After a lost or invalid acknowledgment or `503`, read back if granted or manually replay the identical intent, path, scope and verified actor. The SDK sends each write once. `OwnerError::StockCountConflict` carries `StaleSnapshot` (refresh and recount), `ReservationConflict` (holds are retained), `ReplayConflict`, `InactivePosition`, or `NoDiscrepancy`. A malformed count problem fails as `InvalidResponse`; `401`, `403` and `404` remain distinct. The HTTP adapter should retain structured `409` bodies for count writes and enforce response limits during collection. The SDK caps count pages at 128 KiB, individual evidence at 8 KiB and count conflict bodies at 1 KiB before decoding.

Run `provision-warehouse` at the new owner revision to provision the count indexes. Do not reconcile outstanding counts across a rollback interval with older located-stock writers: they do not maintain the stock snapshot revisions.

## Managed Kanban replenishment

The [Inventory OpenAPI](https://github.com/erp4us-org/erp4us/blob/944cc33be3d5e45296bea782d0167e95354b8818/contracts/openapi/inventory-v1.yaml)
and [owner guide](https://github.com/erp4us-org/erp4us/blob/944cc33be3d5e45296bea782d0167e95354b8818/services/inventory/warehouses-v1.md#managed-kanban-from-warehouse-stock)
at Backend [#582](https://github.com/erp4us-org/erp4us/pull/582) define these
operations on the existing scoped Warehouse client:

| Client operations | Required owner grant |
| --- | --- |
| `kanban_point`, `kanban_requests`, `kanban_request` | `inventory.kanban.read` |
| `setup_kanban_point` | `inventory.kanban.setup` |
| `signal_kanban_empty` | `inventory.kanban.signal` |
| `fulfill_kanban_request` | `inventory.kanban.fulfill` |

1. Configure a point with two distinct bins, a required catalog revision and an
   exact container size from 1 through 1,000,000 EA. Use `expected_revision: 0`
   to create an active point. Edits use the current point revision. Disable by
   sending the unchanged terms with `active: false`. If setup has an uncertain
   outcome, read the point before attempting another write.
2. Keep one stable `SignalKanbanEmpty::request_id` per empty occurrence. The
   signal freezes the point revision and terms without holding or moving stock.
   `KanbanRequestBrowse::new(point_id, status, limit)` accepts optional exact
   filters and 1–50 rows (default 50). Follow `Page::next` unchanged in the same
   scope. Pages are ordered by request UUID and reflect current committed state.
3. Use the request's frozen bins and catalog identity to review the two stock
   snapshots. Use `stock_for_count` with its separate read grant. An active
   destination with no balance uses its `location` read's layout revision with
   `StockRevision::new(0)`; zero is also the historical unversioned stock
   revision. An absent balance is not a reported quantity. Within a warehouse
   both snapshots use the same layout revision. Fulfillment sends only the two
   reviewed snapshots to the exact request path. Inventory moves the entire
   container of free stock and returns the committed movement ID.
4. Read the completion's movement using `extended_journal` with the separate
   journal grant. Match both `references.movement_id` and
   `references.business_reference` (`kanban:<request_id>`). For a cross-warehouse
   refill, `inter_warehouse_transfer` can also read the immutable pair from
   either warehouse. Read current balances separately.

`KanbanOutcome::Committed` corresponds to `201`; `Replayed` corresponds to
`200`. A signal replay may return a request that has since completed. The
SDK sends each write once. After a lost or invalid acknowledgment or `503`,
read the request or explicitly replay the original signal or fulfillment with
the same actor, scope and payload. The owner's `409` has no reason code:
stale revisions, changed replay, inactive configuration or insufficient free
stock may all conflict. The client preserves `401`, `403`, `404` and `409` as
distinct redacted categories and bounds decoding to 8 KiB per record and
128 KiB per page. Use `Client::with_transport` with the same bounded adapter
and verified bearer as other Warehouse operations.

Provision the owner with `provision-warehouse` before using the endpoints.
Point edits leave outstanding requests' frozen terms intact; disabled points
pause fulfillment. If rolling the owner back, keep its Kanban records with
stock and journal data and suspend Kanban commands until the routes return.

### Opt in to async managed Kanban

The existing `AsyncClient` offers the same six Kanban operations and the two
readbacks needed to prepare fulfillment: `stock_for_count`
(`inventory.warehouse-stock.read`) and `location` (`inventory.warehouse.read`).
Use the synchronous `Client::extended_journal` for movement evidence. Both
clients use the same commands, revisions, results and cursor checks.

The Warehouse crate does not select a runtime. Supply your own bounded
`AsyncScopedTransport`, or pin `erp4us-warehouse` and `erp4us-owner-http` to the
same reviewed SDK Git SHA and enable `hyper-transport` on `erp4us-owner-http`.
For a configured, trusted private HTTP peer, bind the transport to the verified
scope and forward the original bearer:

```rust,ignore
let transport = AsyncScopedTransport::new(scope, |scope, request, max_bytes| {
    peer.send(&bearer, scope, request, max_bytes, &[200, 201])
});
let inventory = AsyncClient::with_transport(transport)?;
let request = inventory.kanban_request(request_id).await?;
```

`peer` is the shared `erp4us_owner_http::hyper_transport::Peer` with a
configured deadline. Inspect [the Git-pinned consumer](../../tests/integration/warehouse_kanban_client.rs)
for a runnable fixture. A custom transport must enforce the response byte
limit while receiving, preserve initial response headers, disable redirects
and caching, and send each write at most once. The async client additionally
requires exact JSON and `Cache-Control: no-store` headers on accepted replies.

Transport loss, an unusable success reply, or an unexpected/temporary owner
status can produce `ClientError::KanbanOutcomeUnknown` on writes. A cancelled
future also does not establish whether the write committed. Read the point or
request explicitly before deciding what to do. For signal and fulfillment,
keep the original request ID, revision or snapshots, actor and scope for any
deliberate exact replay. The SDK does not refresh snapshots or retry writes.

## Standalone stock-run posting

After [Manufacturing has recorded whole-EA actuals](../erp4us-manufacturing/README.md#standalone-stock-runs),
call `AsyncClient::post_stock_run(run_id)` to ask Inventory to commit the
physical movement. The [Inventory v1.2 contract](https://github.com/erp4us-org/erp4us/blob/96a72d3513296801d413fc08d0e83414b1d00db9/contracts/openapi/inventory-v1.yaml)
requires `inventory.stock-run.read` and `inventory.stock-run.post`, plus
`manufacturing.stock-run.read` for the first post. Send an empty body:
with the shared Hyper peer, convert the request method using
`request.with_method(method.into())` and use `Peer::send_scoped`, which
supports bodyless POST. Inventory checks the scoped Manufacturing completion
and posts free input debits and the good-output credit in the pinned bin.

`stock_run_posting` recovers the immutable posting with the Inventory read
grant. The result carries signed EA deltas and movement IDs; use them with the
posting ID to reconcile the existing journal in the same scope and warehouse.
`Client::journal` and `Client::extended_journal` read these located rows with
the existing journal grant. The evidence describes the original posting even
after another run consumes the output. It carries no current balance,
shortfall movement or valuation.

For `ClientError::StockRunOutcomeUnknown`, read back by run UUID; a missing
read can race a commit. If deliberately replaying, use the same UUID, scope
and verified actor. The SDK makes one attempt per call.

## Measured KG run posting and stock

Enable the `measured-runs` feature when adopting the exact Git SDK pin. It
uses the Manufacturing-owned types referenced by the [Inventory v2
contract](https://github.com/erp4us-org/erp4us/blob/ea59b7068ccd871191153b1f1d27110fef7ed14c/contracts/openapi/inventory-v2.yaml).
After Manufacturing records the exact KG completion, explicitly call
`AsyncClient::post_measured_run(run_id)`. Use `Peer::send_scoped` for its
bodyless POST. Inventory requires `inventory.measured-run.read` and
`inventory.measured-run.post`, plus `manufacturing.measured-run.read` for
the first post. Debits use free stock; holds are retained. The immutable
result carries one movement ID per input or stockable output. The material
role determines direction; unexplained variance has no movement.

If `ClientError::StockRunOutcomeUnknown` occurs, call `measured_run_posting`
with the read grant and original run UUID. This read does not need the
Manufacturing peer. A caller that also holds the matching Manufacturing
completion from the same scope can check `posting.matches_completion(&completion)`.
Replay only deliberately under the original actor, scope and run UUID.

`exact_pool_balance` uses the Inventory measured-run read grant. It returns
on-hand, available and increment for one exact SKU/revision in a warehouse
pool; a missing position is a `404`. The original whole-EA APIs remain
available without the feature. Retain the consumer lock with the exact Git
pin; roll back the call sites, feature and lock together.

## Movement journal, transfer and reversal

- `Client::journal` and `Client::extended_journal` require `inventory.warehouse-stock.journal.read`. Start with `JournalBrowse::new(limit)` (1–50, default 50) and follow `Page::next` unchanged within the same tenant, organization and warehouse. Inventory returns newest first. Each page observes committed rows, so refresh from the first page for new postings. An empty page can also mean there is no recorded history for that warehouse in the selected scope.
- `Client::transfer` requires `inventory.warehouse-stock.transfer`. Review the active source and destination locations and the current layout revision before submitting a `Transfer` with a distinct movement UUID, exact catalog item, 1–1,000,000 free whole EA and a business reference. Both locations must belong to the same warehouse. Inventory decides whether stock is free and the revision still matches.
- `Client::transfer_between_warehouses` uses the same grant and the source warehouse in the path. Wrap a `Transfer` (with the source `expected_revision`) in `CrossWarehouseTransfer` and supply the other warehouse ID and its reviewed `destination_expected_revision`. Both warehouses must be in the selected scope. Inventory writes both balances and journals atomically and leaves holds and the legacy pool unchanged. Correct a crossing transfer with a new transfer back; `reverse_transfer` cannot reverse it.
- `Client::post_inter_warehouse_transfer` sends the same typed intent with explicit `EA` and an optional posting reason to the newer owner. `Client::inter_warehouse_transfer` requires the separate `inventory.warehouse-stock.journal.read` grant and accepts either participating warehouse and the movement UUID from the acknowledgment or journal. Both routes return the same historical detail: the exact endpoints, layout revisions, SKU/revision, quantity, actor, time and reference/reason. When reconciliation is available it includes both before/after balances and their stock revisions. A null destination `before` means that no balance existed there before posting. Legacy `reconciliation: null` means the owner did not record before/after evidence for that transfer; do not reconstruct it from current balances.
- `Client::reverse_transfer` requires `inventory.warehouse-stock.reverse`. Use the original transfer ID in the path and a new movement UUID, the reviewed layout revision, and a reason. Inventory derives the original item and full quantity, swaps the endpoints and links the new posting through `references.reverses`. A posted original can be reversed once, provided both locations are active and the destination has enough free stock.

The journal preserves catalog and legacy article identities, recorded actors and available producer references. An absent endpoint is different from an endpoint with `location_id: None` (the unlocated pool). Physical postings return their signed `quantity` as `warehouse_delta`. A same-warehouse move has a positive moved quantity and zero delta.

`Client::journal` keeps the original `Movement`, `MovementKind` and `MovementEndpoint` types. If the owner page contains either side of a cross-warehouse transfer, the call returns `ClientError::UnsupportedJournalMovement` with no partial page. Pass the same `JournalBrowse` to `Client::extended_journal` to read that page with extended types. `ExtendedMovementKind::Standard(MovementKind::LocationTransfer)` is used for both same-warehouse transfers and crossing issues. A crossing has both endpoint `warehouse_id`s, a negative delta in the source journal and a matching `ExtendedMovementKind::LocationTransferReceipt` with a positive delta in the destination journal. Both rows carry the same movement ID. Historical row JSON is unchanged in either read. Use the stock reads for current owner-supplied quantities.

For manual replay after an uncertain result, retain the original command, including both revisions for a crossing, the original transfer path for reversal, warehouse, scope and verified actor. The client sends each write once. `Committed` (`201`) and `Replayed` (`200`) acknowledge the movement UUID; refresh stock and the journal separately. `NotFound` (`404`) can mean a missing or foreign endpoint. `Conflict` (`409`) has no stable reason code: stale revisions, insufficient free stock, inactive layout and changed replay intent can all conflict. Re-read before asking the user to confirm a new intent. Re-run `inventory provision-warehouse` on upgrade to install the directory indexes; existing movements need no backfill. If rolling back the owner, stop crossing transfers first: the earlier owner will not list the receipt rows.

### Source-bin production debits

The [Inventory v1 contract at Backend #580](https://github.com/erp4us-org/erp4us/blob/89106b1284e75fbacf83c547ddd8410c4f102d3b/contracts/openapi/inventory-v1.yaml)
records a `production-posting` with a local source bin, no destination, and
negative `quantity` and `warehouse_delta`. The receipt ID links back to the
original purchase receipt; the posting and plan IDs link to the production
run's recorded evidence. Use the existing scoped journal-read grant and
retain the request's tenant, organization and warehouse with any exported
rows: local endpoints do not echo that scope.

```rust
let page = client.extended_journal(warehouse_id, &browse)?;
for row in &page.rows {
    if let Some(debit) = row.production_bin_debit() {
        println!(
            "receipt {} debited {} EA from bin {} (posting {}, plan {})",
            debit.receipt_id,
            debit.warehouse_delta.get(),
            debit.source_location_id,
            debit.posting_id,
            debit.plan_id,
        );
    }
}
```

The original `journal` reader exposes the same accessor. For example, 4 EA
from one receipt and 6 EA from another appear as separate `-4` and `-6`
rows with the same posting ID. The accessor is a view of each row. Count the
row's signed delta once, by item and scope; do not add the accessor's delta
again or deduplicate by posting ID. A separate pool debit can contribute to
that same posting. A historical pool row has `source.location_id: null` for a
debit and no bin evidence. An absent endpoint is different from the pool.
`None` from the accessor or an empty journal doesn't establish zero stock or
owner capability. Use stock reads for balances and the separate count
reconciliation read for count adjustments.

Bin debit production is part of the owner's
[opt-in, non-Automation execution Preview](https://github.com/erp4us-org/erp4us/blob/89106b1284e75fbacf83c547ddd8410c4f102d3b/docs/rfc/novamotion-execution-preview.md#consume-located-receipt-holds-579).
The SDK read does not activate that workflow or grant access. Standard images
and Automation do not gain located-receipt execution. Deploy a compatible
journal reader before opting in, and keep it for recorded bin debits if new
execution is stopped. Historical pool rows require no backfill.

Run `cargo test --locked -p erp4us-warehouse --test client production_journal`
from the SDK root to replay the [synthetic journal page](tests/fixtures/production-journal.json)
based on the pinned owner's mixed pool and located posting regression.

## Located allocation and settlement

- `Client::reserve` requires `inventory.warehouse-stock.reserve`. Submit a `ReserveStock` with a caller-generated reservation UUID, one active bin, the reviewed layout revision, exact catalog `Item`, 1–1,000,000 whole EA and a `BusinessReference`. Inventory holds only free stock in that bin. `Allocation` reports the immutable requested, allocated and shortage amounts, including partial and zero allocations. Shortage is neither replenished automatically nor sourced from other bins, the pool or expected receipts.
- `Client::reservation` requires `inventory.warehouse-stock.reservation.read`. Read by warehouse and reservation UUID. The original amount is still held only while `settlement` is `None`. Allocation and settlement evidence includes the recorded actor and time. These facts are read here; journal paging retains its existing movement semantics.
- `Client::settle` requires `inventory.warehouse-stock.settle`. Submit a `SettleReservation` with a `SettlementAction` and `SettlementReason`. `Release` frees the entire allocated quantity in the same bin, including closing a zero allocation. `Consume` removes the entire positive allocation from physical stock, leaving free stock unchanged. Both are terminal and settle the allocation rather than the original demand. Inventory supplies the quantity and signed physical delta; no layout revision is sent for settlement.

`ReservationOutcome::Committed` (`201`) records a new fact; `Replayed` (`200`) returns the same saved fact. Persist the original intent, IDs, scope and verified actor before sending if you need to replay an uncertain write. An identical allocation replay still returns the historical allocation after settlement or layout changes. To see the current state, read the reservation and stock from Inventory. Writes are sent once; conflicts and transport/owner errors are reported without exposing response bodies or adapter details. These operations do not post legacy Sales, production or dispatch commitments.

## Located Sales order admission

Use `OrderLine` with both Sales IDs and call `Client::admit_order_line` with an `AdmitOrderLine` containing the reviewed order revision, warehouse ID and reviewed layout revision. A new admission requires `inventory.warehouse-stock.reserve` plus scoped `sales.order.read` under the same caller identity. Inventory verifies the eligible confirmed line with its configured Sales peer and holds free whole EA in active bins in location-code order. `OrderAdmission` preserves the confirmation event, item, revisions, per-bin commitments and exact shortage, including a zero allocation.

`Client::order_admission` reads the original evidence with `inventory.reservation.read`. The admission is immutable; its quantities describe the original commitment, independent of later stock or layout changes. The single-bin reservation settlement methods above do not apply to order admissions.

Keep the original `OrderLine`, command, scope and verified actor for manual replay. A transport failure, invalid success response or `503` can leave the outcome unknown. Read the admission or manually retry the identical PUT with the original revisions. `Committed` (`201`) and `Replayed` (`200`) carry the same evidence; a changed actor, destination or revision, or a preceding legacy reservation, can return the redacted `Conflict` (`409`). The SDK sends each operation once.

## Located Sales order commitment settlement

The settlement methods target [Inventory v1 at Backend #535](https://github.com/erp4us-org/erp4us/blob/96678f4781ea083cb949204e1f2794a987fdbb50/contracts/openapi/inventory-v1.yaml). Use `Client::with_transport` to share a scoped owner adapter.

1. Read `Client::order_settlement(line)` with `inventory.reservation.read`. The snapshot has the immutable `admission`, the `current_warehouse_revision` and the optional terminal `settlement`. A null settlement means open, even when allocation was zero. `OwnerError::LegacyReservation` (`409` on this GET) means use the original legacy reservation workflow; `NotFound` (`404`) means no claim in the selected scope.
2. After reviewing the result, explicitly choose `Release` or `Consume` and give a `SettlementReason`. Build `SettleOrderLine` with the admitted warehouse, confirmed Sales revision and event ID, original commitments in their returned order, and the reviewed **current** layout revision. Release restores the allocated pieces to free stock in their original bins and can close a zero allocation. Consume requires a positive allocation and posts precisely those pieces as Inventory outflow, leaving free stock unchanged. Original requested, allocated and shortage amounts never change. The per-bin `effects` are historical physical, held and free deltas; read `Client::stock` for current balances.
3. Keep the `OrderSettlementRequest` (scope, line, verified actor and exact command) before calling `Client::settle_order_line`. The adapter must supply that actor's identity; Inventory verifies it independently. The write requires `inventory.warehouse-stock.settle` and Inventory's opt-in Sales admission configuration. `Committed` (`201`) and `Replayed` (`200`) carry the same immutable terminal result. The SDK checks the echoed intent, actor and deltas. There is no Sales shipment, cancellation or Manufacturing posting.

If a write returns a transport failure, `Unavailable` (`503`) or an invalid success response, it may have committed. Read back the lifecycle or manually resubmit the **unchanged** request with the original verified actor. The SDK never retries or refreshes revisions automatically. A write `Conflict` (`409`) can mean a stale revision, a legacy claim, mismatched admission evidence, zero consumption, or a different terminal intent or actor. Read status before reviewing a new decision. An exact replay continues to use the original revision after later edits.

## Verified purchase receiving

The [Inventory v1 receiving contract][receiving-contract] at Backend
`f704c2b1662f0747117ef987bcd5338aa795ab86` is an opt-in synthetic Preview. The
located flow requires a non-Automation `preview-receiving-proof` build with
`ERP4US_INVENTORY_RECEIVING_PROOF=1`. A receipt route `404` is
`OwnerError::PurchaseReceiptNotFoundOrUnavailable`: this response cannot tell
a disabled route from an absent or inaccessible record. Confirm capability from
the owner's deployment configuration. `401`, `403` and `503` are distinct.
The client never falls back to another endpoint or removes a selected bin.

| Client operations | Required owner grant |
| --- | --- |
| `prepare_purchase_receipt`, `reopen_purchase_receipt`, `confirm_purchase_receipt` | `inventory.purchase-receipt.post` |
| `purchase_receipt_allocation` | `inventory.purchase-receipt.read` |
| `journal`, `extended_journal` | `inventory.warehouse-stock.journal.read` |

1. Use `Client::with_transport` at the selected tenant and organization.
   `PurchaseReceiptLine` identifies the Sales order/line with the saved
   material plan and the issued purchase order/line. For a new preparation
   or posting, Inventory verifies `procurement.purchase-order.receipt-source.read`
   and separation of duties through Procurement with the receiver's current
   verified identity. Inventory resolves the plan and exact SKU/revision. A
   Procurement receipt-source read or observation alone is not physical receipt
   evidence and does not confer an Inventory grant.
2. With `PreparePurchaseReceipt`, send 1–1,000,000 whole EA and explicit
   `acknowledged_receipt_id: null` for the first lot. Optionally select an active
   bin in the warehouse already pinned by the plan. Omit `destination` entirely
   for legacy unlocated receiving. Preparation assigns the receipt ID and binds
   the lot without moving any stock.
3. After physical acceptance, send `ConfirmPurchaseReceipt` with exactly the
   prepared ID, pieces and optional destination. If known, use
   `ReceiptAcceptanceTime` for the attested RFC 3339 instant with offset and
   up to millisecond precision. `posted_at` is the Inventory posting time.
   A located receipt includes immutable `bin_stock` before and after the
   transaction, with exact stock revisions. `before: null` means no prior balance
   for the exact item. Physical and reserved increase by the full lot; available
   stays unchanged. Unlocated receipts omit both `destination` and `bin_stock`.
   The journal links the posting by `references.receipt_id`. `allocation_after`
   is the allocation at posting; `purchase_receipt_allocation` reads the current
   allocation separately. Pool-only production cannot consume these bin holds.
4. Preserve the original scope, path, verified actor and exact request when an
   outcome is uncertain. `reopen_purchase_receipt` reads that actor's current
   prepared intent or original confirmed receipt. Alternatively, deliberately replay
   the unchanged request, including the same effective acceptance instant or
   unknown. `PurchaseReceiptOutcome::Committed` is `201` and `Replayed` is `200`;
   a preparation replay can return an already confirmed receipt. The client
   sends once per call. Advance the slot only for a distinct accepted lot by
   explicitly acknowledging the current confirmed receipt in the next prepare
   request. A successful advance closes the preceding slot to further confirmation.
   Keep the first posting evidence if needed after that point; the v1 proof has
   no arbitrary historical receipt lookup.

`OwnerError::PurchaseReceiptConflict` carries `ReceiptIntentNotCurrent`,
`ReceiptIntentChanged`, `OverReceipt`, `PlanIneligible`, or
`ReceiptDestinationUnavailable`. Keep structured `409` bodies and enforce
limits during HTTP collection. The owner accepts up to 1 KiB request bodies;
the SDK limits response JSON to 16 KiB and conflict JSON to 1 KiB. Invalid
success or conflict evidence fails as `InvalidResponse`.

[receiving-contract]: https://github.com/erp4us-org/erp4us/blob/f704c2b1662f0747117ef987bcd5338aa795ab86/contracts/openapi/inventory-v1.yaml

## Runnable workflow

`examples/warehouse_workflow.rs` uses the typed client for all operations. Its first stdin line is an action, for example:

```json
{"scope":{"tenant_id":"ddcae139-c1e8-47d2-8b48-349cb6f30ce5","organization_id":"3e793fb5-75a7-45f6-8f66-45a58fcec674"},"action":"warehouses","prefix":"MAIN","limit":10}
```

For each stdout `{"headers": …, "request": …}` record, send one reply on stdin: `{"status": 200, "body": {"rows": [], "next_after": null}}` for an empty successful browse. The `body` can also be the raw UTF-8 response as a JSON string; use `null` or `""` for an empty error body. The example emits a final `{"result": …}` or exits with a typed error message. The adapter keeps bearer tokens outside the example protocol.

Use `action: "journal"` with `warehouse_id` and optional `limit` to traverse journal pages, or `action: "extended_journal"` with the same arguments to include cross-warehouse evidence. For `action: "transfer"` supply `warehouse_id` and a `command` with the fields in the owner contract. For `action: "reverse_transfer"` supply `warehouse_id`, `transfer_id` and a `command` containing `movement_id`, `expected_revision` and `reason`. The example's write results are `{"outcome":"committed","movement_id":"…"}` or `{"outcome":"replayed","movement_id":"…"}`.

Use `action: "stock_directory"` with `query` (for example `{"sku":"BOLT-8","revision":"A","sort":"physical","order":"desc","limit":1}`) to walk pages. For `action: "transfer_between_warehouses"`, use the source `warehouse_id` and add `destination_warehouse_id` and `destination_expected_revision` to the transfer `command` object.

For counts, use `action: "stock_for_count"` with `warehouse_id` and `position`
(`location_id`, `sku`, optional `revision`). Use the resulting snapshot in
`action: "record_stock_count"` with `warehouse_id` and `command`, for example:

```json
{"scope":{"tenant_id":"ddcae139-c1e8-47d2-8b48-349cb6f30ce5","organization_id":"3e793fb5-75a7-45f6-8f66-45a58fcec674"},"action":"record_stock_count","warehouse_id":"00000000-0000-0000-0000-000000000101","command":{"count_id":"00000000-0000-0000-0000-000000000102","location_id":"00000000-0000-0000-0000-000000000103","sku":"BOLT-9","revision":"B.2","unit":"EA","snapshot":{"warehouse_revision":1,"stock_revision":0},"observed_physical":"18","reason":"Physical bin count"}}
```

Walk the directory with `action: "stock_counts"` and `warehouse_id`, optional
`position` and `limit`. Use `warehouse_id` and `count_id` for `stock_count` and
`stock_count_reconciliation`. For `reconcile_stock_count`, also supply a
`command` with `movement_id` and `reason`. For `post_inter_warehouse_transfer`,
supply the same fields as `transfer_between_warehouses`, plus an optional
top-level `reason`. Use `warehouse_id` and `transfer_id` for `inter_warehouse_transfer`.

For `action: "reserve"` supply `warehouse_id` and a `command` containing `reservation_id`, `location_id`, `expected_revision`, `sku`, optional `revision`, `quantity` (a canonical decimal string) and `business_reference`. For `action: "reservation"` supply `warehouse_id` and `reservation_id`. For `action: "settle"` add `command`, for example `{"action":"release","reason":"Pick cancelled"}`. Allocation and settlement writes emit `{"outcome":"committed","result":…}` or `{"outcome":"replayed","result":…}` with the typed owner evidence under `result`.

For `action: "admit_order_line"` supply `line` and `command`, for example:

```json
{"scope":{"tenant_id":"ddcae139-c1e8-47d2-8b48-349cb6f30ce5","organization_id":"3e793fb5-75a7-45f6-8f66-45a58fcec674"},"action":"admit_order_line","line":{"order_id":"00000000-0000-0000-0000-000000000101","line_id":"00000000-0000-0000-0000-000000000102"},"command":{"warehouse_id":"00000000-0000-0000-0000-000000000103","expected_warehouse_revision":3,"expected_order_revision":2}}
```

For `action: "order_admission"` use the same `line` and omit `command`. The PUT emits `{"outcome":"committed","result":…}` or `{"outcome":"replayed","result":…}`; the GET returns the evidence directly.

For `action: "order_settlement"` supply `line`. For `action: "settle_order_line"` supply `request` with `scope` (matching the outer adapter scope), `line`, `actor` (the authenticated actor's UUID), and `command` with `action`, `reason`, `warehouse_id`, `expected_warehouse_revision`, `expected_order_revision`, `confirmation_event_id` and `commitments`. The result uses the same GET and PUT output shapes as admission, with lifecycle or terminal evidence respectively.

For a located receipt use `action: "prepare_purchase_receipt"`, for example:

```json
{"scope":{"tenant_id":"ddcae139-c1e8-47d2-8b48-349cb6f30ce5","organization_id":"3e793fb5-75a7-45f6-8f66-45a58fcec674"},"action":"prepare_purchase_receipt","line":{"order_id":"00000000-0000-0000-0000-000000000101","line_id":"00000000-0000-0000-0000-000000000102","purchase_order_id":"00000000-0000-0000-0000-000000000103","purchase_line_id":"00000000-0000-0000-0000-000000000104"},"command":{"pieces":"4","acknowledged_receipt_id":null,"destination":{"warehouse_id":"00000000-0000-0000-0000-000000000105","location_id":"00000000-0000-0000-0000-000000000106"}}}
```

For `action: "confirm_purchase_receipt"` use the same `line` and a `command`
with the returned `receipt_id`, `pieces`, prepared `destination` (if present)
and optional `effective_accepted_at`. Use the same `line` without a command
for `reopen_purchase_receipt` or `purchase_receipt_allocation`. Like the other
example actions, the writes return `{"outcome":…,"result":…}` and the reads
return evidence directly.

The [live workflow](../../tests/integration/warehouse_workflow.py) connects the example to the real HTTP owners with synthetic signed identities and a disposable authenticated MongoDB replica set. Build the owners from a clean checkout at `08811e72c56f73c3037f2bd8bd8cb2f7cf596532` with `cargo build --locked -p inventory -p sales`. From the SDK root:

```sh
cargo build --locked -p erp4us-warehouse --example warehouse_workflow
# Use the assigned project name on a disposable Docker runner.
python3 -B tests/integration/warehouse_workflow.py \
  --owner-root "$OWNER_ROOT" \
  --inventory "$OWNER_ROOT/target/debug/inventory" \
  --sales "$OWNER_ROOT/target/debug/sales" \
  --example target/debug/examples/warehouse_workflow
```

The workflow removes its Compose project and volumes on exit. The admission fixture seeds Sales drafts and a legacy reservation. Sales confirms the drafts through HTTP; competing SDK writes allocate located stock through Inventory. The adapter drops one committed response; after restarting Inventory against the same replica set with Sales offline, an exact retry returns the saved result without another hold.

The #548 workflow starts with synthetic 100 EA in NORTH and sends 30 EA to SOUTH. It checks the owner's raw acknowledgment, loses the first response, and verifies that an explicit replay leaves 70/30 and one matching issue/receipt pair. It walks the two owner pages, compares the typed result to the original response, preserves unknown legacy counts, and checks denied permissions, both foreign scope axes, stale revisions and stock held by a reservation. It compares both extended journal reads with the owner responses and verifies that the original journal read fails explicitly on either side. The Rust adapter tests additionally cover malformed replies and status mapping with synthetic responses; those tests do not establish owner authorization or persistence.

For the joined settlement proof, build Inventory and Sales from `96678f4781ea083cb949204e1f2794a987fdbb50` and add `--settlement` to the same command. This is the `order-settlement-owner` CI job. It also checks denied reads and writes, stale and conflicting requests, release and consume with zero and partial shortages, per-bin balance reconciliation, and exact replay after a lost response and Inventory restart.

For the count and transfer reconciliation proof, use a clean Backend checkout
at `5c822ff9b34748ad27a2823002bb34a3c0903809`, the locked toolchain, the contract
Python dependencies and the assigned disposable Compose project:

```sh
export CARGO_TARGET_DIR="$TMPDIR/sdk-target"
cargo build --locked -p erp4us-warehouse --example warehouse_workflow
CARGO_TARGET_DIR="$TMPDIR/owner-target" \
  cargo build --manifest-path "$OWNER_ROOT/Cargo.toml" --locked -p inventory
python -B tests/integration/warehouse_workflow.py --reconciliation \
  --owner-root "$OWNER_ROOT" --inventory "$TMPDIR/owner-target/debug/inventory" \
  --example "$CARGO_TARGET_DIR/debug/examples/warehouse_workflow"
```

This mode uses the existing `warehouse-owner` job and compares real Inventory
exchanges to the raw SHA-256-verified OpenAPI at the exact Backend pin. It checks
20→18 EA with 5 held, replay, independent permissions, both foreign scope axes,
stale counts on both sides of a transfer, paired journal and before/after
evidence, and old transfer rows without reconciliation.

For the [verified receiving proof](../../tests/integration/verified_purchase_receipts.py),
use the exact Backend receipt pin and Python contract dependencies. The fixture
reuses the joined receipt-timing Compose setup and NovaMotion issuance helpers:

```sh
export CARGO_TARGET_DIR="$TMPDIR/sdk-target"
owner=$(mktemp -d "$TMPDIR/receiving-owner.XXXXXX")
git init -q "$owner"
git -C "$owner" fetch --no-tags --depth=1 https://github.com/erp4us-org/erp4us.git \
  f704c2b1662f0747117ef987bcd5338aa795ab86
cargo build --locked -p erp4us-warehouse --example warehouse_workflow
# Use the assigned COMPOSE_PROJECT_NAME on the disposable Docker runner.
python -B tests/integration/verified_purchase_receipts.py "$owner" \
  --example "$CARGO_TARGET_DIR/debug/examples/warehouse_workflow"
```

The proof checks 4+6 EA on one issued line across two bins, denied and malformed
commands, a lost reply and replay after Inventory restart, exact before/after
evidence, mixed legacy lots, one journal posting per accepted lot, and the
route with receiving disabled. It compares SDK exchanges against the pinned
Inventory OpenAPI and removes the Compose project and volumes on exit.

For the [1000 EA managed Kanban example](../../tests/integration/warehouse_kanban.py),
use the exact owner checkout at `944cc33be3d5e45296bea782d0167e95354b8818`, the
Python contract dependencies, and the assigned disposable Compose project:

```sh
export CARGO_TARGET_DIR="$TMPDIR/sdk-target"
cargo build --locked -p erp4us-warehouse --example warehouse_workflow
CARGO_TARGET_DIR="$TMPDIR/owner-target" \
  cargo build --manifest-path "$OWNER_ROOT/Cargo.toml" --locked -p inventory
python -B tests/integration/warehouse_kanban.py \
  --owner-root "$OWNER_ROOT" --inventory "$TMPDIR/owner-target/debug/inventory" \
  --example "$CARGO_TARGET_DIR/debug/examples/warehouse_workflow"
```

The existing JSON-lines example accepts `setup_kanban_point` (`point_id` and
`command`), `kanban_point` (`point_id`), `signal_kanban_empty` (`command`),
`kanban_request` (`request_id`), `kanban_requests` (optional `point_id`,
`status`, `limit`; at most two pages), and `fulfill_kanban_request`
(`request_id` and `command`). See the [pinned command fixture](tests/fixtures/managed-kanban-v1.json).
Pass `--sdk-revision <full-pushed-SDK-SHA>` to the same runner to build a
locked Git consumer and exercise its async path through the existing
`warehouse-owner` job. This checks exact retry and explicit readback after
lost replies, stale snapshots and foreign scope, and verifies the linked
journal and final balances against the same isolated Inventory owner.
The live driver reuses the owner's synthetic identities and stock seed against
an authenticated MongoDB replica set. It drops the first signal and
fulfillment replies, replays with the original actors, and checks the linked
journal pair and both balances after Inventory restarts. `--fixtures-only`
checks fixture byte parity and the SHA-256-pinned OpenAPI without Docker.

## Pin in a Cargo consumer

In the consuming workspace, declare the SDK at the reviewed full Git commit
SHA and keep the matching `Cargo.lock`:

```toml
[dependencies]
erp4us-warehouse = { git = "https://github.com/erp4us-org/erp4us-sdk.git", rev = "<reviewed-full-SDK-commit-SHA>" }
erp4us-owner-http = { git = "https://github.com/erp4us-org/erp4us-sdk.git", rev = "<reviewed-full-SDK-commit-SHA>" }
```

For receiving and source-bin debit reads, choose a reviewed SDK commit
containing the applicable support. For the latter, the independent Inventory
evidence pin is `89106b1284e75fbacf83c547ddd8410c4f102d3b`; the older receiving
and reconciliation proof pins above still exercise their own contracts.
Pin any direct `erp4us-owner-http` dependency used for
`Client::with_transport` to the same SDK commit. In a disposable consumer
checkout, resolve intentionally with `cargo update -p erp4us-warehouse`
(or `cargo generate-lockfile` for a new workspace). Review the lock diff and
confirm the exact Git source and SHA for
`erp4us-warehouse` and `erp4us-owner-http` in `cargo metadata --locked --format-version 1`.
Run the relevant `cargo test --locked` and confirm `Cargo.lock` has no further
changes. Commit the reviewed manifest and lock together; restore both together
if rolling back. The SDK and Backend evidence pins are independent.
