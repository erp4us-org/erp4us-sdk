# erp4us-registry-models

Operator client for Registry's `workspace-models-v1` contract: read model status and budget
(`GET /v1/admin/workspace-models`), and read or conditionally replace the assistant routing policy.
Requires `registry.workspace-model.admin` in the selected scope; replacing the policy also needs
`registry.workspace-model.policy.write` (`MODEL_ADMIN_PERMISSION`, `POLICY_WRITE_PERMISSION`).

```rust
use erp4us_registry_models::{Client, HeaderValue, Peer, PolicyRoutes, PolicySelection, ReplacePolicy, Scope};

async fn update(registry: &Peer, bearer: &HeaderValue, scope: Scope, routes: PolicyRoutes)
    -> Result<(), Box<dyn std::error::Error>> {
    let client = Client::new(registry, bearer, scope);
    let current = client.policy().await?;
    let selection = PolicySelection::new(true, routes)?; // enabled requires an assistant route
    client.replace_policy(&ReplacePolicy::new(current.revision, selection)).await?;
    Ok(())
}
```

## Features

- `hyper-transport`: enables `Client`, `Error` and the `Peer`/`HeaderValue` re-exports. Without
  it only the DTOs and request construction are available.

## Behavior

- Accepts only `200` with `application/json` and `Cache-Control: no-store`, at most 128 KiB.
  `400`, `401`, `403` and `503` map to distinct errors; error text omits headers, bearer and bodies.
- Scope headers are selectors only; Registry authorizes every request.
- `replace_policy` is a whole-policy PUT with the reviewed revision. `PolicyConflict` (409) means
  refresh and review. `WriteUnconfirmed` (503, interrupted exchange, deadline) means read the policy
  before deciding; the client never replays a write.
- Budget amounts are six-decimal EUR text; display them as is. `usable` is a startup fact, not a
  live health check.
