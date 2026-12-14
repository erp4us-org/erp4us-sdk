# erp4us-diagnostics

Client for the Diagnostics service's operator reads (application health, NATS, service catalog,
MongoDB metadata, runtime and diagnostic logs) and, behind a separate feature, the restricted
Manufacturing restart (preview, then confirm). Every route requires a platform grant that
Diagnostics checks on each call, e.g. `platform.health.read`, `platform.logs.read`,
`platform.service.restart`. Business client; planned to move to the Diagnostics service.

```rust
use erp4us_diagnostics::{Client, Error, HeaderValue, LogLimit, LogReport, Peer};

async fn inspect_logs(peer: &Peer, operator: &HeaderValue) -> Result<(), Error> {
    let client = Client::new(peer);
    if let LogReport::Available { page } = client.logs(operator, LogLimit::MAX, None).await? {
        let _next = client.logs(operator, LogLimit::MAX, Some(&page.after_cursor)).await?;
    }
    Ok(())
}
```

## Features

- `hyper-transport`: enables `Client`, `Error`, `MAX_RESPONSE_BYTES` and the `Peer`/`HeaderValue`
  re-exports. Without it only the report types are available.
- `restart`: adds `restart::RestartClient` (implies `hyper-transport`).

## Behavior

- Replies must be uncached JSON, at most 64 KiB (256 KiB for MongoDB metadata and v2 runtime). No
  tenant/organization headers are sent. Errors omit headers, bodies, destinations and cursors.
- Use `RuntimeReport::state_at(now_ms)` when showing retained data; it withholds expired states.
- Logs: `LogLimit` is 1-100; keep `gap_before`. `CursorGone` (410) means restart without a cursor.
- Restart: `RestartClient::new(peer, bearer).preview(deployment)` returns a `RestartPreview`; call
  `preview.confirm().execute()` only after a distinct operator confirmation. Expired previews are
  refused locally. `RecoveryRequired` and `Uncertain` (including lost replies) must be reconciled
  with the owner; the SDK never retries or creates a replacement preview.
