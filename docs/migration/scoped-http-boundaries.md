# Scoped owner HTTP boundaries

The reference is [Backend #599 at `07e99fe3e85ebaf24c81ee58265b744976e9b30e`](https://github.com/erp4us-org/erp4us/commit/07e99fe3e85ebaf24c81ee58265b744976e9b30e).

| Backend site | Behavior at the reference |
| --- | --- |
| [Sales main](https://github.com/erp4us-org/erp4us/blob/07e99fe3e85ebaf24c81ee58265b744976e9b30e/services/sales/src/main.rs#L68-L75), [Manufacturing main](https://github.com/erp4us-org/erp4us/blob/07e99fe3e85ebaf24c81ee58265b744976e9b30e/services/manufacturing/src/main.rs#L223-L230), [Inventory query](https://github.com/erp4us-org/erp4us/blob/07e99fe3e85ebaf24c81ee58265b744976e9b30e/services/inventory/src/query.rs#L66-L77) | Scoped `Auth::authorize` denials map to empty `401` / `400` / `403` responses. Their response layers put `Cache-Control: no-store` on successes and errors and set `WWW-Authenticate: Bearer` on `401`. |
| [Procurement query](https://github.com/erp4us-org/erp4us/blob/07e99fe3e85ebaf24c81ee58265b744976e9b30e/services/procurement/src/query.rs#L102-L118) | Same denial mapping and header rules. Its authorization wrapper additionally rejects a nil tenant or organization after authorization; keep that check local. |
| [Documents](https://github.com/erp4us-org/erp4us/blob/07e99fe3e85ebaf24c81ee58265b744976e9b30e/services/documents/src/http.rs#L137-L173), [Master Data](https://github.com/erp4us-org/erp4us/blob/07e99fe3e85ebaf24c81ee58265b744976e9b30e/services/master-data/src/http.rs#L234-L267) | Both construct owner problem bodies and attach the challenge on the unauthenticated denial path. Master Data also installs the authorized scope into request extensions. Keep their response construction and middleware flow as-is. |
| [Diagnostics](https://github.com/erp4us-org/erp4us/blob/07e99fe3e85ebaf24c81ee58265b744976e9b30e/services/diagnostics/src/main.rs#L123-L141) | Platform permission path: it maps other denials to `403`. Keep its separate mapping. |

## Migrate the Sales main boundary

Pin the ten coupled SDK dependencies in the Backend workspace to one reviewed
full SDK Git SHA. Keep the independent S3 pin and the workspace's `nkeys`
patch. Enable `response-headers` alongside `hyper-transport` on Sales'
existing `erp4us-owner-http` dependency. The added feature only depends on
the already locked `http` crate; the two SDK crates remain independent.

Keep the existing Sales `scope` function and its operation-specific
permissions. Replace the denial match at its current call site:

```rust
auth.authorize(headers, permission)
    .map_err(Denial::scoped_http_status)
```

In the existing response layer, immediately after `next.run(request).await`,
replace the two header insertions with:

```rust
erp4us_owner_http::set_no_store_bearer_headers(&mut response);
response
```

This leaves route, layer and extractor ordering intact. `401` replaces any
prior challenge values with one `Bearer`; other statuses keep any existing
challenge. Every response gets exactly one `no-store` value in place of its
previous cache directives. The code leaves status, body and all other headers
alone. Keep validation, body limits and all owner response construction in
Sales. This recipe covers the main router; the separate dispatch router is
outside the rehearsal.

## Verify or roll back

With the pinned Rust toolchain, pass a local Backend Git repository containing
the exact reference above and the full pushed candidate SDK SHA:

```sh
export CARGO_TARGET_DIR="$TMPDIR/scoped-http-target"
python3 -B tests/integration/scoped_http_boundary.py /path/to/backend "$SDK_REVISION"
```

The [rehearsal](../../tests/integration/scoped_http_boundary.py) applies those
edits only in a temporary archive, verifies the original lock digest and
changes only the ten SDK source IDs and the `erp4us-owner-http` → `http` lock
edge. It verifies Sales' direct locked resolution and runs the existing
locked Sales test suite. For runtime parity, add `--live` on a disposable
Docker runner with the assigned `COMPOSE_PROJECT_NAME` set. That runs the
migrated Sales binary with the existing MongoDB replica-set fixture and freshly
generated synthetic identity data. It checks status, header cardinality and
body on an authorized read, malformed/duplicate and denied requests, an
owner validation error and a missing record. Compose volumes are removed on exit.

An adoption revert restores the Sales source and feature list, all coupled
SDK pins and `Cargo.lock` together. There is no stored-data or wire-contract
migration.
