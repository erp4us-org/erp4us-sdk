# Diagnostics HTTP client

The client supports the Diagnostics read operations at Backend #619's merge.
Enable `hyper-transport` on an exact SDK Cargo Git `rev` with
[component version `0.3.0`](../../docs/component-versions.md)
and commit the consumer's matching `Cargo.lock`. The wire versions
below are the versions of the pinned owner OpenAPI documents. The routes do
not send or negotiate an HTTP version header.

| SDK operation | Owner GET route | Required platform grant | Owner OpenAPI |
|---|---|---|---|
| `application_health` | `/v1/admin/application-health` | `platform.health.read` | [1.2.0][health] and [1.3.0][nats] |
| `nats` | `/v1/admin/nats` | `platform.nats.read` | [1.3.0][nats] |
| `services` | `/v1/admin/services` | `platform.services.read` | [1.4.0][catalog-spec] |
| `databases` | `/v1/admin/databases` | `platform.database.read` | [1.4.0][catalog-spec] |
| `runtime` | `/v1/admin/runtime` | `platform.runtime.read` | [preview 0.1.0][preview] |
| `logs` | `/v1/admin/diagnostic-logs` | `platform.logs.read` | [preview 0.1.0][preview] |
| `configured_runtime` | `/v2/admin/runtime` | `platform.runtime.read` and `platform.services.read` | [2.0.0][configured-spec] |
| `configured_logs` | `/v2/admin/diagnostic-logs` | `platform.logs.read` | [2.0.0][configured-spec] |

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

- Every successful reply must be uncached JSON. The bound is 64 KiB except
  for MongoDB metadata and configured v2 runtime, which permit up to 256 KiB. Diagnostics
  preview specifies this ceiling; the SDK also applies it defensively to
  application health and NATS. Application health preserves probe readiness separately
  from nullable fixed JetStream counters and Article Relay heartbeat age/state.
  Health's observation timestamp has no owner-defined expiry.
- Runtime only carries current service states for a complete fresh scan.
  Use `RuntimeReport::state_at` with the current Unix time in milliseconds
  whenever presenting retained data. It withholds service states before the
  observation time and at or after expiry, even if they were fresh when read.
  `RuntimeReport::window` and `NatsReport::window` share `ObservationWindow`
  for showing sample time and expiry. Runtime scans can predate the HTTP
  request, so use synchronized Unix time for them. Runtime preview covers
  one disposable Compose project and the three fixed services.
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

## Service catalog and MongoDB metadata

Use the [Backend #614 owner guide][catalog-guide] to configure the catalog
and MongoDB allowlist. The two verified platform grants are independent. Both
reads send no selectors and preserve 401 (`Unauthenticated`), 403 (`Forbidden`)
and 503 (`Unavailable`). A successful sample can still report an individual
service or the MongoDB deployment unavailable.

`ServiceCatalog` shows configured membership, probe readiness and an optional
observed numeric release version. It supplies neither runtime discovery nor
image identity. `MongoDiagnostics` preserves the authenticated server ping
separately from collection availability, missing namespaces, unknown sizes and
counts, zero counts, and null names on redacted indexes. Database size sums
allocated storage over allowlisted collections, excluding indexes. Counts are
storage estimates; probes are independent. There is no document explorer in
this owner contract.

```rust,no_run
use erp4us_diagnostics::{Client, Error, HeaderValue, Peer};
use std::time::Instant;

async fn inspect_metadata(peer: &Peer, operator: &HeaderValue) -> Result<(), Error> {
    let started = Instant::now();
    let report = Client::new(peer).databases(operator).await?;
    if let Some(snapshot) = report.snapshot_after(started.elapsed()) {
        for database in &snapshot.databases {
            let _allowlisted_bytes = database.storage_bytes; // Preserve None.
        }
    } // Otherwise the report is stale. Render no current metrics.
    Ok(())
}
```

Both observations expire after ten seconds. Keep the monotonic request start
with a retained report and recheck on display, or use `snapshot_at` with a
clock synchronized to the owner. Replace an earlier success immediately when
a newer sample reports unavailability. Clear retained results on denial or
operator change.

## Configured runtime and structured events (v2)

Use the [merged owner guide][configured-guide] to opt in to the Platform
observation source. `configured_runtime` has no selectors. `configured_logs`
takes a checked `configured::CatalogId`, a `LogLimit` (1–100) and at most
one opaque v2 cursor. An ID outside the catalog yields `UnknownCatalogService`
(404); a catalog member without an approved feed can return `Unsupported`.
The original preview methods and grants remain available independently.

Join runtime `id.as_str()` to the v1 service `id` and the database
`owner_service`. Recheck each report's own freshness when using it. A fresh
runtime scan distinguishes present, absent, unavailable and unsupported
services. Available measurements can be zero; unavailable, unsupported and
exited measurements are distinct. CPU is percentage of one logical CPU;
memory is cgroup working set in bytes. Image configuration digests and tags are
separate fields and do not establish the running service's package version or
an OCI manifest digest. `versions_at` interprets the independently expiring
Platform release evidence; `Newer` does not certify upgrade compatibility.

The event window has a generation start, an exclusive watermark and an explicit
gap reason. `Pending` and available empty pages cannot prove the absence of an
event. `before_cursor` fetches an older page; `after_cursor` advances from the
last returned position. Check `gap_before` even on empty pages. The owner binds
cursors to actor, project, catalog ID and generation. On `CursorGone` (410),
discard the cursor and old rows, show a gap, and reload without a cursor.
After expiry, owner unavailability, denial or a principal change, discard old
current evidence. Use `state_at` on a synchronized Unix clock for both v2
reports.

The [standalone Git-pinned consumer][rehearsal] exercises both v2 calls
against the merged owner and a pinned Platform collector projection fixture.
See the [rehearsal commands](../../README.md#configured-diagnostics-git-consumer).

## Restricted Manufacturing restart

The `restart` feature is separate from `hyper-transport` alone. It adds
`restart::RestartClient`; existing reads still use `Client`. Pin the full
reviewed SDK Git revision and commit the resolved consumer lock:

```toml
[dependencies]
erp4us-diagnostics = { git = "https://github.com/erp4us-org/erp4us-sdk", rev = "<reviewed-full-sdk-sha>", version = "0.3.0", features = ["restart"] }
```

The [owner OpenAPI 0.1.0][restart-spec] defines POST
`/v1/admin/service-restarts:preview` and `/v1/admin/service-restarts:execute`
for `manufacturing` in one configured deployment (non-nil UUID). Use an
operator-configured private `Peer` and the current verified platform caller's
original bearer. Diagnostics checks `platform.service.restart` on both
requests. Read and tenant grants do not confer it. No tenant or organization
headers, query parameters, arbitrary service names or host commands are sent.
The [owner guide][restart-guide] describes opt-in adapter setup and recovery;
keep these routes off public ingress.

For a Rust operator gateway supporting [Backend #154][operator-ui], request a
preview on the first operator action and show the exact deployment, service,
snapshot state/revision and owner expiry. Keep that preview in the trusted
operator flow and consume it only after a distinct confirmation of that same
displayed plan. Clear it on sign-out, actor change or cancellation.

```rust,no_run
use erp4us_diagnostics::restart::{RestartClient, RestartError, RestartPreview};
use erp4us_diagnostics::{HeaderValue, Peer};
use uuid::Uuid;

async fn request_preview<'a>(
    peer: &'a Peer,
    operator: &'a HeaderValue,
    deployment: Uuid,
) -> Result<RestartPreview<'a>, RestartError> {
    RestartClient::new(peer, operator).preview(deployment).await
}

// Invoke only from the operator's separate confirmation handler.
async fn on_confirm(preview: RestartPreview<'_>) -> Result<(), RestartError> {
    // Keep preview.preview_id() with the private operation context for reconciliation.
    preview.confirm().execute().await
}
```

- A confirmation uses exactly the owner-issued preview ID and target. The SDK
  checks the owner's absolute expiry before sending; keep clocks synchronized.
  The owner enforces actor binding and expiry and rechecks the lifecycle
  snapshot under its lock. An observation or health report cannot create a
  restart preview.
- `Expired` is a local refusal with no execute request. `PreviewGone` (410)
  covers expiry or a preview no longer usable by this caller. `StateChanged`
  (409) means the reviewed snapshot changed. `Forbidden` and `TargetDenied`
  distinguish grant and target denials; `HostUnavailable` distinguishes an
  unoffered host action from `RecoveryRequired`.
- Successful execution means recovery was verified. For `RecoveryRequired`,
  `Uncertain` (including a lost or invalid execute reply), or cancellation
  after starting execution, preserve the original preview ID and reconcile
  the owner/Platform outcome. The SDK sends neither an automatic retry nor
  a replacement preview. This is a terminal-outcome API with no progress
  stream or SDK receipt lookup. The owner's identical-confirmation receipt
  window is process-local; a lost receipt does not establish rollback.
  Set the peer deadline with the owner's bounded adapter exchange in mind.

The [standalone rehearsal][rehearsal] now also drives the Git-pinned client
against the existing restart wire fixture over loopback. `--restart-wire-only`
checks exact forwarding, denial, staleness, expiry, recovery and no repeated
requests after dropped or malformed replies without Docker. The pinned owner
restart tests separately exercise signed HTTP and a synthetic Unix socket,
including one-use dispatch and receipt handling. The full Diagnostics
rehearsal checks signed principals against the real owner with its host
adapter disabled. No fixture performs an actual service restart.

```sh
# From the SDK checkout, with a clean public Backend checkout at the owner pin.
export CARGO_TARGET_DIR="$TMPDIR/diagnostics-target"
python3 -B tests/integration/diagnostics_client.py "$OWNER_CHECKOUT" \
  "$(git rev-parse HEAD)" --restart-wire-only
```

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

Reuse [service-runtime](../erp4us-service-runtime/README.md#first-backend-consumer-master-data-http)
for owner-side startup/shutdown, bounded readiness and JSON tracing. Neither a
successful local ping nor formatted JSON is a platform observation: keep the
service's readiness criteria and redacted event codes local.
The configured service catalog and MongoDB metadata are available in the
[merged Backend owner][catalog-guide], with opt-in configuration and scoped
grants. Read them through `Client::services` and `Client::databases` at the
existing private Diagnostics peer.
To roll back adoption, remove the restart handlers and restore the prior
SDK pin and lock together; the read-only paths can remain enabled.

[configured-spec]: https://github.com/erp4us-org/erp4us/blob/bd097bb415b6e44165221bdb46ba24018afc2d5d/contracts/openapi/diagnostics-runtime-v2.yaml
[configured-guide]: https://github.com/erp4us-org/erp4us/blob/bd097bb415b6e44165221bdb46ba24018afc2d5d/docs/development/diagnostics-runtime-v2.md
[catalog-spec]: https://github.com/erp4us-org/erp4us/blob/09284b41193b62644dc779cad5e708720a845708/contracts/openapi/diagnostics-v1.yaml
[catalog-guide]: https://github.com/erp4us-org/erp4us/blob/09284b41193b62644dc779cad5e708720a845708/docs/development/diagnostics-catalog.md
[nats]: https://github.com/erp4us-org/erp4us/blob/2fd94cc63a52a4025e5b1bf32b74aa9a711592d0/contracts/openapi/diagnostics-v1.yaml
[nats-guide]: https://github.com/erp4us-org/erp4us/blob/2fd94cc63a52a4025e5b1bf32b74aa9a711592d0/docs/development/diagnostics-nats.md
[nats-proof]: https://github.com/erp4us-org/erp4us/blob/2fd94cc63a52a4025e5b1bf32b74aa9a711592d0/tests/integration/diagnostics.py
[health]: https://github.com/erp4us-org/erp4us/blob/52ddcc108ca29ddd1142d1aa7464d870d36015e0/contracts/openapi/diagnostics-v1.yaml
[preview]: https://github.com/erp4us-org/erp4us/blob/52ddcc108ca29ddd1142d1aa7464d870d36015e0/contracts/openapi/diagnostics-runtime-preview-v1.yaml
[backend-proof]: https://github.com/erp4us-org/erp4us/blob/52ddcc108ca29ddd1142d1aa7464d870d36015e0/tests/integration/novamotion_sales_admission.py#L669-L678
[rehearsal]: ../../tests/integration/diagnostics_client.py
[platform-proof]: https://github.com/erp4us-org/erp4us-platform/actions/runs/47418376464
[restart-spec]: https://github.com/erp4us-org/erp4us/blob/2fd94cc63a52a4025e5b1bf32b74aa9a711592d0/contracts/openapi/diagnostics-restart-preview-v1.yaml
[restart-guide]: https://github.com/erp4us-org/erp4us/blob/2fd94cc63a52a4025e5b1bf32b74aa9a711592d0/docs/development/diagnostics-restart-preview.md
[operator-ui]: https://github.com/erp4us-org/erp4us/issues/154
