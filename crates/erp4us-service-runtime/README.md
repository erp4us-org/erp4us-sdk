# ERP4US Rust service runtime

Opt-in building blocks for an existing service's entry point. The base crate
uses Tokio for lifecycle coordination and Unix/Windows signals. Enable `mongo`
for the Backend-compatible MongoDB driver and `json-tracing` for JSON logs.
Axum is used by the example only.

- `config::{required, parse, parse_or}` accepts static operator setting names.
  Defaults apply only when the variable is missing. Empty, non-Unicode and
  unparseable values fail; errors retain neither input nor parser diagnostics.
  The caller owns typed defaults and semantic validation (e.g. accepted bind
  interfaces and a positive startup deadline).
- `lifecycle::{Lifecycle, ShutdownSignal}` starts unready, runs a fresh,
  bounded dependency probe after initialization, and goes permanently unready
  on shutdown. `stopping()` can trigger the HTTP server and owned workers.
  Signal registration can fail at startup. Liveness remains independent of
  dependency health; the service maps these outcomes to its own endpoints.
- `mongo::{open_client, Ping, shutdown}` bounds client initialization,
  including SRV lookup, shares one MongoDB ping per in-flight probe, and
  bounds the wait for cleanup. Use one client per configured owner
  connection. Client creation is lazy; ping checks server responsiveness, not
  collection access, index availability, write eligibility or replica-set
  transaction readiness. Include those checks where the service role requires
  them. Preserve configured `connectTimeoutMS` and `serverSelectionTimeoutMS`
  and set separate operation deadlines at the owner. After a readiness timeout
  or cancellation, at most one ping per `Ping` can remain in flight until the
  driver completes it. No result is cached across completed checks. This avoids
  cancelling MongoDB driver futures on the shared client; the readiness deadline
  bounds the wait, not the driver's socket I/O.
- `telemetry::init_json()` installs an application subscriber on stderr and
  returns a redacted error on failure. Use stable categories and allowlisted
  fields in events. Subscriber formatting does not redact dependency events,
  spans or user input; avoid enabling dependency logging that exposes them.

## Service identity and build provenance

Enable the optional `metadata` feature on `erp4us-service-runtime` **`0.2.0`**
at the [reviewed SDK revision](../../docs/component-versions.md#consumer-pin-migration-for-214).
Use the [working adoption example](examples/service_metadata.rs) in the owner
crate at process entry, before initialization. Replace the fixture's package
name as ID and its contract list with the owner's stable catalog ID and actual
supported versions. `env!("CARGO_PKG_VERSION")` must stay in the consumer's
compilation unit. Each contract ID can list multiple exact versions; use separate
IDs for NATS protocol and payload schema. The optional Git SHA (full lowercase
commit ID) and build time (UTC Unix milliseconds) come from the trusted owner
build as compile-time inputs. The helper samples runtime start independently.
Missing or invalid optional inputs serialize as `null`; an explicitly collected
empty dependency list serializes as `[]`. No runtime environment, Git checkout,
dependency source URL, raw config, credential or image identity is read or
reported. The output is descriptive metadata for the operator.

Before building, run [the Python 3.11+ collector](examples/sdk_provenance.py)
from the same reviewed SDK revision. Run it in the consumer's locked build
context; use the **same single service package, target and explicit feature
selection** for both commands. For example, from the Backend workspace root:

```sh
set -eu
target=x86_64-unknown-linux-gnu
export CARGO_TARGET_DIR="$TMPDIR/service-target"
ERP4US_SDK_PROVENANCE_JSON=$(python3 -B "$REVIEWED_SDK_CHECKOUT/crates/erp4us-service-runtime/examples/sdk_provenance.py" \
  --package master-data --target "$target")
export ERP4US_SDK_PROVENANCE_JSON
cargo build --locked --release --package master-data --target "$target"
```

Pass `--features`, `--no-default-features` or `--all-features` to both commands
when used; use a separate invocation per service. The collector selects normal
dependencies, including transitive dependencies, from `cargo tree --locked`
for that package and target; it excludes dev/build edges, proc macros, inactive
target dependencies and unrelated workspace members. It reads resolved full
Git revisions from the same `Cargo.lock` for the canonical SDK source. It
preserves multiple versions or revisions when Cargo actually resolved them.
For explicitly selected path dependencies, pass `--sdk-checkout` for the
trusted SDK checkout; the resolved package version is recorded and the Git
revision is `null`, even if that directory is a Git checkout. If collection is
unavailable, omit the input so the entire list is unknown. A collector error
does not yield a partial list. The runtime validates the injected JSON and
bounds it to 16 KiB and 64 crate entries; the service declares up to 32 contract
versions.

Try the built-in CLI example with all optional inputs unset:

```sh
(
  unset ERP4US_BUILD_GIT_SHA ERP4US_BUILD_UNIX_MS ERP4US_SDK_PROVENANCE_JSON
  cargo run --locked -p erp4us-service-runtime --features metadata --example service_metadata
)
```

The [standalone Git consumer](../../README.md#configured-diagnostics-git-consumer)
compiles this same source as the downstream package. Its build injects
provenance from its actual locked target graph, verifies the emitted crate
versions and Git revisions against that lock, then rebuilds with the inputs
unset to verify explicit `null`s.

Use the existing private readiness response for the operator's numeric release
field: attach `metadata.readiness_version()` as `SERVICE_VERSION_HEADER` when
present, preserving the status, body and cache policy. Backend #614 observes
this header only on a matching readiness result. Versions with prerelease/build
suffixes remain exact in the full service metadata and are omitted from this
numeric header. If the owner elects to serialize full metadata, keep it behind
its existing private, authorized operator boundary with `Cache-Control:
no-store`; this SDK installs no route.

## Run the representative service

The [Axum example](examples/mongo_service.rs) binds to loopback, serves empty
`204` liveness and `204`/`503` readiness with `Cache-Control: no-store`, and
drains on SIGINT or SIGTERM on Unix. It does not expose a business operation.
Supply an operator-configured synthetic `ERP4US_RUNTIME_MONGO_URI` targeting
disposable MongoDB. `ERP4US_RUNTIME_BIND` defaults to `127.0.0.1:8080`;
`ERP4US_RUNTIME_READINESS_MS` defaults to `1000` (`0` always times out).

```sh
cargo run --locked -p erp4us-service-runtime --features mongo,json-tracing --example mongo_service
# In a separate shell:
curl -i http://127.0.0.1:8080/health/live
curl -i http://127.0.0.1:8080/health/ready
```

For a reproducible Linux smoke test, the SDK harness provisions a synthetic
principal against the existing digest-pinned MongoDB replica-set fixture. It
checks invalid startup config, rejection of an invalid DB credential, liveness
during a paused database, readiness recovery without a service restart, and
graceful exit on SIGINT and SIGTERM. Run with the assigned disposable daemon
and `COMPOSE_PROJECT_NAME`; the harness removes its Compose volumes.

```sh
export CARGO_TARGET_DIR="$TMPDIR/sdk-runtime-target"
cargo build --locked -p erp4us-service-runtime --features mongo,json-tracing --example mongo_service
python3 -B tests/integration/service_runtime.py --example "$CARGO_TARGET_DIR/debug/examples/mongo_service"
```

## Backend inventory

Read-only review of [Backend `main` at `c0bc426`](https://github.com/erp4us-org/erp4us/tree/c0bc426ca01952733c1ad91529abfbee16a58698).
All eight services depend on at least one of the Git-pinned identity and
messaging crates. The scoped transport and typed Article, Partner, Sales,
Manufacturing and Warehouse clients are already available in the SDK
[inventory](../../README.md#repository-responsibilities); they are not yet
direct dependencies of the Backend services at this revision.

| Repeated concern | Backend call sites | Reuse decision |
| --- | --- | --- |
| Required variables, bind parsing, fixed error messages and JSON tracing | [Master Data bootstrap][master-main], [Sales bootstrap][sales-main], [Manufacturing bootstrap][mfg-main], [Registry bootstrap][registry-main]; Inventory and Procurement also initialize JSON tracing | Share config parsing and subscriber setup. Keep service/env names, defaults, feature gates and domain error mapping local. Master Data already uses a numeric `SocketAddr`; Sales/Manufacturing also accept DNS bind names via `TcpListener::bind`, so preserve that behavior when adopting. |
| Mongo client open and readiness | [Master Data store][master-store] and [health routes][master-http], [Sales bootstrap][sales-main] and [store][sales-store], [Manufacturing bootstrap and routes][mfg-main], [Registry store][registry-store] | Share client open, a bounded ping and shutdown. Store names, grants, initialization, indexes and all business queries stay with their owners. Registry currently exposes liveness only; adding readiness there is a consumer decision. |
| Graceful stop | [Master Data HTTP and driver cleanup][master-main], [Registry HTTP][registry-main], [Manufacturing completion relay][mfg-relay] | Share process signals and a monotonic stop notification. The consumer drains its own HTTP requests, workers and driver. |
| Owner HTTP | [Procurement owner HTTP][proc-http], [Inventory receipt source][inventory-http], [Inventory Sales order admission][inventory-sales] | Reuse the SDK's `erp4us-owner-http` scope/request/response and compatible typed clients. Its synchronous adapter is not a drop-in for these async Hyper paths. Keep the existing async transport until a reviewed migration preserves deadlines, limits, authorization and response metadata. |
| NATS lifecycle | [Article Delivery connect][delivery], [Sales preview connect][sales-preview], [Manufacturing relay connect and drain][mfg-relay], [Procurement consumer][proc-nats] | Reuse `erp4us-messaging::Connection` and `ConnectOptions`, including existing bounded startup/drain policies. Connection state is a connectivity observation; probe the stream or worker's actual role if needed, under its existing ACLs. Preserve outbox/inbox, acknowledgements and retries; keep logs and health available independently of NATS. |

[master-main]: https://github.com/erp4us-org/erp4us/blob/c0bc426ca01952733c1ad91529abfbee16a58698/services/master-data/src/main.rs
[master-store]: https://github.com/erp4us-org/erp4us/blob/c0bc426ca01952733c1ad91529abfbee16a58698/services/master-data/src/store.rs
[master-http]: https://github.com/erp4us-org/erp4us/blob/c0bc426ca01952733c1ad91529abfbee16a58698/services/master-data/src/http.rs
[sales-main]: https://github.com/erp4us-org/erp4us/blob/c0bc426ca01952733c1ad91529abfbee16a58698/services/sales/src/main.rs
[sales-store]: https://github.com/erp4us-org/erp4us/blob/c0bc426ca01952733c1ad91529abfbee16a58698/services/sales/src/store.rs
[mfg-main]: https://github.com/erp4us-org/erp4us/blob/c0bc426ca01952733c1ad91529abfbee16a58698/services/manufacturing/src/main.rs
[registry-main]: https://github.com/erp4us-org/erp4us/blob/c0bc426ca01952733c1ad91529abfbee16a58698/services/registry/src/main.rs
[registry-store]: https://github.com/erp4us-org/erp4us/blob/c0bc426ca01952733c1ad91529abfbee16a58698/services/registry/src/store.rs
[mfg-relay]: https://github.com/erp4us-org/erp4us/blob/c0bc426ca01952733c1ad91529abfbee16a58698/services/manufacturing/src/run_release/runtime.rs
[proc-http]: https://github.com/erp4us-org/erp4us/blob/c0bc426ca01952733c1ad91529abfbee16a58698/services/procurement/src/owner_http.rs
[inventory-http]: https://github.com/erp4us-org/erp4us/blob/c0bc426ca01952733c1ad91529abfbee16a58698/services/inventory/src/receipt/source/owner.rs
[inventory-sales]: https://github.com/erp4us-org/erp4us/blob/c0bc426ca01952733c1ad91529abfbee16a58698/services/inventory/src/warehouse/order_admission/sales.rs
[delivery]: https://github.com/erp4us-org/erp4us/blob/c0bc426ca01952733c1ad91529abfbee16a58698/services/article-delivery/src/main.rs
[sales-preview]: https://github.com/erp4us-org/erp4us/blob/c0bc426ca01952733c1ad91529abfbee16a58698/services/sales/src/preview.rs
[proc-nats]: https://github.com/erp4us-org/erp4us/blob/c0bc426ca01952733c1ad91529abfbee16a58698/services/procurement/src/consumer.rs

## First Backend consumer: Master Data HTTP

In a separate Backend PR, use one reviewed, full SDK commit SHA in the
workspace dependency and verify the consumer lock. For example:

```toml
[workspace.dependencies]
erp4us-service-runtime = { git = "https://github.com/erp4us-org/erp4us-sdk", rev = "<reviewed-full-sdk-sha>", version = "0.2.0", features = ["mongo", "json-tracing"] }
```

1. Add `erp4us-service-runtime.workspace = true` to Master Data. Retain the
   owner's direct driver dependency for its types and operations. Keep
   the existing identity/messaging revisions and `nkeys` patch; a recut of
   those pins is an independent compatibility decision. Reconcile only the
   dependencies required by this adoption, commit `Cargo.lock` and check
   `cargo metadata --locked --format-version 1` for the expected Git source
   and a shared `mongodb` version. Build and test `-p master-data --locked`.
2. Keep the existing variable names and default `127.0.0.1:8080` bind. Use the
   runtime config and JSON setup at bootstrap, preserving the existing seed
   guards and identity policy. Empty and non-Unicode settings now fail explicitly;
   verify operator config before switching. Keep business diagnostic codes,
   authentication/authorization and HTTP error/status mappings.
3. Use `mongo::open_client`, select the existing `master_data` database and
   hand the handle to the existing store and index initialization. Mark
   started when owner initialization succeeds. Share a `Ping` at
   `/health/ready` and keep `/health/live` independent. Preserve the existing
   response shape and statuses. Decide which additional dependencies are
   actually required by this service role before broadening that check.
4. On signal, mark stopping before draining ingress and owner tasks with
   deadlines. Preserve the sweeper's stop behavior and drop database cursors
   and sessions before `mongo::shutdown`. Workers must keep their existing
   durable acknowledgment and retry boundaries; a deadline doesn't prove a
   business write rolled back.
5. In the Backend PR, rerun the existing Master Data authorization, MongoDB
   and outbox tests; add a service-level startup/outage and signal-drain check
   alongside them. Roll back by reverting the consumer wiring, exact dependency
   entry and lock together; the SDK adds no business schema, storage migration or
   protocol version.

For Sales and Manufacturing, the same startup and dependency-probe pattern
applies at their [Sales][sales-main] and [Manufacturing][mfg-main] entry
points. Keep their existing probe criteria and health responses; a MongoDB
ping is only one possible readiness check. Use `telemetry::init_json()` for
the subscriber and retain the service's allowlisted event fields, for example
Manufacturing's `manufacturing_listening` and `plan_read_unavailable` in the
[current Diagnostics log view](../erp4us-diagnostics/README.md). Event
retention, redaction before recording and observer ingestion remain with the
  service and Platform. See the [merged Backend catalog][catalog] and
  [Platform #243](https://github.com/erp4us-org/erp4us-platform/issues/243) for
  the owner and observer boundaries.

[catalog]: https://github.com/erp4us-org/erp4us/blob/09284b41193b62644dc779cad5e708720a845708/docs/development/diagnostics-catalog.md

## Follow-ups under [Backend #511](https://github.com/erp4us-org/erp4us/issues/511)

- Agree on owner- and contract-defined notification codes, localized parameters
  and typed envelopes over existing scoped messaging. Prove a single scoped
  vertical slice with authorization, duplicate delivery and recovery before
  generalizing publishing. Reuse existing Diagnostics/Workspace paths.
- Inventory real consumers of existing owner clients before adding further DTOs,
  typed clients or an async adapter. In particular, check Procurement peer reads
  and Inventory receipt/admission interfaces against owner contracts and keep
  each owner's schemas authoritative. Avoid sharing internal BSON models.
