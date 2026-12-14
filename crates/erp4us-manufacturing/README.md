# Manufacturing client

`erp4us-manufacturing` is an opt-in Rust binding for the revision-aware routes in
the [Manufacturing v1.1.0 OpenAPI](https://github.com/erp4us-org/erp4us/blob/c9e5d5653bb29df4b6a894fb6050cd4ca27bf31f/contracts/openapi/manufacturing-v1.yaml).
Manufacturing owns the contract and business rules. Existing legacy
`/bom-revisions` and `/requirements:preview` consumers need no migration.
Use an exact reviewed SDK Cargo Git `rev` and commit the consumer lockfile
when adopting this crate. The SDK provides no published package.

## Scoped calls

Create `Client::new(scope, send)` with a caller-provided HTTP adapter, or
borrow an adapter built with `ScopedTransport::with_requests`. The adapter
routes the relative path only to the configured Manufacturing endpoint,
URL-encodes the query once, sends JSON bodies as `application/json`, and sends
the verified actor's bearer identity and both `Scope::headers()` exactly once.
Bound connect and total exchange deadlines and response sizes; disable
redirects, caching and automatic write retries. Manufacturing enforces grants
and verifies the scope; the SDK scope is only a selector.

Async callers can use the same `AsyncClient` for BOM reads, draft authoring
and [production runs](#production-runs). To include authoring, use
`AsyncScopedTransport::with_requests(scope, send)` with an adapter accepting
`erp4us_manufacturing::Request`. Existing BOM read and production-run adapters
using `AsyncScopedTransport::new` continue to work. The adapter receives the
response byte ceiling before collection. It returns `ResponseWithMetadata`;
preserve each initial `Content-Type` header separately. Successful JSON
operations require exactly one `application/json` header; discard returns
`204` with no body. Preserve non-success status codes and bounded problem
bodies for evidence such as `stale_revision` and `ambiguous_revision`.

| Client operations | Owner grants and behavior |
| --- | --- |
| `directory`, `detail`, `explode`, `where_used` | `manufacturing.plan.read`; seeing drafts requires `manufacturing.bom-revision.draft`. `detail` with `ArticleStatus` also needs `master-data.article.read`. |
| `create_draft`, `set_line`, `validate_draft` | `manufacturing.bom-revision.draft` and `master-data.article.read`. |
| `update_properties`, `remove_line`, `discard_draft` | `manufacturing.bom-revision.draft`. |
| `release` | `manufacturing.bom-revision.release` and `master-data.article.read`. |

Directory search accepts SKU, name, revision or `SKU/REVISION`, with filters,
sort order and an optional inclusive `as_of` calendar date (`YYYY-MM-DD`).
Pages default to 25 and accept 1–100 items. Reuse all three fields of the
returned directory `next_after` in the same scope, with the same filters and
order. The async client rejects directory keys over 4 KiB and where-used
cursors over 1,055 bytes (16 maximum-length pins plus separators).
Detail includes owner-visible revision history. The owner returns
`article_status: included` when enrichment succeeds and `unavailable` if it
cannot contact Master Data; lack of per-line facts does not imply a lifecycle
state. Legacy reads can return version `0`.

Start a draft empty, from explicit component lines, or based on another revision
of the same SKU. For PATCH, `Keep` omits a field, `Clear` sends `null`, and `Set`
sends the new value. Body line quantities are integers (1–1,000,000 EA). Draft
edits, discard and release use the version being edited; DELETE routes put it
in the query. Validation inspects a draft without changing it and returns the
inspected version. At the pinned revision it does not read a version from the
request body, so `validate_draft` sends no body. Release checks the version and
revalidates. A transport failure, cancellation, unavailable owner or unusable
success reply leaves the write uncertain. Read the exact pin with `detail`
under the same verified scope and compare its version, state and edited
fields before deciding on another write. A missing or unchanged pin can
race a still-running commit. The SDK performs one call and never retries or
reads back automatically.

Handle authorization, missing records, conflicts and rejections separately.
Structured `400`, `409` and `422` problems retain the owner's code and issues (including candidate
revisions for `ambiguous_revision`). A blocked release is `422 release_blocked`
in the pinned implementation; the OpenAPI description mentions `409`. Both
HTTP categories retain structured problems. `Error` formatting omits raw
transport diagnostics and owner detail.

## Nested BOM example

```sh
cargo run --locked -p erp4us-manufacturing --example nested_bom
```

The fixture-backed example reads a full explosion for ten Machine A units
and the first reverse-usage page for `SCREW-M8`. Two drive modules, one gripper
and one frame per machine produce **20 motors and 360 screws** for the order
quantity. An explosion is gross BOM demand alone. The result uses exact
whole-EA decimal strings on the wire, represented by `WholeEa` in Rust. An
unpinned line is a component; a pinned line is an assembly. With no requested
revision the owner selects only an unambiguous applicable released revision:
zero candidates is `404`, multiple candidates is `409`. An explicit pin
selects that released revision even outside its effectivity window. An `as_of`
date marks nested pin effectivity without replacing pinned children.
In `tree` and `summary` views, projected-out fields are omitted. An empty
array is a returned collection; an unexpected `null` or missing requested
array is an invalid response.

Where-used supports `paths`, `direct` and `top-level`. The cursor continues the
current query; `complete` and `incomplete_reason` describe traversal coverage
independently of pagination. An incomplete result can have a null `next_after`
and its totals may be partial. A complete empty page says there are no results
for this query position; it is distinct from a missing revision or a scope denial.

## Adopt on the existing BOM paths

1. In a Rust consumer for the owner routes, enable `hyper-transport` on the
   pinned `erp4us-owner-http` dependency and bind a peer to the configured
   internal Manufacturing address. Use the original verified bearer and
   selected scope. For BOM authoring and reads use `send_scoped` and retain
   `200`, `201`, `400`, `409` and `422` bodies within the supplied byte cap.
   An oversized body returns a transport error and
   cannot provide problem evidence.

   ```rust
   let peer = erp4us_owner_http::hyper_transport::Peer::new(
       manufacturing_address, manufacturing_host, owner_deadline,
   )?;
   let transport = erp4us_manufacturing::AsyncScopedTransport::with_requests(
       scope,
       |scope, request, max_bytes| {
           peer.send_scoped(&verified_bearer, scope, request, max_bytes, &[200, 201, 400, 409, 422])
       },
   );
   let bom = erp4us_manufacturing::AsyncClient::with_transport(transport);
   let page = bom.directory(&filters, None).await?;
   if let Some(cursor) = page.next_after.as_ref() {
       let next = bom.directory(&filters, Some(cursor)).await?;
       // Render the next page, scoped to the same selection.
   }
   let draft = bom.create_draft(&command).await?;
   let report = bom.validate_draft(&draft.summary.sku, &draft.summary.revision).await?;
   // Present the report; send an explicit release only after approval,
   // with VersionToken { expected_version: report.version }.
   ```

2. Keep the selected SKU and revision separate, and pass both to
   `detail(sku, revision, include)` and to `ExplosionQuery`. Use `where_used`
   for reverse navigation with the selected mode and `as_of`. The existing
   [browser BOM API adapter][ui-adapter] uses the legacy revision and preview
   routes; an explorer can use the same verified scope and the v1.1 owner
   operations, without changing that planning/preview flow. The Rust transport
   is for trusted internal calls; browser clients use Manufacturing's OpenAPI
   through the existing API adapter. The synchronous authoring transport keeps
   its existing methods and owner-specific request type.
3. Use the reviewed SDK Git SHA and commit the consumer lockfile. Verify the
   exact source with `cargo metadata --locked --format-version 1`, then run
   the adopting consumer's tests against the configured owner, including a
   scoped denial and a stale edit. Roll back the call site and its pin/lock
   together; there is no data migration.

Shared [synthetic wire fixtures](../../contracts/examples/manufacturing-bom-structure.json)
exercise the Rust client and are checked against the exact owner blobs by
`tests/contracts/test_manufacturing_bom_structure.py`. The
[Backend runtime suite](https://github.com/erp4us-org/erp4us/actions/runs/48974178372/job/150631868310)
covers the owner separately. Consumer coordination is tracked in
[Backend #438](https://github.com/erp4us-org/erp4us/issues/438) and
[Backend #511](https://github.com/erp4us-org/erp4us/issues/511).
The [locked BOM authoring rehearsal](../../tests/integration/manufacturing_bom.py)
uses the exact candidate SDK with real Manufacturing, Master Data and a
disposable Mongo replica set. It exercises scoped create/copy, line and
property edits, stale conflicts, validation, release/readback, discard and
denials through the same bounded peer.

## Production runs

These opt-in async operations use the release and completion resources in the
[pinned Manufacturing v1.1.0 OpenAPI][run-owner]. The four operations are marked
`proposed` there and implemented in the owner's isolated preview configuration.
Only opt in for a Manufacturing endpoint configured to serve them.

| `AsyncClient` method | Manufacturing grant | Result |
| --- | --- | --- |
| `release_production_run` | `manufacturing.production-run.read` and `manufacturing.production-run.release`; the owner also checks Inventory's scoped material-plan and readiness grants for a new release | `201` new instructions or `200` original instructions |
| `record_production_run_completion` | `manufacturing.production-run.read` and `manufacturing.production-run.complete`; the owner requires a configured completing actor distinct from the releaser | `202` newly recorded actuals or `200` original actuals |
| `production_run_release`, `production_run_completion` | `manufacturing.production-run.read` | `200` saved snapshot or `404` when it is not visible |

Use the exact `ProductionRunKey` (Sales order ID, line ID, SKU and revision)
for all four calls. Prepare `ReleaseProductionRun` with a caller-generated
command ID and the expected frozen plan ID. For completion, send a separate
command ID, the released run ID and the measured output and direct inputs.
`MeasuredPieces::new` takes `0..=1_000_000` whole EA and encodes a decimal
string. A measured zero is real input; Manufacturing decides whether the
measurements match the instructions. An unpinned input sends `"revision": null`.
Neither snapshot establishes that Inventory has posted stock.

Use the shared `erp4us-owner-http` Hyper adapter (enable `hyper-transport`)
and bind the original verified bearer and scope. For a run client, retain
response bodies for `200`, `201`, `202` and `409` within the supplied cap:

```rust
let transport = erp4us_manufacturing::AsyncScopedTransport::new(
    scope,
    |scope, request, cap| peer.send(&verified_bearer, scope, request, cap, &[200, 201, 202, 409]),
);
let manufacturing = erp4us_manufacturing::AsyncClient::with_transport(transport);
let outcome = manufacturing.release_production_run(&run_key, &release_command).await;
```

`RunWriteOutcome` distinguishes new and replayed owner replies. A `409`
retains the owner's typed conflict code when available. Transport failures,
`503` and unusable success responses yield `ProductionRunError::Uncertain`.
Use the corresponding authorized GET and compare its exact pin, plan or run,
and measurements as applicable. A `404` after an interrupted request does not
prove that a still-running command cannot commit. Readback does not expose
the command ID or actor. If the caller explicitly chooses to replay, preserve
the original command ID, body, selector, actor and scope. No method retries
or issues a readback automatically.

Adopt via an exact SDK Cargo Git SHA and commit the consumer lock. Roll back
the call site and pin/lock together. The
[pinned rehearsal](../../tests/integration/manufacturing_runs.py) compiles
the existing Backend Manufacturing SDK dependencies with the exact candidate
in a disposable archive. It sends HTTP via the shared adapter to the real
router and MongoDB store using the owner's synthetic readiness fixture, then
validates the captured command and response bodies against the pinned
OpenAPI. It covers denial, conflicts, lost replies, readback and replay;
live Inventory readiness, the completion relay and stock posting are outside
this SDK HTTP proof.

[run-owner]: https://github.com/erp4us-org/erp4us/blob/167fd072d1d9a66a45126f02c9aa65ccb6281b2d/contracts/openapi/manufacturing-v1.yaml#L119
[ui-adapter]: https://github.com/erp4us-org/erp4us-ui/blob/main/src/bom-revision-api.ts
## Standalone stock runs

`AsyncClient::record_stock_run_completion` records `StockRunActuals` against
an exact released authored BOM SKU, revision and version. Supply a new run UUID
for each physical batch, the intended warehouse and bin, positive whole-EA
planned/good output and direct input quantities, and the explicit unexplained
shortfall (including `"0"`). Input revisions are explicit: `null` for a raw
leaf, the pinned revision for a stocked intermediate. Manufacturing validates
the released definition and freezes the Master Data unit-role pins.

The [owner's v1.2 contract](https://github.com/erp4us-org/erp4us/blob/96a72d3513296801d413fc08d0e83414b1d00db9/contracts/openapi/manufacturing-v1.yaml)
requires `manufacturing.stock-run.read` and `manufacturing.stock-run.complete`
to record, and `master-data.article-unit-roles.read` on the first attempt.
`stock_run_completion` recovers the saved scoped actuals with the read grant.
After an uncertain write, read by run UUID; if deliberately replaying, use the
same UUID, actuals, verified actor and scope. No stock has been posted by
Manufacturing. Use the [separate Inventory operation](../erp4us-warehouse/README.md#standalone-stock-run-posting)
to post stock and recover journal references.

## Measured KG runs

The [owner's v2 contract](https://github.com/erp4us-org/erp4us/blob/d0c4e88069969751f74138737a77c87ec30e4d1d/contracts/openapi/manufacturing-v2.yaml)
uses a separate API. Call `release_measured_definition` at the good output
SKU and revision, with distinct `MeasuredItem` inputs and explicit
stockable residue SKUs. The result pins Article IDs, unit-role revisions
and exact KG increments. A revised input points to a previously released
good output; use `revision: None` for an unversioned raw input or residue.
First release additionally uses the caller's Master Data Article and
unit-role read grants.

Pass the definition fetched or released in the same scope to
`record_measured_run_completion`. Supply a new run UUID, the warehouse pool,
positive KG actuals at the pinned increments, and a nonnegative explicit
variance, including zero. `KgQuantity::parse("39.875")` constructs the
exact value; `microunits()` returns millionths of a kilogram. There is no
unit conversion or rounding. The client checks the definition and echoed
material pins; the owner checks the stored definition and permissions.

Both GETs require `manufacturing.measured-run.read`; the writes also require
`manufacturing.measured-run.release` or `manufacturing.measured-run.complete`,
respectively. Retain `200`, `201` and `409` response bodies with the shared
bounded transport. After an uncertain write, read back via `measured_definition`
or `measured_run_completion`. A missing read can race a commit. For deliberate
replay, retain the exact key, intent, actor and scope. Stock changes only after
[an explicit Inventory post](../erp4us-warehouse/README.md#measured-kg-run-posting-and-stock).

### Planned yield and gross KG input

On Backend #609 or a compatible owner, a supervisor can call
`set_measured_planned_yield(sku, revision, PlannedYield::parse("0.7")?)` with
both `manufacturing.measured-run.read` and `manufacturing.measured-run.release`.
The yield is good output mass divided by gross input mass. The PUT creates
an immutable allowance (`201`), returns the existing result on replay by
the original actor (`200`), or conflicts if the value or actor differs (`409`).
A different allowance requires a new released definition revision.

The planner reads `measured_definition(sku, revision)` in the same scope and
passes it to `preview_measured_requirements(&definition, KgQuantity::parse("71")?)`.
This POST needs only `manufacturing.measured-run.read`. It requires a positive
target on the frozen output increment and returns a single direct input pin,
the yield, exact gross KG and whether the result was rounded up. At `0.7`,
70 KG requires exactly 100 KG, and 71 KG requires 101.5 KG on a frozen
0.125 KG input increment. Multi-input definitions can still record actuals;
the owner rejects setting a yield on them. A preview with no configured yield
returns `Error::Conflict` with `ProblemCode::PlannedYieldNotConfigured` when
the owner supplies its structured problem.

Use the existing `AsyncScopedTransport` and a configured owner peer. With
`Peer::send`, retain `200`, `201`, `409` and `422` for the typed result and
problem codes. The client caps replies at 32 KiB and checks JSON, `no-store`,
the target, revision, frozen input pin and exact ceiling. Gross demand is
planning evidence; the preview performs no availability check, reservation,
purchase demand, actuals recording or stock posting.

After `ProductionRunError::Uncertain`, keep the exact SKU, revision, yield,
verified actor and scope. Deliberately replay that PUT. A preview may show
the configured yield, but has no writer identity and cannot prove that the
original actor committed it. There is no separate yield GET or automatic
retry.

For adoption, use the same `erp4us-manufacturing` and `erp4us-owner-http`
Cargo Git revision (enable `hyper-transport` on `erp4us-owner-http` if using
`Peer`), commit the consumer lockfile and verify it with `cargo build --locked`.
The [standalone consumer](../../tests/integration/measured_run_client.rs) is a
working example of this wiring and its [owner rehearsal](../../README.md#exact-kg-measured-run-rehearsal).
At the pinned Backend revision, Inventory's `material_plan.rs` consumes
the v1 whole-EA gross requirements DTOs for netting. That path is not a
consumer of this v2 read; integrate it only in a planner targeting released
measured KG definitions. The owner writes no stock for either planning
operation. No Backend dependency pin or deployed consumer changes here.
To roll back the client, stop calling these two operations and restore the
previous SDK pin and matching lockfile. Existing immutable allowances remain
with Manufacturing.
