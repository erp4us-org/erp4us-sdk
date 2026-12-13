# Registry Workspace model status and policy

This crate reads [`getWorkspaceModelStatus`][openapi] (`GET /v1/admin/workspace-models`)
and reads or conditionally replaces the [assistant routing policy][policy]
for an authorized Rust operator client. Registry owns `workspace-models-v1`.
Status supports the original `1.0.0` contract (Backend #556); policy requires
`1.1.0` (Backend #586) and host opt-in. The crate has no runtime dependency on
the Registry implementation. Without `hyper-transport`, the DTOs and request
construction are available without the HTTP client.

## Adopt in an operator client

1. Select the Registry peer from trusted operator configuration. The optional
   `Peer` adapter uses private HTTP/1 with a bounded deadline and no redirects,
   cache or retries. Use it only where plaintext transport is appropriate.
   Never source the address or Host header from a request, model metadata or
   status response.
2. Obtain the caller's verified Authorization header and selected tenant and
   organization from the existing operator session. Provision the explicit
   `registry.workspace-model.admin` grant for that scope in Registry's verified
   identity policy. The loaded model scope must match. Health, observer admin
   and business grants do not imply this permission. A replacement additionally
   requires `registry.workspace-model.policy.write` in the same scope. Registry
   checks each request; the two scope headers are selectors, never authorization.
3. Use a reviewed, full SDK Git commit SHA containing the crate and commit the
   consuming workspace's `Cargo.lock`.

   ```toml
   [dependencies]
   erp4us-registry-models = { git = "https://github.com/erp4us-org/erp4us-sdk.git", rev = "<full-reviewed-sdk-commit>", features = ["hyper-transport"] }
   ```

   Resolve the addition in the consuming workspace, review the lock diff, then
   run `cargo metadata --locked --format-version 1` and `cargo test --locked`.
   Check that the selected package's `source` in metadata and `Cargo.lock`
   contains the declared revision and resolves to that exact full commit.
   Align existing SDK Git pins to the same reviewed revision if the workspace
   shares SDK types across crates. Roll back by reverting the manifest and lock
   together, or remove the opt-in client path.

## Status and budget

The client uses a fixed bodyless GET path, sends both scope headers exactly
once and accepts only `200` with single literal `Content-Type: application/json`
and `Cache-Control: no-store` values. It reads at most 128 KiB, allowing for
strings repeated across profiles from Registry's 16 KiB workspace file.
Distinguish invalid scope (`400`), missing or invalid authentication (`401`), denied grant or model
scope (`403`), and owner unavailability (`503`). Other statuses, transport
failures, malformed payloads and size failures are explicit errors. Error
messages omit headers, bearer, peer and response bodies.

```rust
use erp4us_registry_models::{BudgetState, Client, Error, HeaderValue, Peer, Scope};

async fn budget_summary(
    registry: &Peer,
    verified_authorization: &HeaderValue,
    selected_scope: Scope,
) -> Result<String, Error> {
    let status = Client::new(registry, verified_authorization, selected_scope)
        .status()
        .await?;
    let Some(effective) = status.effective else {
        return Ok("No effective model configuration".into());
    };
    Ok(match effective.budget.state {
        BudgetState::Known { month, spent, reserved, available, warning } => {
            format!("{month}: EUR {spent} spent, {reserved} reserved, {available} available; warning={warning}")
        }
        BudgetState::Unknown { reason } => format!("Budget unknown ({reason:?})"),
        BudgetState::NotConfigured => "Budget not configured".into(),
    })
}
```

Display EUR amounts directly from their six-decimal text. The known snapshot is
for Registry admission; it is not a provider invoice. Unknown and not-configured
states carry no balances, even when Registry reports an applicable cap. Keep
the four profiles in fast, assistant, reasoning, embedding order. `configured`
can be true while `usable` is false; usability is a startup fact, not a live
health check. `restart_required` reports changed bytes, not validated or active
settings. Required nullable fields must be present on the wire, and budget
fields that do not apply to a state must be absent. Unknown optional members
are ignored; an unknown value in a defined enum is rejected.

The owner `connection-test` remains an empty POST; this SDK still exposes its
availability through status only. Host configuration, caps and ledger
provisioning remain operator-managed; see the [owner runbook][runbook].

## Read, edit and refresh the policy

Use the [verified Workspace session](../erp4us-workspace-session/README.md)
from Master Data with the same bearer as the Registry call. For UI affordances,
match both UUIDs before considering a grant. For example:

```rust
use erp4us_registry_models::{MODEL_ADMIN_PERMISSION, POLICY_WRITE_PERMISSION, Scope};
use erp4us_workspace_session::VerifiedSession;

fn policy_actions(session: &VerifiedSession, scope: Scope) -> (bool, bool) {
    let has = |permission: &str| {
        session.grants.iter().filter(|grant| grant.scope == scope).any(|grant| {
            grant.permissions.iter().any(|value| value == permission)
        })
    };
    let read = has(MODEL_ADMIN_PERMISSION);
    (read, read && has(POLICY_WRITE_PERMISSION))
}
```

Clear policy and session context on account or scope changes. Cached grants and
profile eligibility are presentation hints; Registry authorizes and validates
each operation independently.

1. Call `client.policy().await` for the latest saved selection, active routes,
   state and available profiles. Only offer a profile for roles in its
   `eligible_roles`. An empty list means no editable role can use it. A missing
   reasoning route stays unrouted; deep requests do not fall back to assistant.
2. Before asking the operator to confirm, build `PolicySelection::new(enabled,
   routes)` with both role selections as desired. An enabled policy requires
   an assistant route. A disabled policy may retain compatible choices.
   Build `ReplacePolicy::new(snapshot.revision, selection)` using the exact
   opaque revision the operator reviewed from this Registry peer and scope.
3. Submit the confirmed replacement once with `client.replace_policy(&command)
   .await`. This is a whole-policy PUT with `expected_revision` in the JSON
   body. On `PolicyConflict` (`409`), refresh and review; the host may also have
   disabled editable policy. A GET distinguishes `PolicyNotEnabled` (`409`)
   from a `Policy` whose state is `Disabled`. A legacy owner without the policy
   route still supports status.
4. On `WriteUnconfirmed` (including `503`, an interrupted exchange, a deadline,
   or unusable success response), or if a pending write was cancelled, read
   `client.policy().await` to see the current state before deciding what to do.
   The client never replays the write, follows redirects, or resubmits using a
   fresh revision. To roll back, review the desired previous selection and
   explicitly replace using the latest revision.

`ReviewRequired` retains the saved selection for review and leaves routing
off. `Active` reports effective routing, without promising provider health,
per-call permission or budget admission. Policy payloads contain profile IDs
and role selections only; the SDK accepts no endpoints, credential references,
budgets or ledger controls in a replacement. Owner denials, invalid selections
and unavailable reads are typed; error text omits bearer and response data.

## Verify

From the SDK root, use the pinned toolchain and a disposable build cache.
The loopback suite makes real HTTP requests to a synthetic responder on an
ephemeral local port. It verifies wire forwarding and maps owner outcomes;
Registry's [pinned owner suite][owner-tests] separately exercises live grants
and ledger behavior.

```sh
export CARGO_TARGET_DIR="$TMPDIR/sdk-target"
cargo test --locked -p erp4us-registry-models --features hyper-transport

# Install tests/contracts/requirements.txt in a disposable Python environment.
# Supply a Git object database containing the exact owner commit (no fetch by the verifier).
python -B tests/contracts/registry_model_status.py --owner-root "$OWNER_GIT"
python -B tests/contracts/registry_model_policy.py --owner-root "$OWNER_GIT"
```

The verifiers check SHA-256-verified OpenAPI Git blobs and the Rust fixtures.
The v1.1 verifier checks the exact owner policy example and legacy status
fixtures. Supply the original status pin for the first command and the #586
merge for the second.

The existing SDK CI also uses the exact candidate SDK Git SHA and the #586
owner lock to resolve a disposable consumer, checks the Git package sources
in locked metadata, runs the fixture/loopback tests and verifies the reconciled
lock is unchanged. For the live variant, use a clean checkout of [Backend #586][owner]
and the assigned disposable Docker project:

```sh
CARGO_TARGET_DIR="$TMPDIR/registry-owner-target" \
  cargo build --manifest-path "$OWNER_CHECKOUT/Cargo.toml" --locked -p registry
python3 -B tests/integration/registry_model_policy.py "$OWNER_CHECKOUT" "$SDK_REVISION" \
  --registry "$TMPDIR/registry-owner-target/debug/registry"
```

The live variant drives that Git consumer through real Registry routes and
MongoDB with signed synthetic identities. It checks status, host opt-in,
write grants and both scope selectors, stale revision, durable-write rejection
and readback. It does not invoke a model or qualify deployed ingress/OIDC.

[openapi]: https://github.com/erp4us-org/erp4us/blob/1bbfa3b51f650940fdb31ddf307943171c64f6a9/contracts/openapi/registry-workspace-models-v1.yaml
[runbook]: https://github.com/erp4us-org/erp4us/blob/1bbfa3b51f650940fdb31ddf307943171c64f6a9/docs/development/workspace-intent-pilot.md#operator-model-status-and-connection-test
[owner-tests]: https://github.com/erp4us-org/erp4us/actions/runs/49022398057/job/150786906609
[policy]: https://github.com/erp4us-org/erp4us/blob/2f374404ce21b405cd0099e9145c2f76b3d0694e/contracts/openapi/registry-workspace-models-v1.yaml
[owner]: https://github.com/erp4us-org/erp4us/commit/2f374404ce21b405cd0099e9145c2f76b3d0694e
