# Master Data Article catalog for Rust

Opt into `erp4us-article-catalog` as a Cargo Git dependency at a reviewed
immutable SDK revision. This crate uses the workspace's Serde, JSON and UUID
types. It does not depend on the SDK server identity crate (whose scope
represents verified grants), NATS, or an HTTP runtime.

Master Data owns the [HTTP v1 OpenAPI at #521][openapi] and the
[catalog guide][guide]. That revision includes [#519][browse-pin]'s name sort
and exact SKU priority. The SDK models public reads only and keeps the existing wire names.
For deployments predating these owner revisions, omit the newer opt-ins and
use only operations available on the selected deployment.

| Request | Send with the caller's HTTP client | Read on HTTP 200 |
|---|---|---|
| `Browse` | GET `BROWSE_PATH`, serialize as query parameters | `BrowsePage`; `request.next(&page)` handles SKU and name order |
| `Search` | POST `SEARCH_PATH`, serialize as JSON | `SearchResults`; inspect `truncated`, no continuation |
| `ClassifiedBrowse` | GET `request.path()`, serialize `request.query()` as query parameters | `ClassifiedPage`; continue by last Article UUID |
| `ClassifiedSearch` | POST `request.path()`, serialize as JSON | `ClassifiedSearchPage`; continue with the owner's `{sku,name}` position and inspect `truncated` |

Use the caller's authenticated transport and both scope headers
(`X-Erp4us-Tenant`, `X-Erp4us-Organization`). For classified requests also apply
`request.opt_in_header()` when present. Keep the same scope selection, query,
filters, sort, exact class revision and opt-ins when following a continuation.
Restart from the first request when any of these change. The reads do not
provide a snapshot. Article `revision`, `assignment_revision` and the class
revision are separate. A returned Article UUID can be used under the same
scope at `/v1/articles/{id}`.

`ClassifiedFilter::All` includes assignments with unknown optional values,
whereas a criterion only matches a recorded value. An explicit `0` or `false`
is a filter value. Interval endpoints are inclusive; pass original canonical
strings to `Decimal::new` and the exact unit code to the decimal predicate.
The owner checks slot compatibility, normalized search token count, units
registered for the selected revision, and permissions.

Handle non-200 responses before decoding a page (in particular, a 503 means
unavailable). In classified search, `next()` returning `None` only ends
paging within the evaluated set. Accumulate `page.truncated` across pages and
show that the results may be incomplete even when the last page is empty.
An empty, complete first page means no match; an empty, complete continuation
means no further matches.

## Run the consumer integration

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

[openapi]: https://github.com/erp4us-org/erp4us/blob/19d2ab059294a1abd67e6c1fa65ac80789ad0237/contracts/openapi/master-data-v1.yaml
[browse-pin]: https://github.com/erp4us-org/erp4us/blob/7069a0546c59d17f305fa3ca8574b2e91dd5eaf3/services/master-data/article-catalog.md
[guide]: https://github.com/erp4us-org/erp4us/blob/19d2ab059294a1abd67e6c1fa65ac80789ad0237/services/master-data/article-catalog.md
[fixture]: https://github.com/erp4us-org/erp4us/blob/19d2ab059294a1abd67e6c1fa65ac80789ad0237/tests/integration/classified_article_search.py
[capture]: ../../tests/integration/article_catalog_owner.py
