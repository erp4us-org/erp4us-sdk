# Verified Workspace session (Master Data HTTP v1)

`Client::read` calls [`GET /v1/session`][contract] for the current bearer.
Master Data verifies it and returns the operator-bound actor, scoped grants
and optional platform permissions. The request has no tenant or organization
selectors, query, or body. This introduces no identity policy or change to
`erp4us-identity::Principal`.

Enable the `hyper-transport` feature on an exact SDK Git revision and keep the
consumer lockfile. Construct `Peer` from a trusted Master Data address and
Host authority on a private boundary that permits plaintext HTTP. The peer
applies one total deadline, sends no redirects or retries, and does not cache.
The client accepts only `200` with `application/json`, `Cache-Control:
no-store`, and a JSON body up to 1 MiB. `Unauthenticated` (`401`) means the
credential was missing or invalid at the owner; `Forbidden` (`403`) means
the owner did not grant the session. Owner `5xx` responses are `Unavailable`;
connect/exchange failures and timeouts are `Transport` errors. Errors never
include credentials, response bodies, or labels.

```rust
use erp4us_workspace_session::{Client, Error, HeaderValue, Peer, VerifiedSession};

async fn current_session(
    master_data: &Peer,
    authorization: &HeaderValue,
) -> Result<VerifiedSession, Error> {
    Client::new(master_data).read(authorization).await
}
```

Use the current caller's Authorization header each time. Replace previous
session state when switching credentials, and clear it on sign-out or a
failed read. The account name and each grant's tenant and organization labels
are optional plain text; render them as such. Read labels from the grant
whose `scope` has the exact pair of UUIDs. Use those IDs for scoped calls and
leave authorization to the owner of the operation. Unnamed v1 responses
decode with `None` for each omitted label and an empty platform permission
list when omitted. Grant order, repeated grants, and permission strings pass
through unchanged. The client does not infer a label from an ID or token.

## Compatibility evidence

The existing locked Git consumer rehearsal
(`tests/integration/async_owner_reads.py`) runs the real-socket session suite
with the exact SDK revision. It covers the wire request, account switching,
legacy payloads, denial and outage, metadata, byte limits and deadline.

For the focused live check, build both binaries on Linux with the locked
toolchain and use the assigned disposable Docker project. `OWNER_CHECKOUT`
must be a clean checkout of [Backend #584][owner]; the harness verifies that
revision and its lockfile digest. It loads the owner's signed synthetic
reader identities and compares named and unnamed responses for the six
NovaMotion companies through the same SDK client. It also checks account
changes, exact scope pairs (including a reused organization UUID in a
different tenant), ignored token claims, and wrong and unbound credentials.

```sh
export CARGO_TARGET_DIR="$TMPDIR/sdk-target"
cargo build --locked -p erp4us-workspace-session --features hyper-transport --example verified_session
CARGO_TARGET_DIR="$TMPDIR/owner-target" \
  cargo build --manifest-path "$OWNER_CHECKOUT/Cargo.toml" --locked -p master-data
python3 -B tests/integration/workspace_session.py "$OWNER_CHECKOUT" \
  --master-data "$TMPDIR/owner-target/debug/master-data" \
  --example "$CARGO_TARGET_DIR/debug/examples/verified_session"
```

The fixture runs the two Linux binaries inside the existing MongoDB test
container (Ubuntu 24.04 runtime) and tears the project down with volumes.
It covers the owner HTTP path with synthetic identities, without a browser
or an external identity provider.

[contract]: https://github.com/erp4us-org/erp4us/blob/ef5ea2acb43925ca3f4ca595749cb5cd1b4c6aa5/contracts/openapi/master-data-v1.yaml#L727
[owner]: https://github.com/erp4us-org/erp4us/commit/ef5ea2acb43925ca3f4ca595749cb5cd1b4c6aa5
