# Immutable BOM revisions and gross requirements

This offline fixture is for planning UI and integration consumers of Manufacturing.
Its evidence pin is [Backend #349 at `8a0b421a786b5fbae61402ad72ebb86bb2874b57`](https://github.com/erp4us-org/erp4us/commit/8a0b421a786b5fbae61402ad72ebb86bb2874b57):
the [Manufacturing v1 OpenAPI](https://github.com/erp4us-org/erp4us/blob/8a0b421a786b5fbae61402ad72ebb86bb2874b57/contracts/openapi/manufacturing-v1.yaml),
its [Article SKU reference](https://github.com/erp4us-org/erp4us/blob/8a0b421a786b5fbae61402ad72ebb86bb2874b57/contracts/schemas/register-article-v1.json),
and the [owner's scoped authoring test](https://github.com/erp4us-org/erp4us/blob/8a0b421a786b5fbae61402ad72ebb86bb2874b57/tests/integration/manufacturing.py).
The [synthetic exchanges](../../contracts/examples/manufacturing-bom-revision.json)
adapt that test's tray and field repair kit. Article IDs are synthetic substitutes
for the IDs returned by Master Data; preview tree values follow the pinned
[owner serializer](https://github.com/erp4us-org/erp4us/blob/8a0b421a786b5fbae61402ad72ebb86bb2874b57/services/manufacturing/src/domain.rs).

## Send and retain exact references

All three operations require an access token and both `X-Erp4us-Tenant` and
`X-Erp4us-Organization` selectors. Selectors identify the intended scope;
the owner verifies the actor and grants independently.

| Operation | Input | Evidence to retain |
| --- | --- | --- |
| `POST /v1/manufacturing/bom-revisions` | JSON `sku`, `revision`, `components`; each line has a SKU, `pieces` as a JSON integer (1–1,000,000 whole EA per output piece), and an optional `revision`. | `201` snapshots the output and component Article UUIDs (`article_id`) and names. Creation requires `manufacturing.bom-revision.create` and the same actor's `master-data.article.read` in scope. |
| `GET /v1/manufacturing/bom-revisions/{sku}/{revision}` | Both exact path selectors and `manufacturing.plan.read`. | `200` returns the same saved definition without a fresh Article lookup. `404` in authorized scope means no authored definition at that pin. |
| `POST /v1/manufacturing/requirements:preview` | JSON `sku`, `revision`, `pieces` and `manufacturing.plan.read`. Demand is a decimal digit string from `"1"` to `"1000"`, without padding. | `200` echoes the demand; tree and aggregated leaf quantities are decimal digit strings. Material rows carry `unit: "EA"`. |

Omitted or `null` component `revision` in an authoring request means a leaf.
Keep explicit `null` in saved components and preview leaves; the preview leaf
has empty `children`. A non-null component revision pins an existing recipe in
the same scope. Never drop an unknown pin to turn it into a leaf or substitute a
latest revision. The saved definition's key is the scope plus SKU and revision;
the Article UUIDs identify source Articles, not BOM revisions. The preview
returns SKUs and revision pins and does not provide Article IDs.

For demand `"3"`, Kit/A expands two Tray/A per kit and four clips per tray:
the tree shows `"6"` trays and the materials show `"24"` clips. Kit/B directly
uses four clips per kit and shows `"12"`. Keep Kit/A's exact readback after
creating B; authoring appends definitions. The same key yields `409`, including
on a duplicate create. After an uncertain response (including a create `503`),
read the exact pin in the same scope and compare the saved definition. If the
read cannot confirm the intended definition, keep the write outcome unconfirmed.

Unknown Articles or pins and invalid structures (including duplicate direct
SKUs or a repeated SKU along a path) are authoring errors. A preview for an
unknown revision returns `404`; the owner test also shows `422` for `"1.5"`
demand, a status absent from the pinned preview OpenAPI. Preserve failures and
unavailable evidence as such. Do not coerce decimals, numeric strings in
authoring, or numeric JSON in preview; do not turn an error into a zero or an
empty successful materials result. Gross requirements describe planned demand.
Availability, netting, reservation, run release, measured completion, stock
posting and Sales pricing require separate owner evidence.

## Evidence boundary

The test-only Rust codec preserves the fixture's JSON values, including omitted
versus explicit null authoring pins and required nullable readback fields. It
rejects fabricated stock evidence in this exact fixture shape. Python validates
the same exchanges against the SHA-256-verified OpenAPI and referenced Article
schema and checks exact selectors, Article identities and quantity bounds. A
syntactically valid unknown pin stays verbatim for the owner to resolve.

Run from the SDK root with the pinned Rust toolchain, the Python contract
requirements installed, and a local Backend Git repository containing the
exact merge and contract blobs. The two commands make no live owner calls.

```sh
cargo test --locked -p erp4us-messaging --test manufacturing_bom_revision
python -B tests/contracts/test_manufacturing_bom_revision.py --owner-root /path/to/public/backend -v
```

The [green Backend Compose job](https://github.com/erp4us-org/erp4us/actions/runs/48025301029/job/147338796797)
ran the owner test on `c5dd04e0527781febb5fa175ecaa7e0771dc9110`, whose Git tree
equals the pinned merge. It exercised authoring without a Manufacturing seed
in a second company, scope and grant denials, invalid references, cycles,
concurrent duplicates, retained revisions and unchanged NovaMotion behavior.
