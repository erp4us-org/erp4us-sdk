# Master Data partner catalog for Rust

Opt into `erp4us-partner-catalog` as a Cargo Git dependency at a reviewed
immutable SDK revision. It uses the workspace Serde, JSON and UUID types.
The [owner guide] and [OpenAPI] are pinned to Master Data #525. Use a
deployment with those operations; this crate does not negotiate capabilities
with older owners. Existing SDK crates and owner v1 request forms are unchanged.

| Client operation | Owner HTTP v1 | Required grant | Success |
|---|---|---|---|
| `browse` | `GET /v1/partners` | `master-data.partner.read` | 200, ordered page and optional next request |
| `detail` | `GET /v1/partners/{id}` | `master-data.partner.read` | 200, full partner |
| `register` | `POST /v1/partners:register` | `master-data.partner.register` | 201, partner and `Location` |
| `edit` / `Edit::Details` | `POST /v1/partners/{id}/update-details` | `master-data.partner.details.write` | 204 |
| `edit` / `Edit::Addresses` | `POST /v1/partners/{id}/set-addresses` | `master-data.partner.addresses.write` | 204 |
| `edit` / `Edit::AssignRole` | `POST /v1/partners/{id}/assign-role` | `master-data.partner.roles.assign` | 204 |

`Client::new` takes a `Scope` and a blocking exchange function. Use
`Scope::headers()` as the two scope selectors, supply the caller's authorized
bearer identity, encode `Request::query` as URL parameters and send
`Request::body` as JSON with `Content-Type: application/json`. Use a trusted
owner base URL, bound the transport's deadline and response size, and avoid
redirects and automatic retries of writes. Return the response status, raw
body and `Location` to the client. The crate does not require an HTTP runtime.
The wire types can also be used directly with an asynchronous adapter.

Start with `Browse::new(BrowseOptions { .. })`. Omit `query` to browse and
omit `role` for both roles. A dual-role record has the same ID in either
view. Text is matched at the owner using code or normalized name; the
client forwards it unchanged. The separate ranked suggestions endpoint has
no cursor and is outside this workflow. Display items in server order:
`Sort::Code` is the default, `Sort::Name` uses the saved binary name then
code. Continue with `page.next`, keeping the same scope and filters; restart
when those change. Name continuation uses the last row's exact name alongside
the owner's code. Pages are live reads: concurrent edits can move records
across the position.

Open a selected row by ID. Save its revision as part of the edit intent;
build `EditPartner::new` from that record when the user confirms. An address
edit replaces both addresses together. A details edit changes the name and,
optionally, all four non-address fields of an existing profile. The owner
decides uniqueness, role conflicts, profile presence and authority. Code
changes, profile creation/removal on existing records, role removal and
deletion are outside this owner interface.

Check `ClientError::Owner` for distinct permission, missing resource,
conflict, invalid request and unavailable results. A successful empty page
is not an outage. A 409 has no stable machine-readable subcode; read back to
resolve stale revisions and other conflicts. Read current detail after a 204
or an uncertain edit; use scoped code search to reconcile an uncertain
registration. Never attach a newer revision to the same intent and silently
retry. A write permission does not imply the separate permission to read back.

## Run the workflow against a local owner

The [example](examples/partner_workflow.rs) accepts one operation as JSON,
such as the following browse:

```json
{
  "scope": {
    "tenant_id": "ddcae139-c1e8-47d2-8b48-349cb6f30ce5",
    "organization_id": "3e793fb5-75a7-45f6-8f66-45a58fcec674"
  },
  "action": "browse",
  "options": { "role": "supplier", "query": "große werk", "sort": "name", "limit": 2 }
}
```

`detail` takes `id`; `register` takes `code`, `name`, `roles` and optional
`profile`; `edit` takes `id` and `changes` (name with optional
`profile_details`, both `addresses`, or a `role` to add). The example reads
detail before its explicit edit and reads back after success. It emits
`{"headers":[["X-Erp4us-Tenant","…"],…],"request":{…}}` to stdout and
accepts `{"status":200,"body":{…}}` on stdin (include `location` for 201 and
use `body: null` for 204). Display output goes to stderr.

Build the SDK example and the exact owner with locked dependencies. Start
Master Data as described in the [owner run guide] on loopback with an empty,
disposable MongoDB replica set and the pinned owner's synthetic issuer
(`tests/integration/identity_fixture.py` run without arguments).
From the SDK root, install `tests/contracts/requirements.txt` in a temporary
Python environment, then run:

```sh
export CARGO_TARGET_DIR="$TMPDIR/sdk-target"
cargo build --locked -p erp4us-partner-catalog --example partner_workflow
python3 -B tests/integration/partner_catalog_workflow.py "$OWNER_CHECKOUT" \
  --port "$OWNER_PORT" --fixture-identity-dir "$SYNTHETIC_IDENTITY_DIR" \
  --example "$CARGO_TARGET_DIR/debug/examples/partner_workflow"
```

The driver implements the loopback transport and validates genuine exchanges
against the Git-pinned OpenAPI and referenced schemas. It checks ordered
multi-page search with duplicate names, both roles, scoped detail,
registration, each edit and readback, stale revision, duplicate code,
missing grants and foreign-scope outcomes. After stopping only the disposable
database, run the same command with `--expect-unavailable` to verify the real
503. The test creates synthetic records; start with an empty database.

[owner guide]: https://github.com/erp4us-org/erp4us/blob/8b5351a7900d542a41fc4c6503615ba8a8aa1f6e/services/master-data/partner-catalog.md
[OpenAPI]: https://github.com/erp4us-org/erp4us/blob/8b5351a7900d542a41fc4c6503615ba8a8aa1f6e/contracts/openapi/master-data-v1.yaml
[owner run guide]: https://github.com/erp4us-org/erp4us/blob/8b5351a7900d542a41fc4c6503615ba8a8aa1f6e/README.md#run-the-first-slice
