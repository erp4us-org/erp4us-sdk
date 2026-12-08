# NovaMotion v1 readback fixture

Use the [shared JSON example](../../contracts/examples/novamotion-readback-v1.json)
in consumer tests for [erp4us#152](https://github.com/erp4us-org/erp4us/issues/152).
It pairs the [owner's NovaMotion v1 order and purchasing scenario][scenario]
with a later, illustrative Manufacturing read. The fixture wrapper groups
three individual `200 application/json` bodies with their common request
scope headers. `scenario_version` versions the example data; it is not an API,
payload or SDK release version. Only the individual bodies are API examples.

| Fixture member | Owner GET operation | What the read tells a consumer |
|---|---|---|
| `sales_order` | [Sales][sales] `/v1/sales/orders/{id}` | Atlas ordered `10` `EA` of `NM-1000/A`, at EUR `2490.00` per piece and EUR `24900.00` total. |
| `expected_supply` | [Procurement][procurement] `/v1/procurement/proposals/by-plan/{plan_id}/purchase-orders/expected-supply?sku=NM-ENDPLATE` | The exact issued line is for `12` `EA`. Its confirmed calendar date is `2027-03-17`; open quantity is unavailable (`outstanding_pieces: null`). |
| `run_release` | [Manufacturing][manufacturing] `/v1/manufacturing/orders/{order_id}/lines/{line_id}/production-runs/{sku}/{revision}/release` | The immutable instructions for `NM-1100/A` call for `10` `EA` of output and `20` end plates as a direct input. |

Keep both scope selectors with each read and join using the exact order/line
and plan IDs. Before release, obtain the plan ID from the exact Sales line's
[Inventory material-plan read][inventory]; expected supply does not carry
the Sales order/line IDs. Within the plan, keep the batch and purchase
order/line IDs; SKU alone cannot identify an issued line. Match item pins by
SKU and revision, including explicit null revision on the end plates. Preserve
whole-piece and money strings verbatim, including trailing zeros. Keep the
supplier's calendar date separate from the owners' UTC observations.

The Sales order ID is derived from the owner scenario namespace. The scope
uses the owner test tenant and organization; the other UUIDs and timestamps
are fixed synthetic examples. In a live stack use the IDs from the authorized
owner responses. Scope headers select a scope; the owners still enforce their
read grants.

## Evidence limits

These are separate observations. The Sales order and Procurement read follow
the owner seed; the Manufacturing example follows the owner's
[opt-in release example][release]. Release needs independent Inventory
readiness evidence. Issuance and supplier confirmation establish no receipt,
allocation or readiness. The expected-supply contract exposes no reconciled
open balance. Release is not evidence of production completion, stock posting,
quality acceptance or customer delivery. There is no single owner contract
for this joined record or a shared observation time. Use the separate
[owner execution and dispatch proof][execution] for stock movements. The
pinned owner contracts do not expose quality acceptance or carrier/customer
delivery confirmation; Sales dispatch reports stock posting only.

For Solution Designer, Workspace and intent-first consumers
([erp4us#189][designer], [#191][workspace], [#192][intent]), expose only the
stage supported by each source. A null balance must stay unknown rather than
turn into zero or the ordered quantity. The [quantity and money decision
brief](value-vocabulary-decision-brief.md) discusses future value types; this
fixture uses the implemented whole-piece/EUR contracts. The owner revision
below is a source reference for fixture evidence, independent of SDK adoption,
runtime or alpha pins.

## Run the offline checks

From the SDK root, use the pinned Rust toolchain, install
`tests/contracts/requirements.txt`, and point the Python check at a local
Backend Git repository containing `9f5b2d998fab0195d781b595b658fe0c8d885f8e`.

```sh
cargo test --locked -p erp4us-messaging --test novamotion_readback
python -B tests/contracts/test_novamotion_readback.py --owner-root /path/to/public/backend -v
```

The [typed Rust reader](../../crates/erp4us-messaging/tests/novamotion_readback.rs)
round-trips the exact JSON values, then checks the linked identifiers and
rejects omitted nulls, a missing organization and an invented zero balance.
Python independently validates the three bodies against the SHA-256-verified
owner OpenAPI responses and checks the scenario inputs against the pinned
source. Neither test calls an owner or needs a broker.

[scenario]: https://github.com/erp4us-org/erp4us/blob/9f5b2d998fab0195d781b595b658fe0c8d885f8e/docs/development/novamotion-order-scenario.md
[sales]: https://github.com/erp4us-org/erp4us/blob/9f5b2d998fab0195d781b595b658fe0c8d885f8e/contracts/openapi/sales-v1.yaml
[procurement]: https://github.com/erp4us-org/erp4us/blob/9f5b2d998fab0195d781b595b658fe0c8d885f8e/contracts/openapi/procurement-v1.yaml
[manufacturing]: https://github.com/erp4us-org/erp4us/blob/9f5b2d998fab0195d781b595b658fe0c8d885f8e/contracts/openapi/manufacturing-v1.yaml
[inventory]: https://github.com/erp4us-org/erp4us/blob/9f5b2d998fab0195d781b595b658fe0c8d885f8e/contracts/openapi/inventory-v1.yaml
[release]: https://github.com/erp4us-org/erp4us/blob/9f5b2d998fab0195d781b595b658fe0c8d885f8e/contracts/examples/manufacturing/novamotion-frame-release-v1.json
[execution]: https://github.com/erp4us-org/erp4us/blob/9f5b2d998fab0195d781b595b658fe0c8d885f8e/docs/development/first-working-erp.md#run-the-isolated-production-and-dispatch-proof
[designer]: https://github.com/erp4us-org/erp4us/issues/189
[workspace]: https://github.com/erp4us-org/erp4us/issues/191
[intent]: https://github.com/erp4us-org/erp4us/issues/192
