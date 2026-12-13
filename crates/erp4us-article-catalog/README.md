# Master Data Article catalog and management for Rust

Opt into `erp4us-article-catalog` as a Cargo Git dependency at a reviewed
immutable SDK revision. This crate uses the workspace's Serde, JSON and UUID
types and the shared `erp4us-owner-http` scoped adapter. It does not depend on
the SDK server identity crate (whose scope represents verified grants) or NATS.
The default synchronous API does not require an HTTP runtime.

Master Data owns the [HTTP v1 OpenAPI at #523][openapi], the
[paging semantics][paging] and the [catalog guide for browse and edits][guide].
Use only operations available on the selected deployment. In particular,
`POST /v1/articles:search-page` requires the #523 owner or a compatible
deployment. The old `POST /v1/articles:search` remains a bounded operation.

For a compatible [#550 facets owner][facets], use `ClassRevision`,
`FacetQuery::new` and `Client::facets`. This GET requires both the
classification and Article read grants. Serialize the existing typed criteria
as one query value and URL-encode it once. Update the adapter to send
`request.opt_in_headers()` rather than the single-header accessor when using
facets; the SDK opts into boolean, multi-select and bounded numeric variants
independently. Cap collection at `FACETS_MAX_BYTES`. A zero value count is
known, an unknown attribute has no value, and multi-select counts can overlap.
See the [migration guide](../../docs/migration/current-owner-queries.md).

[facets]: https://github.com/erp4us-org/erp4us/blob/caeac7e205d9995e9ab44654e4de652f9b8eba4c/contracts/openapi/master-data-v1.yaml

## Registry Workspace Article goals

With `hyper-transport`, use `workspace::Client::new(&registry_peer,
&original_authorization, scope)` on a trusted private HTTP boundary. Use the
same verified caller and selected tenant/organization for every read. Registry
derives the actor from the bearer, checks `master-data.article.read`, and
forwards the original bearer and scope to Master Data. Neither a client-side
scope selector nor a returned evidence link authorizes another read.

`search(text)` sends `POST /v1/workspace/goals` with `text`,
`mode: "article_search_v1"` and `allow_model: false`. The existing response is
`{"kind":"answer","source":"deterministic","evidence":"/v1/articles:search","data":{"matches":[...],"truncated":false}}`
or `{"kind":"no_match","source":"deterministic","evidence":"/v1/articles:search"}`.
The SDK retains the order, Article fields and truncation of the up-to-ten
ranked results. An empty truncated answer is distinct from a definite miss.

`article_evidence_preview(text)` explicitly selects `article_evidence_v1`.
It mirrors the [internal pilot][workspace-evidence] at Backend #250 merge
`59cc4c09d69b53f4babec2e715a2dd894c76a341`; there is no portable Registry
OpenAPI or stable retrieval contract at this pin. Its response is
`{"kind":"article_evidence","classical":{...},"retrieval":{"coverage":"...","items":[...]}}`.
`classical` is the unchanged search result. Each of at most five items carries
`profile` (`catalog` or `service_parts`), `article_id` (UUID), `revision`
(positive `u32`), `source` (exact `/v1/articles/{article_id}` with canonical
UUID) and `observed_at_unix_seconds` (signed UTC Unix seconds). The SDK
rejects mismatched source paths and duplicate ID/revision pairs and never
follows paths returned by Registry. The observation time is when Registry
verified the owner record; it is not the Article modification time.

- `disabled`: no eligible fixture profiles; `unavailable`: all selected
  profiles failed. Both have empty evidence.
- `incomplete`: partial failure, an unverifiable owner read (including a stale
  revision), or more verified items than fit. The retained items remain useful.
- `complete` (`CompleteWithinBounds` in Rust): the selected lookups and
  verification completed within the pilot's bounds. It can be empty, makes no
  claim about records outside those bounds, and does not change `classical`.

The original Registry statuses (including `401`, `403`, `422`, `429`, and
`503`) remain distinct from a successful response with unavailable retrieval.
Each operation uses one bounded exchange (up to 256 KiB for the response)
and requires `application/json` and `no-store` on success. Use `search` to
roll back from the preview; an unsupported mode is never retried automatically.
Only the owner's disposable, in-process fixtures can supply pilot evidence.

The [pinned owner rehearsal](../../tests/integration/workspace_article_goals.py)
builds the SDK probe and both Backend owners with their committed Cargo locks.
It uses synthetic identities, disposable MongoDB and no model config. It
compares the typed search with the raw owner response and checks exact
evidence, a foreign Article, denied grants and selectors, a stale revision,
and partial and total fixture outages. To reproduce on a disposable Docker
runner with Python 3.13, OpenSSL and the pinned Rust toolchain:

```sh
# Set COMPOSE_PROJECT_NAME to the assigned disposable project.
python -m pip install --require-hashes -r tests/contracts/requirements-jetstream.txt
python -B tests/integration/workspace_article_goals.py /path/to/clean/backend-at-59cc4c0
```

The fixture removes its Compose volumes on exit. This is HTTP interoperability
with the pinned owners; adopting a new SDK Git revision in Backend remains
separate.

[workspace-evidence]: https://github.com/erp4us-org/erp4us/blob/59cc4c09d69b53f4babec2e715a2dd894c76a341/docs/rfc/federated-knowledge.md#article-evidence-pilot

## Use the scoped client

Construct `Client::new(scope, send)` with a `Scope` and a transport callback
`FnMut(Scope, Request) -> Result<Response, E>`. The callback chooses a trusted
Master Data origin, supplies the caller's verified identity and applies the two
`scope.headers()` selectors. Send `request.http()` with the query URL-encoded
once and the body as JSON. Apply `request.opt_in_header()` only to that
operation. The client supplies only the owner-defined classification header
for boolean criteria or multi-select containment when required. The callback
returns the status, optional `Location` and body bytes. Use bounded deadlines
and response sizes; disable redirects, caching and automatic write retries.

Use `browse`, `search` (bounded), `search_page`, `classified_browse` and
`classified_search` to read lists. With paged operations display `Page::page`
and pass `Page::next` to the same method for the next page. Only the typed
client binds its returned continuation to its tenant and organization; a
different scope or a continuation built manually with `request.next(&page)`
requires a fresh first page when using the client.

Use `detail(id)` before `RenameArticle::new(&detail, new_name)`. A successful
`register` validates `201`, its Article body and the relative `Location`; it
does not follow that header. `rename` sends the expected revision from the
same scope and validates the `200` acknowledgement. `readback` makes a
separate fresh detail read for either acknowledgement. A newer revision
may indicate a concurrent edit. If readback fails, retain the acknowledgement
and retry only the read if needed.

Errors retain `OwnerError` for owner status failures. For writes,
`WriteError::NotSent` is local and `WriteError::Rejected` is an explicit
owner rejection. After `409` or `WriteError::Uncertain` (including a lost or
invalid acknowledgement), reconcile current state before any further write.
Use `detail(id)` for rename and `find_by_sku(sku)` for registration. A scoped
read shows current state and does not prove which request produced it.

## Await scoped reads with Hyper

Enable the crate's `hyper-transport` feature to use `AsyncClient::new` with a
configured `erp4us_owner_http::hyper_transport::Peer`, the original verified
Authorization header and the selected tenant/company `Scope`. It supports
`find_by_sku`, `detail`, and unclassified `catalog` pages. Master Data checks
the caller's grant on each request. Catalog continuations keep the scope,
query, filters and sort; use the same verified caller for the traversal.

The transport enforces its per-exchange deadline and caps collected success
bodies at 4 KiB for exact lookup and detail. Catalog pages use 64 KiB for limits
up to 10, scaling with the effective page limit up to 320 KiB for 50 rows.
`200` requires `Content-Type: application/json` and `Cache-Control: no-store`;
error statuses are returned without decoding their bodies. Invalid payloads,
oversize responses, and transport failures (including timeout) are distinct
from an owner denial, a missing resource or an empty catalog page.

Classified catalog requests fail locally with
`ClientError::ClassificationUnsupported`. Use the synchronous client and
its per-request opt-in headers for those, classified search, and facets.
Image content references in a catalog page are data only. Media operations
and commands use the existing synchronous APIs and their adapter instructions.

See the [Manufacturing migration recipe](../../docs/migration/async-manufacturing-article-reads.md)
for the exact owner pin, error mapping and verification commands.

## Use the existing types directly

| Request | Send with the caller's HTTP client | Successful response |
|---|---|---|
| `Browse` | GET `BROWSE_PATH`, serialize as query parameters | 200 `BrowsePage`; `request.next(&page)` handles SKU and name order |
| `Search` | POST `SEARCH_PATH`, serialize as JSON | 200 `SearchResults`; inspect `truncated`, no continuation |
| `SearchPageRequest` | POST `SEARCH_PAGE_PATH`, serialize as JSON | 200 `SearchPage`; continue with `request.next(&page)` |
| `ClassifiedBrowse` | GET `request.path()`, serialize `request.query()` as query parameters | 200 `ClassifiedPage`; continue by last Article UUID |
| `ClassifiedSearch` | POST `request.path()`, serialize as JSON | 200 `ClassifiedSearchPage`; continue with `request.next(&page)` and inspect `truncated` |
| Article detail | GET `article_path(id)` | 200 `ArticleDetail` |
| `RegisterArticle` | POST `REGISTER_PATH`, serialize as JSON | 201 `ArticleDetail` and `Location` |
| `RenameArticle` | POST `request.path()`, serialize as JSON | 200 `ArticleDetail` |

Use the caller's authenticated transport and both scope headers
(`X-Erp4us-Tenant`, `X-Erp4us-Organization`). For classified requests also apply
`request.opt_in_header()` when present. Pageable text and combined search put an
eligible ASCII-case-insensitive exact SKU first. The owner orders the remaining
rows by relevance, binary name or binary SKU (with binary SKU as the tie
breaker). Display rows in response order. The SDK sends the owner's `{sku,name}`
position unchanged; keep the same scope, query, filters, sort, exact class
revision and opt-ins on continuation. Restart when any of these change. Each
page reads the current catalog at the owner; edits between requests can move a
row across the position, so a traversal has no cross-page snapshot or total.

Article `revision`, `assignment_revision` and the class revision are separate.
Open a result with its Article UUID in the same scope. Use the `ArticleDetail`
read before the edit to construct `RenameArticle`; its `expectedRevision` is the
Article revision that the owner checks. Registration and rename require their own
grants. Read back before deciding whether to retry a conflicting or uncertain
write. For an uncertain registration, use the owner's scoped exact-SKU lookup
to check whether it succeeded.

`ClassifiedFilter::All` includes assignments with unknown optional values,
whereas a criterion only matches a recorded value. An explicit `0` or `false`
is a filter value. Interval endpoints are inclusive; pass original canonical
strings to `Decimal::new` and the exact unit code to the decimal predicate.
The owner checks slot compatibility, normalized search token count, units
registered for the selected revision, and permissions.

Check the HTTP status before decoding. `OwnerError::from_status` distinguishes
unavailable (`503`), invalid values (`422`), malformed requests or cursors
(`400`), missing grants (`403`) and other owner failures. After a search `503`,
retain the request that failed to offer a retry from the same position. An
empty, complete first page means no match; an empty, complete continuation means
no further matches. A complete page may still have more pages.

The #523 owner returns `truncated: false` for pageable text and combined search.
When using classified search against the earlier #521 owner, accumulate
`page.truncated` across pages and show that the results may be incomplete even
when the last page is empty. Restart from the first page after upgrading if you
previously started a traversal on a truncated owner.

## Opt into v0.9 article management and PIM

These methods use the same `Client` and scope, against
[Master Data #539, OpenAPI v0.9.0][pim-openapi] (`/v1` routes). The owner
checks the operation grant and both scope selectors on every exchange.
Existing `Article`, `ArticleDetail`, catalog, search and classification
types, constructors and method signatures are unchanged; callers can keep
using an exhaustive match on `Method`. The existing `register` still omits
the lifecycle field. Use `register_with_lifecycle` for an explicit `Draft`
or `Active`. Do not interpret a missing endpoint on an older deployment
as empty management data.

| Workflow | Client methods and revision source |
|---|---|
| Combined catalog | `catalog` with `CatalogRequest` and `CatalogOptions`. Text, sort, lifecycle, preferred, standard kind/reference, image and replacement flags, and an exact class revision with typed criteria are additive. Render `CatalogItem`'s management and optional primary-image projection. Use the returned `Page::next` with the same scope and deployment. Sorting, exact-match priority and keys are owner-defined; pages are live. |
| Management and history | `management` returns the Article revision used by `change_lifecycle` and `set_policy`. `management_history` pages newest first using the owner's `next_before_revision`. Use the owner-supplied `new_document_use`, reason and history; the SDK does not decide eligibility or transitions. |
| Substitutions | `substitutions` returns directional relations, the owner recommendation and the `replaces_truncated` flag. `create_substitution` sends revision `0`; `revise_substitution` uses the independently versioned relation from the acknowledgement or `Scoped<ArticleSubstitutions>::substitution`. To find a withdrawn relation, read with `include_withdrawn: true`. Validity dates use `YYYY-MM-DD`; the owner validates dates, direction and eligibility. |
| Images | `images` returns metadata, the storage declaration and the independent image-list revision (initially `0`). `describe_image`, `reorder_images` and `make_image_primary` work with the JSON adapter. `upload_image` and `remove_image` take the same scoped revision source with an image-aware adapter. `image_bytes` fetches an original or thumbnail by Article and image UUID. |

Use the scoped snapshot you edited from for each mutation. A mutation can
accept the preceding acknowledgement or a fresh read. Pass a new image
order containing all current IDs; Master Data checks that the set matches
and uses the first as primary. `409` means an explicit rejection; after
that or an uncertain result read the relevant management, relation or
image snapshot again before deciding on a new write. The SDK cannot infer
that a write rolled back from a timeout, `503`, or an invalid
acknowledgement. It does not retry.

### Image-aware adapter

Legacy adapters keep the same `Request`, `Response`, and `Scope` interface.
To enable byte operations and DELETE, handle `request.image_http()` inside
the existing adapter, then construct the client with `.with_image_http()`.
The extension is available by reference; it is deliberately omitted from
`Request`'s JSON serialization and must be carried explicitly by an IPC
adapter. For every request select the configured Master Data origin, send
the caller's authorized identity and the two scope headers exactly once,
URL-encode any query once, and use bounded timeouts without redirects,
caching, or automatic write retries.

- `ImageHttp::Upload`: use `request.http()`'s POST path and query;
  send the supplied raw `bytes` with `content_type.as_str()`. The SDK
  refuses empty bytes and bodies above the metadata snapshot's advertised
  limit; the owner still checks type, size, content, and current revision.
- `ImageHttp::Download`: on status `200`, require a media type from
  `variant.accepted_content_types()` and enforce `max_bytes` **while reading**
  the response. Return the raw body in `Response` (the SDK checks the size
  again). For other statuses return the status without trying to decode
  image data. Choose a caller-appropriate cap even when using owner metadata.
- `ImageHttp::Delete`: use DELETE with `request.http()`'s path and query
  and no body. The shared `Method` still uses GET to represent the query
  carrier for this operation. Without an explicit opt-in the SDK returns
  `ImageHttpUnsupported` before invoking the adapter.

Use the UUID-based byte operations rather than following response URLs or
redirects. With no storage, metadata and management remain available, but
image uploads and existing image content may receive `503`. An older
image can have no `thumbnail`, and its thumbnail request can return `404`.
If acceptable to the caller, fetch the original separately with an explicit
byte bound. `404` also represents an absent or foreign resource; the SDK
does not auto-fallback. A content `502` maps to `InvalidImageContent`.

### Pinned PIM rehearsal

The `article-pim-owner` CI job builds the unchanged owner lock at #539 and
runs both the new [PIM workflow](examples/pim_workflow.rs) and the existing
catalog workflow with scoped synthetic identity and disposable MongoDB.
The [driver](../../tests/integration/article_pim_workflow.py) reuses the
owner's private Garage fixture and validates successful JSON exchanges
against its pinned OpenAPI. It covers byte round trips and media types,
independent revisions, management history, withdrawn substitutions, stale
writes, role and scope denial, and restart without storage with legacy image metadata.
With the same pinned clean owner checkout and a disposable Docker runner:

```sh
# Install tests/contracts/requirements.txt in a disposable Python environment.
export CARGO_TARGET_DIR="$TMPDIR/sdk-target"
cargo build --locked -p erp4us-article-catalog --example pim_workflow --example catalog_workflow
(
  cd "$OWNER_CHECKOUT"
  CARGO_TARGET_DIR="$TMPDIR/pim-owner-target" CARGO_PROFILE_DEV_DEBUG=0 \
    CARGO_INCREMENTAL=0 cargo build --locked -p master-data
)
python3 -B tests/integration/article_pim_workflow.py \
  --owner-root "$OWNER_CHECKOUT" \
  --master-data "$TMPDIR/pim-owner-target/debug/master-data" \
  --example "$CARGO_TARGET_DIR/debug/examples/pim_workflow" \
  --catalog-example "$CARGO_TARGET_DIR/debug/examples/catalog_workflow"
```

Keep the assigned `COMPOSE_PROJECT_NAME` set. The MongoDB harness tears
down its project and volumes; the owner fixture removes the Garage
container. This exercises the loopback adapter with synthetic identity,
not provider-specific S3 behavior, OIDC, or a deployed consumer.

## Run the consumer integration

The [catalog workflow example](examples/catalog_workflow.rs) opens the catalog,
pages through text search, narrows it with two typed facets, then opens the first
classified result (or first text result if there is no classified hit). Optional
explicit write arguments demonstrate registration, revision-aware rename and a
fresh readback.

```sh
cargo run --locked -p erp4us-article-catalog --example catalog_workflow -- \
  "$CLASS_ID" "$CLASS_REVISION" 'stainless bol' "$THREAD_ID" M8 \
  "$MATERIAL_ID" 'Stainless steel'
# Optional final arguments: SKU NEW_ARTICLE_NAME RENAMED_NAME
```

The [loopback test driver][workflow-test] supplies the scope as the first
JSON line on stdin (`tenant_id`, `organization_id`). The example emits a
`headers` list and one `request` object per line on stdout. The driver
translates the requests into HTTP and feeds back
`{"status":200,"location":null,"body":{...}}` lines on stdin. Registration
requires the owner's `Location` in the reply. Results and errors go to stderr.

To run it locally, build Master Data at
`a1530dae840a4179a56f95d75068d1a50d22074a`, initialize its synthetic fixture
identity, and start it on loopback with an empty disposable MongoDB replica set.
Use the owner's [local run guide][owner-development] for starting the service;
the fixture is independent of demo seeds. From the SDK root, install
`tests/contracts/requirements.txt` in a temporary Python environment and run:

```sh
python3 -B tests/integration/article_catalog_workflow.py "$OWNER_CHECKOUT" \
  --port "$OWNER_PORT" --fixture-identity-dir "$SYNTHETIC_IDENTITY_DIR"
```

The existing SDK CI Owner job runs the same driver with `--master-data` and the
locked #523 binary, the disposable MongoDB Compose fixture, and generated
synthetic identity. The driver checks the actual SDK requests and responses
against the pinned OpenAPI. It covers both searches beyond 128 matches, exact
SKU priority, empty and terminal pages, write/readback grant and scope denials,
stale revision rejection after a competing edit, and a lost committed reply.

### Historical #521 replay

The [Rust consumer test](tests/owner_catalog.rs) serializes requests, decodes
recorded owner responses and follows each cursor by replaying the exchanges:

```sh
cargo test --locked -p erp4us-article-catalog --test owner_catalog
```

The checked-in capture comes from the exact #521 source build
(`19d2ab059294a1abd67e6c1fa65ac80789ad0237`) with synthetic scoped identity
and a disposable MongoDB replica set. The [capture script][capture] uses the
[owner's Python integration fixture][fixture] to seed and test the running
owner over loopback. To repeat against a fresh local owner, initialize its
synthetic fixture identity, start it against a disposable database and run:

```sh
python3 -B tests/integration/article_catalog_owner.py "$OWNER_CHECKOUT" \
  "$TMPDIR/article-catalog.json" --port "$OWNER_PORT" \
  --fixture-identity-dir "$SYNTHETIC_IDENTITY_DIR" --rust-example
ARTICLE_CATALOG_CAPTURE="$TMPDIR/article-catalog.json" \
  cargo test --locked -p erp4us-article-catalog --test owner_catalog
```

With `--rust-example` the [executable Rust consumer](examples/classified_search.rs)
emits a serialized request to the Python transport and reads each genuine
response back before requesting another page. The driver asserts that it
finishes paging and displays truncation even on the final page. The default
Rust test has no network or credentials. The existing pinned consumer
rehearsal and historical #66 fixture retain their original scope.

[openapi]: https://github.com/erp4us-org/erp4us/blob/a1530dae840a4179a56f95d75068d1a50d22074a/contracts/openapi/master-data-v1.yaml
[pim-openapi]: https://github.com/erp4us-org/erp4us/blob/429dc7a0f373a97023bf438a94647bad9e1c77c7/contracts/openapi/master-data-v1.yaml
[paging]: https://github.com/erp4us-org/erp4us/blob/a1530dae840a4179a56f95d75068d1a50d22074a/docs/development/article-classification.md#page-through-article-text-and-facets
[guide]: https://github.com/erp4us-org/erp4us/blob/19d2ab059294a1abd67e6c1fa65ac80789ad0237/services/master-data/article-catalog.md
[owner-development]: https://github.com/erp4us-org/erp4us/blob/a1530dae840a4179a56f95d75068d1a50d22074a/README.md#run-the-first-slice
[fixture]: https://github.com/erp4us-org/erp4us/blob/19d2ab059294a1abd67e6c1fa65ac80789ad0237/tests/integration/classified_article_search.py
[capture]: ../../tests/integration/article_catalog_owner.py
[workflow-test]: ../../tests/integration/article_catalog_workflow.py
