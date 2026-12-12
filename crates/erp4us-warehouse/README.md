# Inventory warehouse and stock client

This crate tracks the Inventory owner merged in Backend #527: [OpenAPI](https://github.com/erp4us-org/erp4us/blob/b648e4ecede8bdf3362ca305d1a6e6dc0e1759da/contracts/openapi/inventory-v1.yaml) and [warehouse guide](https://github.com/erp4us-org/erp4us/blob/b648e4ecede8bdf3362ca305d1a6e6dc0e1759da/services/inventory/warehouses-v1.md). It is an opt-in SDK candidate with no HTTP runtime dependency.

Bind a `Client` to a tenant/organization `Scope` and supply an application HTTP adapter. The adapter sends one copy of each scope header, authenticates the actor with a bearer token, percent-encodes query parameters and sends write bodies as JSON. Use a configured trusted Inventory origin and bounded request/response sizes and deadlines. Do not follow redirects, cache responses, log credentials or automatically retry writes. The owner returns the access decision; successful layout or stock reads confer no write authority. Inventory must run `provision-warehouse` before serving the routes.

Start with `Browse::new(prefix, limit)` and follow `Page::next` unchanged. The cursor is tied to the same scope and collection. Warehouse pages are live. If a location browse reports `LayoutChanged`, discard its partial tree and restart. To edit or deactivate a warehouse or location, use the revision of the layout the user reviewed. On a conflict or uncertain layout write, re-read and confirm a new edit with the user.

`StockSelection` selects one exact SKU and optional catalog revision; omission selects the unrevisioned item. A location selects direct evidence without descendants. A bucket without a location is the unlocated pool. `total: None` means no evidence, while an observed zero has a total. Preserve unknown physical and reserved counts on legacy pool balances, even when free stock is known. Display owner-supplied quantities directly; location free stock is outside the legacy allocation pool until returned.

Keep the original `Placement`, warehouse, scope and verified actor for manual replay after an uncertain result. An intentional new write uses a new movement UUID and the reviewed layout revision. `Committed` and `Replayed` both acknowledge that movement; refresh stock separately. `Conflict` has no stable owner reason code. Only within-warehouse putaway and return to the original pool are supported.

## Runnable workflow

`examples/warehouse_workflow.rs` uses the typed client for all operations. Its first stdin line is an action, for example:

```json
{"scope":{"tenant_id":"ddcae139-c1e8-47d2-8b48-349cb6f30ce5","organization_id":"3e793fb5-75a7-45f6-8f66-45a58fcec674"},"action":"warehouses","prefix":"MAIN","limit":10}
```

For each stdout `{"headers": …, "request": …}` record, send one reply on stdin: `{"status": 200, "body": {"rows": [], "next_after": null}}` for an empty successful browse, or the real owner's JSON response (`null` for an empty error body). The example emits a final `{"result": …}` or exits with a typed error message. The adapter keeps bearer tokens outside the example protocol.

The [live workflow](../../tests/integration/warehouse_workflow.py) connects the example to the real HTTP owner with synthetic signed identities and a disposable authenticated MongoDB replica set. Build the owner from a clean checkout at `b648e4ecede8bdf3362ca305d1a6e6dc0e1759da` with `cargo build --locked -p inventory`. From the SDK root:

```sh
cargo build --locked -p erp4us-warehouse --example warehouse_workflow
# Use the assigned project name on a disposable Docker runner.
python3 -B tests/integration/warehouse_workflow.py \
  --owner-root "$OWNER_ROOT" \
  --inventory "$OWNER_ROOT/target/debug/inventory" \
  --example target/debug/examples/warehouse_workflow
```

The workflow removes its Compose project and volumes on exit. Restart coverage restarts Inventory with the same replica set.
