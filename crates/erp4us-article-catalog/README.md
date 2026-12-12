# Master Data Article catalog for Rust

Opt into `erp4us-article-catalog` as a Cargo Git dependency at a reviewed
immutable SDK revision. This crate uses the workspace's Serde, JSON and UUID
types. It does not depend on the SDK server identity crate (whose scope
represents verified grants), NATS, or an HTTP runtime.

Master Data owns the [HTTP v1 OpenAPI at #523][openapi], the
[paging semantics][paging] and the [catalog guide for browse and edits][guide].
Use only operations available on the selected deployment. In particular,
`POST /v1/articles:search-page` requires the #523 owner or a compatible
deployment. The old `POST /v1/articles:search` remains a bounded operation.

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

The example emits one JSON request per line on stdout: `method`, `path`, and
`query` for browse or `body` and `opt_in_header` for POST. A caller supplies the
HTTP transport, scope and identity, URL-encodes GET parameters, and sends POST
bodies as JSON. It feeds back `{"status":200,"body":{...}}` lines on stdin.
Results and errors go to stderr. The [loopback test driver][workflow-test] is a
working transport example for synthetic data, including explicit write grants.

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

The driver checks the actual SDK requests and responses against the immutable
OpenAPI schemas. It verifies both searches with more than 128 matches, order
including exact SKU priority, terminal and empty pages, scope denial, and
validation errors, plus detail/registration/rename/readback including stale
revision rejection.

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
[paging]: https://github.com/erp4us-org/erp4us/blob/a1530dae840a4179a56f95d75068d1a50d22074a/docs/development/article-classification.md#page-through-article-text-and-facets
[guide]: https://github.com/erp4us-org/erp4us/blob/19d2ab059294a1abd67e6c1fa65ac80789ad0237/services/master-data/article-catalog.md
[owner-development]: https://github.com/erp4us-org/erp4us/blob/a1530dae840a4179a56f95d75068d1a50d22074a/README.md#run-the-first-slice
[fixture]: https://github.com/erp4us-org/erp4us/blob/19d2ab059294a1abd67e6c1fa65ac80789ad0237/tests/integration/classified_article_search.py
[capture]: ../../tests/integration/article_catalog_owner.py
[workflow-test]: ../../tests/integration/article_catalog_workflow.py
