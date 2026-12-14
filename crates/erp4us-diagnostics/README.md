# Diagnostics HTTP client

The client supports the three read operations implemented at
[Backend #611's merge][owner]. Enable `hyper-transport` on an exact SDK Cargo
Git `rev` and commit the consumer's matching `Cargo.lock`. The wire versions
below are the versions of the pinned owner OpenAPI documents. The routes do
not send or negotiate an HTTP version header.

| SDK operation | Owner GET route | Required platform grant | Owner OpenAPI |
|---|---|---|---|
| `application_health` | `/v1/admin/application-health` | `platform.health.read` | [1.2.0][health] |
| `runtime` | `/v1/admin/runtime` | `platform.runtime.read` | [preview 0.1.0][preview] |
| `logs` | `/v1/admin/diagnostic-logs` | `platform.logs.read` | [preview 0.1.0][preview] |

Use the current operator's verified Authorization header with a `Client` on
an operator-configured `erp4us_owner_http` peer. This transport is for trusted
private plaintext hops, with one configured deadline per exchange. It sends
no tenant or organization selectors and does not forward arbitrary headers.
Diagnostics verifies the bearer and the route's exact platform grant on
every call, including pagination; a tenant grant or access to a different
Diagnostics route conveys no authority. The client stores neither bearers nor
observations. Its errors omit raw HTTP headers, bodies, destinations and
cursors. Keep bearer headers and cursor objects in the trusted service and
clear retained observations and cursors when the operator changes.

```rust,no_run
use erp4us_diagnostics::{Client, Error, HeaderValue, LogLimit, LogReport, Peer};

async fn inspect_logs(peer: &Peer, operator: &HeaderValue) -> Result<(), Error> {
    let client = Client::new(peer);
    if let LogReport::Available { page } = client.logs(operator, LogLimit::MAX, None).await? {
        // Use the typed records and gap_before. Keep the opaque cursors in memory.
        let _next = client.logs(operator, LogLimit::MAX, Some(&page.after_cursor)).await?;
    }
    Ok(())
}
```

- Every successful reply must be uncached JSON and at most 64 KiB. Diagnostics
  preview specifies this ceiling; the SDK also applies it defensively to
  application health. Application health preserves probe readiness separately
  from nullable fixed JetStream counters and Article Relay heartbeat age/state.
  Health's observation timestamp has no owner-defined expiry.
- Runtime only carries current service states for a complete fresh scan.
  Use `RuntimeReport::state_at` with the current Unix time in milliseconds
  whenever presenting retained data. It withholds expired service states even
  if they were fresh when read. Runtime preview covers one disposable Compose
  project and the three fixed services.
- Logs expose allowlisted service/severity/code tuples and observation times.
  Use `LogLimit` (1–100) and one owner-issued before or after cursor. A caught-up
  empty page is available; an unavailable source has no page. Preserve
  `gap_before`. On `CursorGone` (410), discard the old rows/cursor and explicitly
  restart without a cursor, indicating the gap. After denial or unavailability,
  do not keep displaying old observations as current. The client issues one
  request per call; callers decide when to refresh.

## Backend adoption handoff

The [standalone rehearsal][rehearsal] uses the exact Git SDK pin and the real
Diagnostics router from the merged owner. Its preview input is a synthetic
versioned artifact; the optional host collector and browser remain covered
separately by the [Platform #11 source rehearsal][platform-proof].

The existing Backend consumers at this baseline are the Workspace HTTP
reader and the Python source proofs. For a first Backend pin rehearsal, reuse
the fixture at the existing [NovaMotion Diagnostics verification][backend-proof]
call site: pass its bearer with no selectors, preserve its health/runtime
read and explicit log denial, and keep the independent raw HTTP assertions
for owner contract evidence. For an actual Rust operator consumer, use the
same reviewed SDK Git pin and lockfile, a trusted configured peer, and the
consumer's verified inbound bearer. No deployed Backend Rust caller has
adopted the crate. Roll back a downstream adoption by restoring the previous
consumer code and Cargo pin/lock together.

The fixed counters and heartbeat already served by application health do
not supply the broader NATS/JetStream evidence tracked in
[Backend #392](https://github.com/erp4us-org/erp4us/issues/392). Runtime preview
has no image/version inventory; log history is bounded polling. Lifecycle
controls are owned separately by [Backend #154](https://github.com/erp4us-org/erp4us/issues/154).

[owner]: https://github.com/erp4us-org/erp4us/commit/52ddcc108ca29ddd1142d1aa7464d870d36015e0
[health]: https://github.com/erp4us-org/erp4us/blob/52ddcc108ca29ddd1142d1aa7464d870d36015e0/contracts/openapi/diagnostics-v1.yaml
[preview]: https://github.com/erp4us-org/erp4us/blob/52ddcc108ca29ddd1142d1aa7464d870d36015e0/contracts/openapi/diagnostics-runtime-preview-v1.yaml
[backend-proof]: https://github.com/erp4us-org/erp4us/blob/52ddcc108ca29ddd1142d1aa7464d870d36015e0/tests/integration/novamotion_sales_admission.py#L669-L678
[rehearsal]: ../../tests/integration/diagnostics_client.py
[platform-proof]: https://github.com/erp4us-org/erp4us-platform/actions/runs/47418376464
