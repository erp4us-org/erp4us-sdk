# Manufacturing BOM client

`erp4us-manufacturing` is an opt-in Rust binding for the revision-aware routes in
the [Manufacturing v1.1.0 OpenAPI](https://github.com/erp4us-org/erp4us/blob/5960c766a05e2732095e2a0a5d996a8a58a6ffbf/contracts/openapi/manufacturing-v1.yaml),
from [Backend #546](https://github.com/erp4us-org/erp4us/pull/546).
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

| Client operations | Owner grants and behavior |
| --- | --- |
| `directory`, `detail`, `explode`, `where_used` | `manufacturing.plan.read`; seeing drafts requires `manufacturing.bom-revision.draft`. `detail` with `ArticleStatus` also needs `master-data.article.read`. |
| `create_draft`, `set_line`, `validate_draft` | `manufacturing.bom-revision.draft` and `master-data.article.read`. |
| `update_properties`, `remove_line`, `discard_draft` | `manufacturing.bom-revision.draft`. |
| `release` | `manufacturing.bom-revision.release` and `master-data.article.read`. |

Directory search accepts SKU, name, revision or `SKU/REVISION`, with filters,
sort order and an optional inclusive `as_of` calendar date (`YYYY-MM-DD`).
Reuse the returned `next_after` in the same scope, with the same filters and
order. Detail includes owner-visible revision history. The owner returns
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
revalidates. A timeout or unusable response does not establish whether a write
committed; read the pin before choosing another write.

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
revision the owner selects only an unambiguous applicable released revision.

Where-used supports `paths`, `direct` and `top-level`. The cursor continues the
current query; `complete` and `incomplete_reason` describe traversal coverage
independently of pagination. An incomplete result can have a null `next_after`
and its totals may be partial.

Shared [synthetic wire fixtures](../../contracts/examples/manufacturing-bom-structure.json)
exercise the Rust client and are checked against the exact owner blobs by
`tests/contracts/test_manufacturing_bom_structure.py`. The
[Backend runtime suite](https://github.com/erp4us-org/erp4us/actions/runs/48974178372/job/150631868310)
covers the owner separately. Consumer coordination is tracked in
[Backend #438](https://github.com/erp4us-org/erp4us/issues/438) and
[UI #248](https://github.com/erp4us-org/erp4us-ui/issues/248).
