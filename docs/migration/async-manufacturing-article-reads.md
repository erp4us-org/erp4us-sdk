# Adopt async Master Data Article reads in Manufacturing

The [reviewed Backend #562 head][backend] already forwards Manufacturing's
original bearer and selected tenant/company over the shared bounded Hyper
transport. Replace the remaining Article wire code in
[`services/manufacturing/src/bom/article.rs`][article] in a downstream change.
Master Data owns [HTTP v1, OpenAPI `0.9.0`][openapi]. The OpenAPI, Article
schema and its registration-field reference are byte-identical at Backend
`main` `151c6af6b83309039ddabef34b4cb0245cc50cf9` and the reviewed #562 head
`8d12ec1a6c92c9805e2a8b843a530765f469bf0f`.

## Wire the existing call sites

Add `erp4us-article-catalog` with `features = ["hyper-transport"]` at the
reviewed immutable SDK Git revision. Use the same `rev` for the workspace's
other SDK Git dependencies and keep the existing root nkeys patch. Retain the
configured `MANUFACTURING_MASTER_DATA_ADDR`, fixed Master Data `Host` and
per-call peer deadline. Build `AsyncClient` for the verified request, using its
original Authorization header and scope selectors:

```rust
use erp4us_article_catalog::{
    AsyncClient, CatalogItem, CatalogOptions, CatalogRequest, ClientError,
    OwnerError, Scope as OwnerScope,
};
use erp4us_owner_http::hyper_transport::Error as TransportError;
use axum::http::StatusCode;

let client = AsyncClient::new(
    peer,
    bearer,
    OwnerScope { tenant_id: scope.tenant, organization_id: scope.organization },
);
```

- In [`bom.rs::Command::resolve`][register], keep `article::lookup` as the
  status/projection boundary. Call `client.find_by_sku(sku).await` and use
  `detail.article.id` and `.name`. Remove the local lookup DTO and wire
  validation. Preserve the existing enclosing three-second recipe timeout.
- In `article::facts`, use `client.catalog` with the SKU as text, no filters,
  relevance order, and limit 10. The pinned owner prioritizes an eligible
  exact SKU on the first page. Keep exact case-sensitive equality when choosing
  the Article; a fuzzy hit is not a match. Keep the 64 KiB collection bound.
- In [`structure/drafts.rs`][drafts], consume `CatalogItem` or project it into
  the existing application `Facts`: `item.article.{id,name}`,
  `item.management.facts.lifecycle`, `item.management.new_document_use`, and
  `item.management.replacement_count`. Use the existing SDK lifecycle/advice
  enums. Handle non-exhaustive matches without defaulting to allowed.
  Keep the consumer's lifecycle policy, BOM revision pins and exact
  `pieces`/unit values in Manufacturing. `article.revision` is an Article
  record revision, never a BOM pin. Keep `facts_many`'s distinct SKUs, eight
  concurrent lookups per chunk, cancellation and batch error propagation.

```rust
fn owner_status(error: ClientError<TransportError>, exact_lookup: bool) -> StatusCode {
    match error {
        ClientError::Owner(OwnerError::Unauthorized) => StatusCode::UNAUTHORIZED,
        ClientError::Owner(OwnerError::Forbidden) => StatusCode::FORBIDDEN,
        ClientError::Owner(OwnerError::NotFound) if exact_lookup => {
            StatusCode::UNPROCESSABLE_ENTITY
        }
        _ => StatusCode::SERVICE_UNAVAILABLE,
    }
}

async fn facts(client: &AsyncClient<'_>, sku: &str) -> Result<Option<CatalogItem>, StatusCode> {
    let request = CatalogRequest::new(CatalogOptions {
        query: Some(sku.to_owned()),
        limit: Some(10),
        ..CatalogOptions::default()
    })
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let page = client.catalog(&request).await.map_err(|error| owner_status(error, false))?;
    Ok(page.page.items.into_iter().find(|item| item.article.sku == sku))
}
```

In the exact lookup wrapper, map errors with `owner_status(error, true)`.
In the catalog wrapper `None` means a successful read without the exact item;
403, 404, 503, malformed replies, oversize data and timeouts are errors.
If a caller needs to display a full catalog traversal, pass `Page::next` to
`catalog` with the original caller and scope and apply an overall deadline or
page budget. Each page is a live read. The catalog body has no echoed scope;
the trusted owner enforces both selectors and grants on every exchange.
Keep classified and media calls on the existing Article adapter, which
handles their per-request instructions.

## Verify or roll back

Run the SDK's loopback tests and fixture contract comparison. The latter reads
only the Git blobs at the two exact Backend pins; it does not check out or
build Backend. Install `tests/contracts/requirements.txt` in a temporary
Python environment first.

```sh
cargo test --locked -p erp4us-article-catalog --features hyper-transport --test async_reads
python -B tests/contracts/article_async_reads.py --owner-root "$OWNER_CHECKOUT"
```

The loopback suite proves HTTP framing, caller/scope forwarding, scoped cursor
replay, exact lifecycle facts, owner status mapping, malformed/oversize
rejection, timeout and caller cancellation. The responder is synthetic; it
does not prove Master Data's live authorization or Manufacturing's BOM storage
behavior. When adopting downstream, review the Cargo lock change, verify the
exact Git sources with `cargo metadata --locked --format-version 1`, and
rerun the [BOM owner reads][bom-tests] and [BOM integration][bom-integration]
with the real Master Data owner. Check absence and denial separately from
outage and confirm no change to BOM pins, lifecycle admission or quantities.
Rollback restores the call sites, Cargo declarations and lock together; the
reads add no persisted state.

[backend]: https://github.com/erp4us-org/erp4us/pull/562/commits/8d12ec1a6c92c9805e2a8b843a530765f469bf0f
[article]: https://github.com/erp4us-org/erp4us/blob/8d12ec1a6c92c9805e2a8b843a530765f469bf0f/services/manufacturing/src/bom/article.rs
[register]: https://github.com/erp4us-org/erp4us/blob/8d12ec1a6c92c9805e2a8b843a530765f469bf0f/services/manufacturing/src/bom.rs#L129-L150
[drafts]: https://github.com/erp4us-org/erp4us/blob/8d12ec1a6c92c9805e2a8b843a530765f469bf0f/services/manufacturing/src/structure/drafts.rs
[openapi]: https://github.com/erp4us-org/erp4us/blob/151c6af6b83309039ddabef34b4cb0245cc50cf9/contracts/openapi/master-data-v1.yaml
[bom-tests]: https://github.com/erp4us-org/erp4us/blob/8d12ec1a6c92c9805e2a8b843a530765f469bf0f/services/manufacturing/tests/bom_owner_reads.rs
[bom-integration]: https://github.com/erp4us-org/erp4us/blob/8d12ec1a6c92c9805e2a8b843a530765f469bf0f/tests/integration/bom_structure.py
