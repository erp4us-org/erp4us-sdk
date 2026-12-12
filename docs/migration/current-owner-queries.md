# Adopting the Procurement, facet and BOM reads

The current public Backend source pin is
[`caeac7e205d9995e9ab44654e4de652f9b8eba4c`][owner] (#543, #546 and #550).
The compatibility fixtures refer to that source, independently of deployment
or the existing pinned consumer rehearsal. The owners define the contracts;
the SDK uses their public representations. Integrate in a separate Backend
PR, coordinated with [Backend #553](https://github.com/erp4us-org/erp4us/issues/553).

## Inventory: replace the v1 receipt-source wire DTO first

For the newer awaitable client and exact response metadata, use the
[Inventory migration recipe](async-inventory-owner-reads.md).
The following describes the earlier body-only compatibility path.

In [`receipt/source.rs`][inventory] and [`receipt/source/owner.rs`][receiver],
replace the local v1 wire `Source`, `Line`, `Each` and UUID/quantity decoding
with `erp4us_procurement::PurchaseReceiptSource`. Keep `Receiver::verify`,
the verified `erp4us_identity::Scope`, the stored plan and the pre-existing
Inventory permission checks. Use `PurchaseReceiptSource::request(plan)` for
the relative route, and preserve the current async Hyper adapter, fixed peer,
verified bearer, exact selectors, media-type check, three-second deadline and
16 KiB streaming limit. Pass the successful `Response` to
`PurchaseReceiptSource::decode(plan, &response)`; use `.line(PurchaseLineKey {
purchase_order_id, purchase_line_id })` with the stored IDs. Build Inventory's
local `Selected`/`IssuedLine` with the authenticated actor and scope, the source
SKU and optional revision, and `ordered_pieces.get()` (bounded to 1,000,000).
Keep tuple-not-found mapped to 404 and invalid source/unavailable mapped to 503.
Preserve owner 403/404 and the existing handling of owner 401 as upstream
unavailable after verification. Re-run the receiver, receipt posting and
intent proofs with the same actor forwarding and separation rules.

The Inventory v3 exact configured-unit path, receipt post, and receipt timing
code keep their distinct contracts. Do not point them at this whole-EA v1
source or use client-supplied receipt evidence in place of Inventory's own
owner exchange.

## Buyer views, Master Data and Manufacturing consumers

- **Existing buyer lookup / readback:** replace ad hoc directory JSON with
  `DirectoryBrowse::new(DirectoryOptions { … })` and `Client::directory`.
  Combine exact filters and keep `page.next` on the same actor, scope and
  filter set. Open details with `issued_batch(item.plan_id)`. Use PO numbers
  for display or exact search only. Keep the existing issue command/replay
  adapter; the SDK does not issue orders.
- **Product catalog faceting:** use `FacetQuery::new(class, &criteria)` and
  `Client::facets` to discover available values at the selected class revision.
  Then use `CatalogClassification::new(class, criteria)` and the existing
  `Client::catalog` for Article rows. Send all `Request::opt_in_headers()` once
  per operation. Keep owner 403/404/422/503 visible; treat old owners without
  the endpoint as unable to offer facet counts. Counts and rows are separate
  live reads. No Partner route changed. In Procurement's
  [`master_data/articles.rs`][articles] and [`partners.rs`][partners], exact-SKU
  and Partner-detail reads can reuse `ArticleDetail` and `Partner` with the
  same async scope, ID, revision and supplier-role checks. Exact-name
  `matches`/`hasMore` is a different operation; do not replace it with text
  search or conflate a live Partner with a frozen supplier snapshot.
- **BOM navigation:** use the existing `erp4us_manufacturing::Client`
  `directory`, `detail`, `explode` and `where_used` methods and keep
  `manufacturing.plan.read` plus the owner-required grants for draft and
  Article status. Pass the exact SKU/revision and keep the original
  scope, mode, `as_of` and limit across pages. Use the complete directory
  cursor (three owner keys), or `next_after` unchanged for where-used. A
  terminal page with `complete: false` is incomplete; keep the reason and
  do not infer absence from it. Explosion is gross whole EA; keep an
  ambiguous-revision conflict visible. Retain the immutable legacy
  requirements-preview route for the existing Inventory netting caller.

## Pin, verify and roll back

Choose the full reviewed SDK **Git commit SHA** after merge, using the same
`git = "https://github.com/erp4us-org/erp4us-sdk", rev = "<40-character SHA>"`
for SDK crates used together. Add the selected packages under Backend
`[workspace.dependencies]` and `.workspace = true` dependencies only in the
adopting service. Reconcile `Cargo.lock` in the same commit, retaining the
consumer's existing `nkeys` patch. Verify `cargo metadata --locked --format-version 1`
resolves the selected SDK packages (and identity/messaging if moved) from the
expected exact Git source; verify affected owner tests with `--locked` and
ensure tests leave the lock unchanged. To roll back, restore the previous
consumer implementation, dependency declarations and lock together. Missing
optional routes stay unavailable; do not fabricate historical evidence. No
stored business data needs conversion for these reads.

## Evidence

The [Procurement][purchase-fixture], [facets][facet-fixture] and [BOM][bom-fixture]
JSON exchanges carry synthetic scope headers, relative requests and responses.
They can be used without Rust. Pass query values to the HTTP encoder once.
Use the existing pinned BOM fixture for the earlier #546 proof; its OpenAPI
and Article SKU schema are byte-identical at the current owner pin.

```sh
cargo test --locked -p erp4us-procurement -p erp4us-article-catalog -p erp4us-manufacturing
python -B tests/contracts/test_current_owner_queries.py --owner-root "$OWNER_CHECKOUT" -v
```

For a focused live owner rehearsal, build the untouched Backend checkout at
the pin above with `cargo build --locked -p master-data -p manufacturing`
and `cargo test --locked -p procurement --no-run`, using a target directory in
`$TMPDIR`. Pass the latter command's `src/main.rs` test executable to the
following command, on a runner with an isolated Docker daemon and a unique
`COMPOSE_PROJECT_NAME`:

```sh
python -B tests/integration/current_owner_queries.py \
  --owner-root "$OWNER_CHECKOUT" --owner-target "$OWNER_TARGET" \
  --procurement-test "$PROCUREMENT_TEST_BINARY"
```

This exercises the actual owner routes, synthetic bearer policies and real
MongoDB with the pin's fixtures. The SDK clients separately consume the
language-neutral fixture bodies in locked Rust tests. The live rehearsal is
optional; the existing SDK CI contract lane validates the new exchanges against
the pinned OpenAPI. Neither proof establishes Backend runtime adoption.

[owner]: https://github.com/erp4us-org/erp4us/tree/caeac7e205d9995e9ab44654e4de652f9b8eba4c
[inventory]: https://github.com/erp4us-org/erp4us/blob/caeac7e205d9995e9ab44654e4de652f9b8eba4c/services/inventory/src/receipt/source.rs
[receiver]: https://github.com/erp4us-org/erp4us/blob/caeac7e205d9995e9ab44654e4de652f9b8eba4c/services/inventory/src/receipt/source/owner.rs
[articles]: https://github.com/erp4us-org/erp4us/blob/caeac7e205d9995e9ab44654e4de652f9b8eba4c/services/procurement/src/master_data/articles.rs
[partners]: https://github.com/erp4us-org/erp4us/blob/caeac7e205d9995e9ab44654e4de652f9b8eba4c/services/procurement/src/partners.rs
[purchase-fixture]: ../../contracts/examples/procurement-purchase-reads-v1.json
[facet-fixture]: ../../contracts/examples/article-classification-facets-v1.json
[bom-fixture]: ../../contracts/examples/manufacturing-bom-structure.json
