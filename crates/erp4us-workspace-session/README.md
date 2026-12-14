# erp4us-workspace-session

Reads the verified Workspace session from Master Data (`GET /v1/session`) for the current bearer:
the actor, its scoped grants with optional tenant/organization labels, and platform permissions.
The session is a point-in-time view; the owning service still checks authorization on every
operation.

```rust
use erp4us_workspace_session::{Client, Error, HeaderValue, Peer, VerifiedSession};

async fn current_session(master_data: &Peer, authorization: &HeaderValue) -> Result<VerifiedSession, Error> {
    Client::new(master_data).read(authorization).await
}
```

## Features

- `hyper-transport`: enables `Client`, `Error` and the `Peer`/`HeaderValue` re-exports. Without it
  only the response types are available.

## Behavior

- Accepts only `200` with `application/json`, `Cache-Control: no-store` and a body up to
  `MAX_RESPONSE_BYTES` (1 MiB). One total deadline, no redirects, retries or caching.
- `401` is `Unauthenticated`, `403` is `Forbidden`, owner `5xx` is `Unavailable`; connect failures
  and timeouts are `Transport`. Errors never contain credentials or response bodies.
- Labels are untrusted plain text: empty, over 120 characters, control or bidi-override characters
  are rejected. Use the grant's exact `scope` IDs for scoped calls, never the labels.
