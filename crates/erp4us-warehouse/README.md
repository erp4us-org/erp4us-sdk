# erp4us-warehouse

Scoped client for Inventory warehouse operations: warehouse and location layout, stock reads and the
stock directory, stock counts and reconciliation, placements, transfers and the movement journal,
reservations and Sales order admission/settlement, managed Kanban, purchase receiving, and posting
of stock runs and measured KG runs. Transport-independent. Business client; planned to move to the
Inventory service.

```rust
use erp4us_warehouse::{Browse, Client, Request, Response, Scope};

let mut client = Client::new(scope, |scope: Scope, request: Request| -> Result<Response, MyError> {
    adapter.send(scope, request) // trusted origin, verified bearer, scope.headers(), JSON bodies
})?;
let mut browse = Browse::new(None, Some(50))?;
loop {
    let page = client.warehouses(&browse)?;
    show(&page.rows);
    match page.next { Some(next) => browse = next, None => break }
}
```

`AsyncClient` (over `AsyncScopedTransport`) covers fulfillment, Kanban, stock-run and measured-run
posting. Examples: `warehouse_workflow.rs`, `scoped_owner_reads.rs`.

Feature `measured-runs` adds measured KG run posting and exact pool balances.

## Behavior

- Inventory authorizes every call; scope headers and successful reads confer no write authority.
- Cursors are tied to scope and collection; follow `Page::next` unchanged. Pages are live; restart
  a location browse on `LayoutChanged`.
- Quantities are canonical whole-EA decimal strings. `None` totals mean no evidence, distinct from
  an observed zero.
- Writes take caller-generated IDs and the reviewed revision or snapshot. Outcomes distinguish
  committed (`201`) from replayed (`200`). Each write is sent once; after a lost reply or `503`, read
  back or replay the identical intent.
- `409` problems are typed (e.g. `OwnerError::StockCountConflict`, `PurchaseReceiptConflict`).
  Response bodies are size-capped before decoding.
