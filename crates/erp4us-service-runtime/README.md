# erp4us-service-runtime

Building blocks for a service entry point: typed config from environment variables, a lifecycle
with independent liveness and fresh readiness probes, signal-driven graceful shutdown, an optional
database client helper, JSON tracing and build metadata. Services map probe outcomes to their
own health endpoints.

```rust
use erp4us_service_runtime::{config, lifecycle::{Lifecycle, ShutdownSignal}, mongo::{self, Ping}};

let bind: SocketAddr = config::parse_or("MY_BIND", SocketAddr::from(([127, 0, 0, 1], 8080)))?;
let uri = config::required("MY_MONGO_URI")?;
let signal = ShutdownSignal::install()?;
let client = mongo::open_client(&uri, Duration::from_secs(5)).await?;
let ping = Ping::new(client.database("my_service"));
let lifecycle = Lifecycle::default();
lifecycle.mark_started();
let ready = lifecycle.readiness(Duration::from_secs(1), async || ping.check().await).await;
// On signal: begin_shutdown(); `lifecycle.stopping()` drives graceful HTTP shutdown.
```

Full example: `examples/mongo_service.rs` (Axum, `204`/`503` health, drains on SIGINT/SIGTERM).

## Features

- `version`: merge `version::router(service)` into the service router to expose the build at
  `GET /v1/version`. See [the response type](src/version.rs).
- `mongo`: `mongo::{open_client, Ping, shutdown}` with bounded startup, one shared ping per in-flight
  probe and bounded cleanup. A ping checks responsiveness only, not collections or write access.
- `json-tracing`: `telemetry::init_json()` installs a JSON subscriber on stderr.
- `metadata`: `metadata::ServiceMetadata` (service ID, version, supported contracts, optional Git
  SHA, build time and SDK crate provenance) and `SERVICE_VERSION_HEADER`. Provenance comes from
  `examples/sdk_provenance.py` via `ERP4US_SDK_PROVENANCE_JSON` at build time; invalid or missing
  inputs serialize as `null`. See `examples/service_metadata.rs`.

## Behavior

- Config: defaults apply only when a variable is missing; empty, non-Unicode or unparseable values
  fail, and errors never include the value.
- Readiness is `Starting` until `mark_started`, permanently `Stopping` after `begin_shutdown`, and
  reduces probe failures to `Unavailable` or `TimedOut`. A zero deadline always times out.
- Tracing does not redact dependency events or user input; log allowlisted fields only.
