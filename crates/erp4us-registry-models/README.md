# Registry workspace model status

This crate reads [`getWorkspaceModelStatus`][openapi] (`GET /v1/admin/workspace-models`)
for an authorized Rust operator client. Registry owns the `workspace-models-v1`
OpenAPI (`1.0.0`); this binding was checked against Backend #556 at
`1bbfa3b51f650940fdb31ddf307943171c64f6a9`. The crate has no runtime dependency on
the Registry implementation. Without `hyper-transport`, only the read DTOs are
available.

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
   and business grants do not imply this permission. Registry checks every
   read; the two scope headers are selectors, never authorization.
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
   together, or remove the opt-in read path.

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

The mock `connection-test` operation is unsupported: it requires an empty POST,
and shared `Peer` POSTs require a JSON body. `connection_test_available` is
readback only. Configuration, changing caps and ledger provisioning are
operator-managed outside this client; see the [owner runbook][runbook].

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
```

The verifier checks the SHA-256 of the OpenAPI Git blob and validates the same
synthetic status fixtures used in Rust. This owner evidence pin is independent
of the consumer's SDK Git pin. The SDK loopback test does not run a provider or
verify installed OIDC or ingress.

[openapi]: https://github.com/erp4us-org/erp4us/blob/1bbfa3b51f650940fdb31ddf307943171c64f6a9/contracts/openapi/registry-workspace-models-v1.yaml
[runbook]: https://github.com/erp4us-org/erp4us/blob/1bbfa3b51f650940fdb31ddf307943171c64f6a9/docs/development/workspace-intent-pilot.md#operator-model-status-and-connection-test
[owner-tests]: https://github.com/erp4us-org/erp4us/actions/runs/49022398057/job/150786906609
