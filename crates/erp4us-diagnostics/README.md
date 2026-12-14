# Diagnostics HTTP client

The client supports the four read operations implemented at
[Backend #612's merge][owner]. Enable `hyper-transport` on an exact SDK Cargo
Git `rev` and commit the consumer's matching `Cargo.lock`. The wire versions
below are the versions of the pinned owner OpenAPI documents. The routes do
not send or negotiate an HTTP version header.

| SDK operation | Owner GET route | Required platform grant | Owner OpenAPI |
|---|---|---|---|
| `application_health` | `/v1/admin/application-health` | `platform.health.read` | [1.2.0][health] and [1.3.0][nats] |
| `nats` | `/v1/admin/nats` | `platform.nats.read` | [1.3.0][nats] |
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
  application health and NATS. Application health preserves probe readiness separately
  from nullable fixed JetStream counters and Article Relay heartbeat age/state.
  Health's observation timestamp has no owner-defined expiry.
- Runtime only carries current service states for a complete fresh scan.
  Use `RuntimeReport::state_at` with the current Unix time in milliseconds
  whenever presenting retained data. It withholds service states before the
  observation time and at or after expiry, even if they were fresh when read.
  Runtime preview covers one disposable Compose
  project and the three fixed services.
- Logs expose allowlisted service/severity/code tuples and observation times.
  Use `LogLimit` (1–100) and one owner-issued before or after cursor. A caught-up
  empty page is available; an unavailable source has no page. Preserve
  `gap_before`. On `CursorGone` (410), discard the old rows/cursor and explicitly
  restart without a cursor, indicating the gap. After denial or unavailability,
  do not keep displaying old observations as current. The client issues one
  request per call; callers decide when to refresh.

## NATS and JetStream

Configure a `Peer` whose private socket address and HTTP host identify
Diagnostics (for example `diagnostics:8091` in the operator's internal network)
and supply a bounded request timeout. Use the current operator's verified
bearer; grant `platform.nats.read` through the identity policy. The client
issues a single GET without a query string or scope headers. `Unauthenticated`
and `Forbidden` distinguish HTTP 401 and 403; HTTP 503 is `Unavailable`, and
an oversized success is `ResponseTooLarge`. A broker outage can still return a
valid observation with an unavailable server and null measurements.

```rust,no_run
use erp4us_diagnostics::{Client, Error, HeaderValue, Peer};
use std::time::Instant;

async fn inspect_nats(peer: &Peer, operator: &HeaderValue) -> Result<(), Error> {
    let started = Instant::now();
    let report = Client::new(peer).nats(operator).await?;
    if let Some(snapshot) = report.snapshot_after(started.elapsed()) {
        for consumer in &snapshot.jetstream.consumers {
            // Some(0) is measured zero; None means the probe supplied no measurement.
            let _backlog = consumer.metrics.as_ref().map(|metrics| metrics.pending);
        }
    } // Otherwise the report is stale. Render no current counters.
    Ok(())
}
```

Keep the same monotonic start time with a retained report and recheck when
displaying it. Use `snapshot_at` only with a clock synchronized with the
Diagnostics owner. Both helpers withhold current data at expiry. Replace
observations on every successful refresh, including outage reports; clear them
on denial or sign-out. `ObservationWindow` and `ResourceObservation` represent
the verified time window and nullable named measurements in this contract.
The [owner guide][nats-guide] explains the allowlisted stream/consumers,
account-scoped storage and distinctions between backlog, ACK pending and
redelivery. `unobserved` reports broker-wide connections, traffic rates,
quarantine and correlation history explicitly as unavailable.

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
consumer's verified inbound bearer. Add `Client::nats` only at call sites
that need this view and have the explicit grant; keep the Workspace health
reader on `application_health` for its readiness and Article Relay heartbeat.
The [Backend NATS source proof][nats-proof] is a concrete candidate for a
downstream typed comparison while keeping its independent wire and broker
assertions. No deployed Backend Rust caller has adopted the crate. Roll back
a downstream adoption by restoring the previous consumer code and Cargo
pin/lock together.

Generic service health and MongoDB remain owned by
[Backend #122](https://github.com/erp4us-org/erp4us/issues/122) and
[#391](https://github.com/erp4us-org/erp4us/issues/391); this client adds no
wire types or routes for those workstreams.

[owner]: https://github.com/erp4us-org/erp4us/commit/2fd94cc63a52a4025e5b1bf32b74aa9a711592d0
[nats]: https://github.com/erp4us-org/erp4us/blob/2fd94cc63a52a4025e5b1bf32b74aa9a711592d0/contracts/openapi/diagnostics-v1.yaml
[nats-guide]: https://github.com/erp4us-org/erp4us/blob/2fd94cc63a52a4025e5b1bf32b74aa9a711592d0/docs/development/diagnostics-nats.md
[nats-proof]: https://github.com/erp4us-org/erp4us/blob/2fd94cc63a52a4025e5b1bf32b74aa9a711592d0/tests/integration/diagnostics.py
[health]: https://github.com/erp4us-org/erp4us/blob/52ddcc108ca29ddd1142d1aa7464d870d36015e0/contracts/openapi/diagnostics-v1.yaml
[preview]: https://github.com/erp4us-org/erp4us/blob/52ddcc108ca29ddd1142d1aa7464d870d36015e0/contracts/openapi/diagnostics-runtime-preview-v1.yaml
[backend-proof]: https://github.com/erp4us-org/erp4us/blob/52ddcc108ca29ddd1142d1aa7464d870d36015e0/tests/integration/novamotion_sales_admission.py#L669-L678
[rehearsal]: ../../tests/integration/diagnostics_client.py
[platform-proof]: https://github.com/erp4us-org/erp4us-platform/actions/runs/47418376464
