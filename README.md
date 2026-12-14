# ERP4US SDK

Part of [erp4us#190](https://github.com/erp4us-org/erp4us/issues/190). The initial extraction was merged in [SDK #5](https://github.com/erp4us-org/erp4us-sdk/pull/5) and originated from source commit `dcb9bb8963594d25c5d6794d4a40a416c2d07c89`, not a released SDK. Original Git history and retained source snapshots remain in the main repository until a coordinated cutover. The pinned SDK is now the source of the backend's technical crate dependencies.

## Repository responsibilities

- `crates/erp4us-messaging`: technical NATS client, subject routing, versions and envelope.
- `crates/erp4us-notifications`: [scoped notification publishing](crates/erp4us-notifications/README.md) over NATS and an [opt-in Registry Workspace inbox client](crates/erp4us-notifications/README.md#registry-workspace-inbox-http-v1).
- `crates/erp4us-identity`: technical authentication/identity utilities used by Rust services.
- `crates/erp4us-owner-http`: shared scoped HTTP primitives and an opt-in bounded Hyper adapter for trusted owner peers.
- `crates/erp4us-diagnostics`: [platform Diagnostics client](crates/erp4us-diagnostics/README.md) for service catalog, MongoDB metadata, application health, NATS/JetStream, [configured runtime and structured events](crates/erp4us-diagnostics/README.md#configured-runtime-and-structured-events-v2), with [separately opt-in restricted restart](crates/erp4us-diagnostics/README.md#restricted-manufacturing-restart).
- `crates/erp4us-documents`: [opt-in Documents HTTP v1 client and reference owner adapter](crates/erp4us-documents/README.md) for scoped document lifecycle, links, categories, audit, recoverable upload, verified immutable downloads and [purchase-order mail evidence](crates/erp4us-documents/README.md#native-mail-evidence).
- `crates/erp4us-s3`: [opt-in private S3 transport](crates/erp4us-s3/README.md) for owner-authorized object reads, writes and deletes.
- `crates/erp4us-service-runtime`: [opt-in Rust service bootstrap, health and shutdown](crates/erp4us-service-runtime/README.md), with optional service metadata, MongoDB and JSON tracing.
- `crates/erp4us-article-catalog`: [opt-in Master Data HTTP v1 catalog and article management client](crates/erp4us-article-catalog/README.md) for Rust consumers.
- `crates/erp4us-partner-catalog`: [opt-in Master Data HTTP v1 partner catalog and edit client](crates/erp4us-partner-catalog/README.md) for Rust consumers.
- `crates/erp4us-sales`: [opt-in Sales HTTP v1 quotation, order and ship-complete dispatch client](crates/erp4us-sales/README.md), with [numbered partial orders](docs/migration/partial-fulfillment.md) and a [combined order directory and exact number lookup](crates/erp4us-sales/README.md#combined-order-directory-and-business-number-lookup).
- `crates/erp4us-procurement`: [opt-in Procurement HTTP client](crates/erp4us-procurement/README.md) for issued orders, receipt evidence and [explicit supplier date confirmation](crates/erp4us-procurement/README.md#review-and-confirm-a-supplier-date).
- `crates/erp4us-registry-models`: [Registry Workspace model status, exact EUR budget and editable assistant policy](crates/erp4us-registry-models/README.md) for authorized Rust operator clients.
- `crates/erp4us-manufacturing`: [opt-in Manufacturing HTTP client](crates/erp4us-manufacturing/README.md) for BOMs, production runs, [standalone whole-EA actuals](crates/erp4us-manufacturing/README.md#standalone-stock-runs) and [measured KG runs](#exact-kg-measured-run-rehearsal).
- `crates/erp4us-warehouse`: [opt-in Inventory HTTP client for warehouse layout, stock, movements and located reservations](crates/erp4us-warehouse/README.md), with [partial fulfillment](docs/migration/partial-fulfillment.md), [standalone stock posting evidence](crates/erp4us-warehouse/README.md#standalone-stock-run-posting) and opt-in [exact KG pool observations and posting](#exact-kg-measured-run-rehearsal).
- `crates/erp4us-workspace-session`: [opt-in Master Data verified Workspace session reader](crates/erp4us-workspace-session/README.md) for Rust operator and integration consumers.
- `third-party/nkeys-compat`: existing workspace dependency patch; retain until upstream compatibility is reviewed.
- `contracts/schemas/nats-envelope-v1.json`: authoritative shared protocol schema; see [contract ownership](#contract-ownership).
- The Article schema and example are compatibility fixtures for the Master Data contract.
- `erpctl`, business services and domain-specific OpenAPI remain outside this SDK snapshot.

For owner-side authorization and response handling, see the
[scoped HTTP boundary migration recipe](docs/migration/scoped-http-boundaries.md).

The standalone Cargo.lock was reconciled from the upstream seed and committed at `18fcce207f12edd6476cec3e107fb0c1234e1b68`; [SDK CI](https://github.com/erp4us-org/erp4us-sdk/actions/runs/47063579887) passed the committed-lock gate. Keep `publish = false`; no package publishing or official releases. See the [messaging crate guide](crates/erp4us-messaging/README.md).

Protocol major in the NATS subject prefix, schema major at the suffix, complete versions in headers and explicit supported ranges remain unchanged. Standalone CI includes an isolated broker lane and language-neutral schema checks. See the [reconciliation and rollback record](docs/migration/sdk-reconciliation.md) for the reviewed lockfiles, upstream PRs and exact Platform pins.

## Contract ownership

- **Shared protocol:** The SDK owns the [NATS envelope schema](contracts/schemas/nats-envelope-v1.json) and records its authority and raw-byte digest in the [versioned bundle manifest](contracts/nats-envelope-bundle-v1.json). The backend [NATS wire specification](https://github.com/erp4us-org/erp4us/blob/main/docs/specifications/nats-messaging.md) references an immutable SDK revision. The backend verifies its [vendored mirror](https://github.com/erp4us-org/erp4us/blob/main/contracts/schemas/nats-envelope-v1.json) against that pin so relative references resolve offline. See the [exact Platform proof and rollback](docs/migration/sdk-reconciliation.md#envelope-authority-and-platform-proof).
- **Proposed shared notification payload:** [Scoped Notification v1](contracts/schemas/nats-scoped-notification-v1.json) extends the envelope on owner-specific routes. Code catalogs, link resolution and business state remain owner responsibilities. The proposal awaits owner coordination before runtime activation.
- **Shared value vocabulary:** The SDK owns the [v1 business value definitions](contracts/schemas/business-values-v1.json) and the [pinned bundle inventory](contracts/business-values-bundle-v1.json). See [local references and conformance fixtures](contracts/examples/wp1-business-values/README.md) for owner adoption.
- **Business payloads:** The producing service owns its schema, contextual rules and snapshots. The [Master Data manifest](https://github.com/erp4us-org/erp4us/blob/main/contracts/manifests/master-data-v1.json) identifies the [Article Registered v1 contract](https://github.com/erp4us-org/erp4us/blob/main/contracts/schemas/nats-article-registered-v1.json); the [SDK schema](contracts/schemas/nats-article-registered-v1.json) and [example](contracts/examples/nats/article-registered-v1.json) are pinned compatibility fixtures. Sales owns [Order Confirmed v1](https://github.com/erp4us-org/erp4us/blob/main/contracts/schemas/nats-sales-order-confirmed-v1.json), which Inventory consumes; Inventory owns its [dispatch stock-posted event](https://github.com/erp4us-org/erp4us/blob/main/contracts/schemas/nats-inventory-dispatch-stock-posted-v1.json), which Sales consumes. Review shared envelope changes with both providers and consumers.

## Versioning and consumer migration

- Each Rust crate has its own package version. See the [component inventory, bump policy, change notes and pin migration](docs/component-versions.md). The NATS protocol version, payload schema version and producer service version are separate compatibility dimensions.
- The envelope is the shared technical contract; the Article schema and example are compatibility fixtures, not a transfer of domain ownership. The [envelope compatibility cases](contracts/examples/nats/article-registered-envelope-compatibility.json) start from the named `base`, optionally replace the transport `subject`, and overlay top-level `envelope` fields and exact-name `headers` (`null` removes a header). Apply `removeEnvelopeFields` after the overlay. When provided, serialize `prependEnvelopeMembers` before the other members of the same JSON object so both occurrences of a repeated name reach the reader. Preserve differently cased header names as separate entries. `expected` describes the reader outcome; `schemaErrorPaths` records expected shape errors in the object before any wire-only prefix is inserted.
- The [offline Python reader](tests/contracts/article_reader.py) and Rust wire tests exercise the same cases with exact `1.0.0` support on both wire axes. The cases cover scope, actor and header consistency, rejection of duplicate known envelope metadata, and JetStream deduplication IDs for normal delivery and replay. The Python example leaves owner payload validation to the owner. The [live Python example](tests/contracts/article_jetstream.py) publishes the canonical Article fixture through `nats-py` and passes the received subject, headers and body to the same reader. It checks broker redelivery after a missed ACK and rejection of mismatched tenant scope and unsupported protocol and schema versions before any simulated business effect.
- The [scoped config conformance example](contracts/examples/nats/config-authorization.md) uses shared offline Rust and Python cases for explicit grants, scope and version rejection, and reconciling notification hints against authorized snapshots across restart and replay. It does not activate a config contract or change the shared envelope.
- The [standalone Python Article observer](examples/article-observer/README.md) runs as a separate process or non-root container with a pre-provisioned, scoped JetStream consumer. Its guide includes the isolated smoke check and an [offline-verifiable example manifest bundle](examples/article-observer/README.md#manifest-handoff).
- The backend adoption in [erp4us#264](https://github.com/erp4us-org/erp4us/pull/264) pins both crates as Cargo Git dependencies to `4a70a6cd851de3d85a718b986c188ae4adea794f` with a committed lockfile. Evaluate any new immutable SDK revision in a disposable downstream workspace before changing the pin; do not use a floating branch or invent a published package.
- Cargo patches are applied by the consuming workspace root. The existing `third-party/nkeys-compat` patch must be available and reconciled with the consumer's lockfile before switching to an external SDK revision. A passing standalone SDK lock does not prove consumer resolution.
- Verify owner service builds and the public Platform's real NATS integration using the exact candidate revision. Preserve historical fixtures and source paths until that evidence and the rollback are accepted under [erp4us#190](https://github.com/erp4us-org/erp4us/issues/190).

## Scoped owner reads

The [Inventory migration recipe](docs/migration/async-inventory-owner-reads.md)
shows how to opt into `hyper-transport` for Inventory's Sales and Procurement
reads and Manufacturing gross requirements preview. The [BOM guide](crates/erp4us-manufacturing/README.md#adopt-on-the-existing-bom-paths)
uses the same transport for Manufacturing v1.1 reads, including structured
owner problems. Callers can still supply their own adapters without opting in.
The [Manufacturing Article recipe](docs/migration/async-manufacturing-article-reads.md)
uses the Article SDK's opt-in async client for Master Data exact lookup and
catalog lifecycle facts.
The [Registry Workspace Article goals client](crates/erp4us-article-catalog/README.md#registry-workspace-article-goals)
uses the same transport for deterministic search and the separately opt-in
Article evidence preview.

The [`scoped_owner_reads` example](crates/erp4us-warehouse/examples/scoped_owner_reads.rs)
uses one `ScopedTransport` for the Article catalog, Partner catalog and
Warehouse list. Article uses its existing request and response types;
Partner and Warehouse can borrow the adapter with `Client::with_transport`.
The existing closure-based `Client::new` entry points also work.

The example reads one JSON line with `tenant_id` and `organization_id`, then
emits one `{"headers":[...],"request":{...}}` line per read. An HTTP driver
returns `{"status":200,"body":"<raw UTF-8 response body>"}` for each request.
The final line contains the returned SKUs and codes. Errors go to stderr as
categories; do not log bearer credentials, raw owner failures or adapter errors.

The driver supplies identity and sends the two scope headers exactly once.
Route only to configured owner endpoints, URL-encode query parameters once,
bound connect and total exchange deadlines and response sizes, disable redirects
and caching, and never retry writes automatically. The owner verifies the
identity and grants for the selected scope.

Run the example against the synthetic fixtures in the existing `warehouse-owner`
CI job. With the clean Backend checkout at `08811e72c56f73c3037f2bd8bd8cb2f7cf596532`
and the disposable Docker prerequisites:

```sh
export CARGO_TARGET_DIR="$TMPDIR/sdk-target"
cargo build --locked -p erp4us-warehouse --example warehouse_workflow --example scoped_owner_reads
(
  cd "$OWNER_CHECKOUT"
  CARGO_TARGET_DIR="$TMPDIR/owner-target" cargo build --locked -p inventory -p sales -p master-data
)
python3 -B tests/integration/warehouse_workflow.py \
  --owner-root "$OWNER_CHECKOUT" \
  --inventory "$TMPDIR/owner-target/debug/inventory" \
  --sales "$TMPDIR/owner-target/debug/sales" \
  --master-data "$TMPDIR/owner-target/debug/master-data" \
  --example "$CARGO_TARGET_DIR/debug/examples/warehouse_workflow" \
  --scoped-example "$CARGO_TARGET_DIR/debug/examples/scoped_owner_reads"
```

The fixture uses the assigned `COMPOSE_PROJECT_NAME`, checks all three live
pages and a foreign-organization denial, and tears down its Compose volumes.

## Standalone development and checks

Push the first meaningful DCO-signed-off commit and open a draft PR before
costly local integration, following the [canonical Development PR workflow](https://github.com/erp4us-org/erp4us/blob/ebc07d9095b8dfde573f9ab65d3f741ec10cb0a3/docs/engineering/agent-workflow.md#development-prs).
Select focused local checks for the change from the commands below: formatting,
locked resolution, build and lint (Clippy), unit and changed-function tests,
and affected offline contract cases as applicable. Keep `Cargo.lock` unchanged
unless the change explicitly includes a reviewed dependency update.

Both hosted workflows report their required checks on every PR, including
drafts. The fast path also runs on main pushes and merge groups:

- [SDK CI](.github/workflows/ci.yml) (`quality-gate`) retains locked workspace
  resolution, format, Clippy, build and tests, plus independent contract
  checks. SDK tests exercise tenant and company scope, explicit retries and
  document digests. The disposable broker smokes exercise Rust routes and
  notifications, Python redelivery and rejection, broker-side account
  isolation, authorization denials and duplicate writes.
- [Pinned SDK consumer rehearsal](.github/workflows/consumer-rehearsal.yml)
  (`consumer-compatibility`) retains byte-for-byte checks against the original
  pinned owner fixtures and tests the disposable Git and lockfile guards.

On prose-only PRs (root `README.md`, `CONTRIBUTING.md`, `SECURITY.md`, or
Markdown under `docs/`), only the Rust and broker jobs are skipped. The
contract lane, consumer smoke and both required aggregators still run. Both
aggregators require success or an explicit expected skip for each lane.

The full SDK CI run starts at **02:25 UTC** or on manual dispatch of
[`ci.yml`](https://github.com/erp4us-org/erp4us-sdk/actions/workflows/ci.yml)
with the reviewed branch selected and no inputs
(`gh workflow run ci.yml --ref <reviewed-branch>`). It requires the fast
checks and all existing live lanes, including observer revocation and the
observer image; disposable MongoDB, Garage and owner checks; and the
[exact Git consumer rehearsals](#pinned-downstream-rehearsal-candidate) with
their owner pins and lockfile verification. A PR can use a focused boundary
proof without waiting for every owner build. The full run detects wider
breakage in the real owner and storage combinations where fixture checks
cannot establish compatibility. Triage full-run failures on the linked
SDK issue rather than rerunning the whole suite on every feature PR.

Keep all required CI and branch protection in place. Reuse matching hosted
broker and pinned consumer results when the candidate revision, inputs
(including consumer pins and lockfiles), tested scope, trust context and
freshness match the decision. For relevant gaps, run a focused disposable
local proof where feasible, following the [stage policy](AGENTS.md).
Record local results and failures, pending CI checks, and any checks neither
path covered, with reasons, in the PR. These are nonpublishing Alpha development
checks with synthetic fixtures. Release qualification still needs its own
exact-artifact, install, security and recovery evidence and explicit approval
for publication or public exposure. The SDK does not publish to crates.io.

### Verified development image

For focused local checks that do not need a Docker daemon inside the container,
prefer the Linux amd64 SDK image. The [Platform runbook](https://github.com/erp4us-org/erp4us-platform/blob/46ec6438e3fb8923c23819daf91456eb89803b00/docs/development/sortie-images.md)
describes the verification and isolation model. The successful
[safe-four publication](https://github.com/erp4us-org/erp4us-platform/actions/runs/47545474634)
from Platform `main` at `46ec6438e3fb8923c23819daf91456eb89803b00`
[verified the registry pull and attested the SDK manifest](https://github.com/erp4us-org/erp4us-platform/actions/runs/47545474634/job/145754394770).
Its [SDK smoke job](https://github.com/erp4us-org/erp4us-platform/actions/runs/47545474634/job/145753006527)
used SDK revision `b8f1f45e00a50b940be25dce859513b65331630f`.
The publication tag is `source-46ec6438e3fb8923c23819daf91456eb89803b00-run-47545474634-1`;
use the manifest subject digest in the commands below.

Run from the root of your assigned, credential-free SDK clone as its
non-root owner. Pull from the runner; keep any package-read credential on the
runner. Mount only the SDK checkout at `/workspace`; match the owner's numeric
UID and GID (the image defaults to `10001:10001`). Use synthetic repository
fixtures. Do not mount a home directory, credentials, another checkout or a
Docker socket, or run with `--privileged`. Keep Git writes on the host.

```sh
(
  set -eu
  test "$(id -u)" -ne 0
  test -d .git
  image=ghcr.io/erp4us-org/erp4us-sortie-sdk@sha256:0f44ea1d67f731aed034ee17bd6b97712f6710da00e533bea92650bc305de7a3
  docker pull --platform linux/amd64 "$image"
  docker run --rm --init -i --platform linux/amd64 \
    --user "$(id -u):$(id -g)" --workdir /workspace --env HOME=/tmp/sdk-home \
    --mount "type=bind,src=$PWD,dst=/workspace" "$image" /bin/bash -s <<'CHECKS'
set -eu
umask 077
export CARGO_HOME="$HOME/.cargo" CARGO_TARGET_DIR="$HOME/target" UV_CACHE_DIR="$HOME/.cache/uv"
mkdir -p "$CARGO_HOME"
id
test "$(id -u)" -ne 0
test -w "$PWD"
test ! -S /var/run/docker.sock
git --version
git rev-parse HEAD
rustc -V
cargo -V
cargo fmt --version
cargo clippy --version
python3 --version
uv --version
docker --version

cargo metadata --locked --format-version 1 > /dev/null
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
git diff --exit-code -- Cargo.lock

uv venv --python /usr/bin/python3 "$HOME/venv"
uv pip install --python "$HOME/venv/bin/python" -r tests/contracts/requirements.txt
"$HOME/venv/bin/python" -B contracts/verify_nats_bundle.py
"$HOME/venv/bin/python" -B tests/contracts/test_nats_bundle.py -v
"$HOME/venv/bin/python" -B contracts/verify_observer_bundle.py
"$HOME/venv/bin/python" -B tests/contracts/test_observer_bundle.py -v
"$HOME/venv/bin/python" -B tests/contracts/test_observer_grant_plan.py -v
"$HOME/venv/bin/python" -B contracts/verify_business_values_bundle.py
"$HOME/venv/bin/python" -B tests/contracts/check.py
"$HOME/venv/bin/python" -B tests/contracts/test_article_reader.py -v
"$HOME/venv/bin/python" -B tests/contracts/test_config_authorization.py -v
"$HOME/venv/bin/python" -B tests/integration/test_consumer.py -v
CHECKS
)
```

The commands use the bundled Rust toolchain (`rust-toolchain.toml`) and
install Python requirements into a disposable uv environment. Public
dependency downloads need network access during setup. Cargo and uv caches,
the Python environment and Rust build outputs are container-local by default.
If retaining download caches, scope them to this checkout and trust context
and invalidate them on toolchain, architecture or lockfile changes. Keep
credentials and build outputs out of reusable caches. Record the SDK
revision, image digest, commands and results in the PR.

### Native checks and live broker

If Docker or the registry is unavailable, run the applicable local checks natively
on a disposable runner with the pinned Rust toolchain (including rustfmt and
Clippy) and Python 3.13 as in CI. Record the limitation in the PR.
When running a real JetStream suite locally, run it directly on a disposable
runner with its own Docker daemon: the harness publishes a random loopback
port and removes its broker on exit. The socket-free image run above does
not cover those checks. If no isolated daemon is available, you can set
`NATS_TEST_URL` to a disposable native JetStream server on loopback for
`cargo test --locked --workspace --test broker -- --ignored` and
`python -B tests/contracts/article_jetstream.py -v` (install the
hash-checked requirements below first). Record which broker and harness ran;
the existing Docker-based CI gates still apply.

```sh
# From the SDK checkout root, in a disposable runner shell.
scratch=$(mktemp -d)
python3 -m venv "$scratch/venv"
. "$scratch/venv/bin/activate"
cargo metadata --locked --format-version 1 > /dev/null
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
git diff --exit-code -- Cargo.lock
sh tests/integration/messaging.sh
python -m pip install -r tests/contracts/requirements.txt
python -B contracts/verify_nats_bundle.py
python -B tests/contracts/test_nats_bundle.py -v
python -B contracts/verify_observer_bundle.py
python -B tests/contracts/test_observer_bundle.py -v
python -B tests/contracts/test_observer_grant_plan.py -v
python -B contracts/verify_business_values_bundle.py
python tests/contracts/check.py
node tests/contracts/wp1_business_values_reader.cjs
python -B tests/contracts/test_article_reader.py -v
python -B tests/contracts/test_config_authorization.py -v
python -m pip install --require-hashes -r tests/contracts/requirements-jetstream.txt
sh tests/integration/messaging.sh python -B tests/contracts/article_jetstream.py -v
python -B tests/integration/test_consumer.py -v
```

CI verifies Cargo metadata, the committed standalone lock, Rust checks and the independent language-neutral contract lane. A lock change requires a reviewed dependency update; never accept an implicit change. No crate is published. The broker binds a random loopback port and is removed on exit; this is a real broker test, not the full platform security or delivery suite.

The live Python reader test uses one durable pull consumer with explicit acknowledgements and at most two deliveries. It confirms ACK after applying the simulated effect or recognizing its duplicate, and sends TERM for permanently invalid messages after recording the stream sequence and rejection reason in memory. Deduplication is keyed by tenant, organization and message ID in a single test process; it does not survive restart or prove exactly-once processing. This test exercises the headers exposed by the native client for these fixtures; the offline cases separately exercise repeated header entries. See the [standalone observer checks](examples/article-observer/README.md#smoke-check) for the additional scoped process and container proof. Manifest registration, operator activation/deactivation and platform authorization remain open in [erp4us#20](https://github.com/erp4us-org/erp4us/issues/20).

### Candidate organization account isolation

The [wire specification](https://github.com/erp4us-org/erp4us/blob/main/docs/specifications/nats-messaging.md#trust)
puts organization in the envelope and headers; the application subject carries
the tenant. An exact tenant subject grant or durable filter therefore cannot
prevent receipt of another organization's event on that subject in a shared
account. The existing [observer smoke test](tests/integration/article_observer.py)
shows that the observer can reject it **after** receipt.

The [candidate broker fixture](tests/integration/organization_accounts.conf)
uses two independent NATS accounts without imports or exports, one synthetic
organization per account within the same tenant. Both accounts use the same
Article subject, stream name and JetStream reply address. The
[live test](tests/integration/organization_accounts.py) checks raw Core receipt
and pull replies before envelope validation. Both observers can receive, pull
and acknowledge their own event, and neither receives the other's publication
or pull reply. The broker explicitly denies broad subscriptions, an unrelated
reply subscription, reply publication, durable creation and pulling the other
durable. Authorized empty pulls and durable state checks distinguish those
denials from a missing publisher or inactive consumer.

The same suite deliberately sends A's unchanged event on B's trusted
publisher connection. B's observer receives the raw event on Core and
JetStream, while A receives nothing. A synthetic `(tenant, organization)`
mapping then selects the publisher from independently supplied authorized
context before normal publication, replay or retry. Missing or unknown
context, inconsistent event scope and an unavailable selected connection
leave both accounts empty. With valid context, both accounts retain their
own original and replay despite identical subjects, message IDs and replay
deduplication keys. Immediate retries of each send return duplicate
acknowledgements only within the selected account's stream.

The revocation cases remove A's synthetic observer user and its ACL from the
running broker configuration, once with its client connected and once after
the client has stopped. On the pinned NATS 2.12.15 fixture, a completed SIGHUP
reload closes the connected observer without a separate session termination.
The old session cannot pull or ACK, and a fresh connection with the old
credentials receives an authorization violation in both cases. This result is
for removal of a static fixture user, not a guarantee about other revocation
mechanisms or broker topologies.

B continues to pull and ACK on its original connection across both reloads,
and its ACL denies A's pull and ACK addresses. A's existing durable retains
one unacknowledged delivery and one undelivered event. Only after a second
reload explicitly adds a distinct synthetic A observer with its own credential
and scoped ACL can that observer recover and acknowledge both events. The test
verifies redelivery and the final acknowledgement state without recreating the
durable or restarting the broker.

Run on the disposable Docker runner after installing the hash-checked JetStream
requirements above:

```sh
(
  set -eu
  export NATS_TEST_CONFIG="$PWD/tests/integration/organization_accounts.conf"
  for principal in OWNER_A OBSERVER_A REPLACEMENT_A OWNER_B OBSERVER_B; do
    password=$(python -c 'import secrets; print(secrets.token_hex(24))')
    export "ORG_TEST_${principal}_PASSWORD=fixture-$password"
  done
  sh tests/integration/messaging.sh python -B tests/integration/organization_accounts.py -v
)
```

**Candidate only, not adopted.** The Backend owner still needs to derive and
enforce tenant and organization authorization, bind committed outbox records
and authorized replay to that scope, and resolve it to a provisioned account
before every send. Owner tests must cover scoped lookup, retries and recovery
without fallback, and verify production identity, provisioning, broker
topology and operator access before external runtime activation. Fixture
deduplication is broker-local and does not prove durable inbox idempotency
or production isolation. The fixture changes no subject, wire protocol or
schema and does not use or activate Registry grant plans.

## Pinned downstream rehearsal (candidate)

The independent `Pinned SDK consumer rehearsal` workflow uses Backend [`main` at #315](https://github.com/erp4us-org/erp4us/commit/9f5b2d998fab0195d781b595b658fe0c8d885f8e), which includes the NovaMotion scenario from [#311](https://github.com/erp4us-org/erp4us/pull/311). Its immutable pins are in [the workflow](.github/workflows/consumer-rehearsal.yml). Before testing the SDK head it still verifies the dependency-only [#313 candidate](https://github.com/erp4us-org/erp4us/commit/bb8e90643911452d1c74ace1b196b0431d0b77d6) against its original baseline: only the two SDK revisions, the two exact `serde_json` pins, and the matching lock entries (`serde_json` 1.0.157 and `foldhash` 0.2.0 for `preserve_order`) may differ. The reviewed `main` snapshot retains those dependency declarations and is checked against its own raw lock digest. The only lock change since the #313 candidate is the model adapter's edge to the already locked `tokio-rustls` package. Locked metadata must resolve both crates from the declared stable SDK dependency commit before testing the candidate.

The full rehearsal then replaces only the two workspace SDK `rev` values in a disposable archive with the exact scheduled or dispatched SDK commit SHA. It retains the consuming root's nkeys patch and permits only the two SDK source IDs to change in the lock during reconciliation. Sales, Inventory and Procurement must each directly resolve both SDK crates from that exact Git source before their locked default tests run. The original Backend checkout and SDK lock are verified unchanged.

Before Cargo or runtime checks, the rehearsal compares the SDK's shared envelope schema and the two Master Data Article Registered v1 compatibility fixtures (schema and example) byte for byte with Git blobs from that same backend revision. It fails on missing files or any byte difference, including formatting. SDK-only reader cases have no upstream counterpart. The [bundle manifest](contracts/nats-envelope-bundle-v1.json) still records `e1fb71341c6a00cd9951e82f03364633de3108c0` as the Article fixture source. The runtime baseline and the recorded fixture provenance are independent pins.

Run just the comparison offline with Python and Git 2.45 or newer. Supply a full backend commit SHA whose commit and fixture blobs are already in the local repository. The command reads the current SDK files and the pinned backend blobs, irrespective of the backend's checked-out files. It exits nonzero if the pin or any fixture is unavailable; it never fetches or updates either repository.

```sh
python tests/integration/consumer.py /path/to/public/backend \
  66cff3b72df118dedb616662b14f30a237db1ac6 --fixtures-only
```

Use the same comparison with the manifest's `upstreamRevision` to verify the recorded Article fixture provenance.

After reconciling the disposable lock, the rehearsal runs the backend's `scripts/quality/check-nats-envelope.sh`. The gate fetches the candidate declared in the disposable manifest and lock from this SDK Git checkout and executes its committed bundle verifier. It must accept the original vendored envelope, reject a missing file and a whitespace-only change for the expected reasons, then accept the restored bytes.

The [owner envelope probe](tests/contracts/owner_envelope_compatibility.py) uses the pinned backend's Sales Order Confirmed and Inventory Dispatch Stock Posted examples. For each direction it models a newer producer (`serviceVersion` `0.2.0`) adding an unknown optional top-level object, `compatibilityProbe`, while the protocol and payload schema stay at `1.0.0`. Inventory's typed confirmation decoder, Sales' stock-posted decoder and the independent Python reader accept both the original and the additive writer with the same known metadata (apart from the declared service version) and unchanged owner payload. Each reader rejects `1.1.0` independently on either wire axis, even when the version header and envelope agree and the subject majors still match: these consumers support exactly `1.0.0` on both axes. Both Rust probes run as test-only modules in the disposable owner workspace using the same subject, headers and body as Python.

The same probe covers Procurement's worker decoder for Inventory's `v1.business.<tenant>.inventory.event.material-plan.netted.v1` event. It reads the [Inventory example](https://github.com/erp4us-org/erp4us/blob/66cff3b72df118dedb616662b14f30a237db1ac6/contracts/examples/nats/inventory-material-plan-netted-v1.json) and [owner schema](https://github.com/erp4us-org/erp4us/blob/66cff3b72df118dedb616662b14f30a237db1ac6/contracts/schemas/nats-inventory-material-plan-netted-v1.json) directly from the pinned archive. The offline schema check and independent reader accept the original and additive envelopes and reject either unsupported minor. With a fixed worker scope, Procurement's decoder preserves the message identity, scope, plan and origin (including the declared service version); the typed decoder checks each version error separately.

The probe covers decoding and the worker's message validation. Live authorization, persistence and delivery are outside the synthetic probe. The SDK owns the envelope; Sales and Inventory own their respective payload schemas and examples. Any real envelope addition and expanded support ranges need review by the SDK and affected providers and consumers.

The workflow runs the locked owner tests and the pinned backend's `tests/integration/joined_dispatch.py` in the same disposable workspace. It exercises Sales → Inventory → Sales using isolated MongoDB replica-set databases and a scoped JetStream broker that restarts between stages. The test verifies cross-owner database denial and durable dispatch delivery. Locked resolution is rechecked after the proof, and the reconciled lock must remain unchanged throughout the tests. The synthetic guard tests in the checks above run without network access or Docker. The full rehearsal requires Docker and a public SDK commit available in the local SDK Git checkout:

```sh
python -m pip install -r tests/contracts/requirements.txt
python -m pip install --require-hashes -r tests/contracts/requirements-jetstream.txt
# Use the immutable Backend pins and stable SDK dependency SHA from the workflow,
# and check out the exact public SDK head named by SDK_REVISION.
python tests/integration/consumer.py /path/to/clean/public/backend \
  "$BACKEND_REVISION" "$SDK_REVISION" \
  --dependency-transition "$BACKEND_TRANSITION_BASE" "$SDK_DEPENDENCY_REVISION" \
  --reviewed-main "$BACKEND_TRANSITION_CANDIDATE" "$BACKEND_LOCK_SHA256"
```

The [NovaMotion workspace probe](tests/integration/novamotion_workspace.py)
builds Registry and Master Data with the reconciled lock in the same disposable
archive. It uses the owner's existing catalog seed, selects the scenario's
product SKU and checks the live scoped Article against the pinned owner schema
and the SDK catalog fixture's ID, SKU, name and revision. The deterministic
read with AI off, successful classification through the owner's synthetic
loopback TLS fixture, and explicit exact lookup after an upstream failure all
return the same Article and relative owner evidence path. A foreign organization
with a read grant gets `no_match`; an ungranted tenant gets `403`. Neither
deterministic nor denied requests reach the model.

The [owner's NovaMotion suite](https://github.com/erp4us-org/erp4us/actions/runs/47807117548/job/146590376962#step:31:1)
supplies the separate end-to-end order, shortage, purchase and delivery evidence.
Those are owner reads, outside the Registry intent catalog. The SDK probe
qualifies the Article path only. The [owner's HTTPS suite](https://github.com/erp4us-org/erp4us/actions/runs/47812884204/job/146607648238)
covers trust configuration and the broader failure matrix. Embeddings are
disabled; assistant and reasoning profiles are metadata only. Indexing and
retrieval remain under [erp4us#235](https://github.com/erp4us-org/erp4us/issues/235)
and [#248](https://github.com/erp4us-org/erp4us/issues/248). No remote model is used.

Passing establishes compatibility with this backend baseline. The [Platform source proof](docs/migration/sdk-reconciliation.md#envelope-authority-and-platform-proof) verifies the adopted SDK pin separately. Linked contract evolution and artifact-qualified Platform installation remain acceptance criteria of [erp4us#190](https://github.com/erp4us-org/erp4us/issues/190).

### NovaMotion v1 owner readback fixture

The [consumer guide](docs/compatibility/novamotion-readback.md) shows how to
reuse scoped Sales, Procurement and Manufacturing readbacks. The offline checks
preserve exact references and quantity and money strings, including explicit
unknowns. This fixture complements the live owner proofs above.

### Immutable Manufacturing BOM and gross requirements fixture

The [consumer guide](docs/compatibility/manufacturing-bom-revision.md) uses the
exact Backend #349 contract to verify scoped creation, immutable revision
readback and gross preview. The offline tests distinguish whole-EA integer
authoring quantities from preview strings and retain nested pins, explicit
leaves and owner Article IDs.

### Standalone whole-EA stock-run rehearsal

The existing `manufacturing-run-owner` job builds [Backend #605](https://github.com/erp4us-org/erp4us/pull/605)
at `96a72d3513296801d413fc08d0e83414b1d00db9` with its original lock. The
[standalone consumer](tests/integration/stock_runs.py) builds with the exact
SDK Git pin and locks its reconciled dependencies against the owner package
set. Through signed synthetic actors and disposable MongoDB it measures ten
bars and ten caps into seven `CUT-BLANK/A` with a shortfall of three, then
posts and consumes those seven to produce seven `FINISHED-SHAFT/B`. It checks
scoped denials, insufficient-stock rollback, immutable replay and reconciliation
of exactly five journal rows across both runs.

From the SDK root, with the Python contract requirements installed, the
assigned `COMPOSE_PROJECT_NAME` set and a clean owner checkout at that SHA:

```sh
export CARGO_TARGET_DIR="$TMPDIR/stock-run-target"
cargo build --manifest-path "$OWNER_CHECKOUT/Cargo.toml" --locked \
  -p manufacturing -p inventory -p master-data
python -B tests/integration/stock_runs.py "$OWNER_CHECKOUT" "$(git rev-parse HEAD)"
```

The Git commit must be available to Cargo. The harness tears down its Compose
volumes. `--consumer-build-only` checks both contract pins and locked consumer
resolution without starting any owners.

### Exact KG measured-run rehearsal

The existing `manufacturing-run-owner` job also runs the
[measured-run consumer](tests/integration/measured_runs.py) against [Backend
#609](https://github.com/erp4us-org/erp4us/pull/609) at
`d0c4e88069969751f74138737a77c87ec30e4d1d`. The consumer uses the exact SDK
Git revision, checks scoped v2 responses against the pinned OpenAPI schemas,
and runs real Manufacturing, Inventory and Master Data with signed synthetic
actors and disposable MongoDB. It reconciles 100 KG into 70 KG good output,
25 KG stockable residue and 5 KG explicit variance, then consumes the
intermediate and residue in a second run. It verifies held stock, insufficient
free-stock rollback, scope denials, seven immutable physical movements, and
recovery after a deliberately discarded committed reply and owner restart.
Only opening stock is seeded; all run movements are written by Inventory.

The same consumer exercises the [v2 planning calls](crates/erp4us-manufacturing/README.md#planned-yield-and-gross-kg-input)
on a single-input definition: 70 KG → 100 KG, 71 KG → 101.5 KG, and a
0.125 KG frozen input step after the Article changes to 0.25 KG. It checks
multi-input rejection, invalid yields and targets, scope and grant denials,
overflow, and recovery after discarding a committed yield response. It
compares stored planning, actuals, balances and movement data to verify
that preview has no durable effects.

Use the whole-EA rehearsal commands above with that owner revision and run
`python -B tests/integration/measured_runs.py "$OWNER_CHECKOUT" "$(git rev-parse HEAD)"`.
Use `--consumer-build-only` to verify the SDK Git pin, original owner
lock digest and reconciled consumer lock without starting owners.

### Registry model capability status compatibility

The [health-only probe](tests/integration/workspace_model_health.py) exercises
`GET /v1/admin/workspace-model-health` against Registry built with its unchanged
lock from [Backend #326](https://github.com/erp4us-org/erp4us/pull/326),
merge `c6b990b2f03584eb44768d5e02ba85544cda3a9c`. Python checks the actual
responses and feeds the same bytes to Rust readers for the legacy and additive
shapes. The four legacy fields retain their meanings, including
`embedding: "disabled"` even when the new embedding capability is configured.
The cases distinguish AI off, unrouted capabilities, usable chat with a null
reason, and a valid embedding declaration with `adapter_unavailable`. An
invalid chat secret path yields the redacted `invalid_secret` category. The
owner's synthetic reader without `platform.health.read` receives an empty `403`.
A passive loopback socket detects any connection to the configured model or
business owners during the health check; no model or business owner is started.
`last_observation` is null before an attempt; the earlier NovaMotion rehearsal
separately checks the legacy runtime observation after a chat failure.

Registry's [draft HTTP description](https://github.com/erp4us-org/erp4us/blob/c6b990b2f03584eb44768d5e02ba85544cda3a9c/docs/development/workspace-intent-pilot.md#draft-internal-http-interface)
and [owner integration evidence](https://github.com/erp4us-org/erp4us/actions/runs/47894806234/job/146894539820)
remain the source. There is no owner-published portable OpenAPI or response
schema for this operation at that revision. A portable contract would need
Registry to publish the authorization and denial response, the additive
fields' requiredness and nullability, and the reason vocabulary and evolution
rules. This is compatibility evidence for the pinned pilot. It does not change
the adoption or alpha pins.

With the locked Rust toolchain, OpenSSL and the hash-checked JetStream Python
requirements installed, run against a clean Backend checkout at the merge:

```sh
python -B tests/integration/workspace_model_health.py /path/to/public/backend
```

### Procurement v1 command retry fixture

The same rehearsal workflow independently tests Procurement's
[`applySupplierConfirmation` HTTP command and state read](https://github.com/erp4us-org/erp4us/blob/66cff3b72df118dedb616662b14f30a237db1ac6/contracts/openapi/procurement-v1.yaml#L356-L419)
against [Backend #273](https://github.com/erp4us-org/erp4us/pull/273),
merged at `66cff3b72df118dedb616662b14f30a237db1ac6`.
The [standalone fixture](tests/contracts/supplier_confirmation_client.py)
validates the POST request, `201`/`200` results and GET state against the
SHA-256-verified OpenAPI from both that revision and the original SDK fixture
pin, `9ffac06ca50790e3a2464873dfccc564ce50099b`
([Backend #306](https://github.com/erp4us-org/erp4us/pull/306)). The
[Rust codec](crates/erp4us-messaging/examples/supplier_confirmation_codec.rs)
preserves the same bytes in UTC−10 and UTC+14 as the Python reader, which
parses calendar dates without a timezone, including a leap day. Byte parity is
evidence for these fixtures; JSON member order is not a requirement for callers.

The runner reuses the owner's issued-batch seed, synthetic identity policy,
HTTP routes and real MongoDB replica-set fixture. A loopback relay observes
the owner's `201` but closes the connection before the first caller can
receive it. Python then retries the Rust-encoded command using the same
`command_id`, body, actor, scope and line and receives `200` with the original
body, including its timestamp and revision. The test also checks:

- The same ID with different valid input, a fresh ID with a stale revision,
  and reuse by another authorized buyer in the same scope each return `409`.
- The other buyer is authorized to write a new revision in the original
  scope. Their attempts under a separately authorized organization or tenant
  return `404` for that line; selectors on their own grant no access (`403`
  for the original buyer).
- Neither failures nor retries advance the stored revision. After a later
  confirmation, retry still returns the earlier result with its original
  revision and leaves the current confirmation intact.
- The seed approves and issues two revisions of the same SKU. Only one has
  the buyer's request, and the complete issued and approved snapshots retain
  the original date, actor and source terms revision through both lines'
  confirmation writes. Reusing the same command ID across lines conflicts.
  The v1 state read returns `requested_delivery_date: null` for both lines,
  even after confirmation; a reader cannot infer the request or derive a
  delay from v1. The buyer request and its provenance are checked in storage
  because this reviewed v1 API does not expose them.

Procurement binds the ID to the verified tenant/organization and plan for
this operation, and checks actor, target and input on replay. The source does
not specify a retention window ([erp4us#65](https://github.com/erp4us-org/erp4us/issues/65)).
A timeout or missing reply alone does not establish whether a write committed.
This fixture deliberately loses an already committed response; it does not
establish outcomes after an arbitrary timeout, after receipt retention ends,
or for other commands. It exercises HTTP only; there is no NATS command,
new permission, or deployment in this proof.

Run with the native prerequisites above, on the disposable Docker runner:

```sh
# Install tests/contracts/requirements.txt first.
# Supply a local Backend Git checkout containing both exact merges above.
python -B tests/integration/procurement_retry.py /path/to/public/backend
```

The runner only instruments a temporary archive, uses the pinned Backend
lockfile and starts a dedicated loopback MongoDB container, which the owner
harness removes on exit.

### Procurement v2 delivery reliability evidence

The same runner tests the read-only `getPurchaseLineDeliveryReliabilityV2`
operation at the [Backend #334 merge](https://github.com/erp4us-org/erp4us/commit/7c48232ff91c481938a4bb060e7405a3a1769ad5).
It reuses the issued-batch and identity fixtures in a disposable archive, builds
with the owner's unchanged, SHA-256-verified lock, and calls the real routes
against MongoDB. Python validates the actual JSON responses against the exact
Procurement v2 OpenAPI and its v1 references after verifying both raw digests.
A separate Rust reader decodes the same bytes and preserves the evidence,
including explicit nulls. This is separate from the historical v1 retry check.

The dated line retains the approved buyer request, including the actor and
source terms revision, through all confirmation writes. Revision 1 remains the
original commitment; a later confirmation can move the date earlier, and a
third revision can restate it with its own command ID, recording buyer and UTC
recording time. The legacy line has a null request and no confirmations.
The read rejects caller-supplied cutoffs and POSTs; ungranted scope selections
get `403`, and separately granted foreign tenants and organizations get `404`
for the original tuple.

Assessment version 1 stays `unknown`: the receipt timeline at cutoff and the
business-date cutoff are unavailable. The issued quantity is the ordered
quantity. Neither reader derives actual accepted quantity or OTIF. This fixture
pin is independent of SDK adoption and Platform deployment.

```sh
# Use the same native and disposable Docker prerequisites as the v1 fixture.
python -B tests/integration/procurement_retry.py /path/to/public/backend --delivery-reliability
```

### Scoped purchase-line receipt and lifecycle evidence

The [pinned consumer check](tests/integration/purchase_line_evidence.py) uses
the [Backend #268 merge](https://github.com/erp4us-org/erp4us/commit/b39879fa43811dc67276e3491752617191713e6d)
for both opt-in reads. In a disposable archive with the original locked Cargo
Git dependencies, it captures Procurement's immutable issued line and its
synthetic closure from the owner HTTP fixture. Inventory's HTTP checkpoint
reads the same line against its own replica-set fixture. The loopback
receipt-source responder uses the issued tuple and checks the same synthetic
actor and scope. No owner response carries an actor field.

The [Python check](tests/contracts/purchase_line_evidence.py) validates the
captured responses against both pinned OpenAPI blobs and passes the same cases
to the independent Rust reader. Empty and uncommitted history both show `0`
at sequence `0`; the commit yields `8` at sequence `1` against `12` issued.
Missing or stale checkpoints and unknown completeness provide no quantity;
foreign tuples or actors and changes to issuance are rejected. The synthetic
attestation retains its source ID and fixture revision and is only shown inside
its validity window. Even with this attestation, the operational lifecycle and
outstanding quantity remain unavailable. Neither observation time establishes a
joint snapshot, and the fixture does not establish a deployed owner connection.

With the native Rust and Python contract prerequisites and a disposable Docker
daemon, run:

```sh
python -B tests/integration/purchase_line_evidence.py /path/to/public/backend
```

### Inventory receipt timing interoperability

The [receipt timing rehearsal](tests/integration/receipt_timing.py) uses the
[Backend #336 merge](https://github.com/erp4us-org/erp4us/commit/54223a353b719fd0934a66a3c5c0572265c4d7b4)
as an evidence pin. It verifies the owner OpenAPI, fixture source and original
`Cargo.lock` bytes, then instruments only test code in a disposable archive.
The owner's HTTP routes and MongoDB store run against isolated replica sets
and a loopback Procurement receipt-source fixture using the existing grants.
Independent Rust and Python readers consume the same unmodified HTTP response
bodies; Python also validates them against the pinned OpenAPI.

The rehearsal verifies 6 EA accepted Friday and 4 EA accepted Monday,
ERP posting later than physical acceptance, unchanged posting on normalized retry,
unknown effective times for legacy and omitted attestations, and invisible
prepared and uncommitted lots. At 50 lots the list reconciles to the checkpoint;
at 51 the owner returns the checkpoint with no partial list. A missing record
returns `503`; wrong tenant or organization returns `403`; a wrong issued line
returns `404`; an `as_of` query returns `400`. A complete observation describes
the committed records visible to that read. It does not establish historical
completeness, and the readers derive neither physical acceptance from posting
time nor an OTIF assessment.

With the native Rust and Python contract prerequisites, the pinned Backend
commit in a local Git repository and a disposable Docker daemon, run:

```sh
python -B tests/integration/receipt_timing.py /path/to/public/backend
```

### Joined Procurement v2.2 receipt timing interoperability

The [joined rehearsal](tests/integration/joined_receipt_timing.py) starts both
live owners, scoped MongoDB databases and JetStream using the locked
[Backend #338 merge](https://github.com/erp4us-org/erp4us/commit/6b364046920b13f52d7942573598829b6bd9b4dc).
It reuses the owner's synthetic NovaMotion fixture and grants. Python validates
the raw HTTP bodies against the SHA-256-verified Procurement v2.2, Procurement
v1 and Inventory OpenAPI documents. The Rust codecs decode those same bytes.
The historic Backend #334 v2.1 OpenAPI and reads before and after posting
verify that the commitment response retains its original shape.

The original Friday promise remains distinct from the latest Monday promise.
The first ERP posting is for four pieces physically accepted Monday; the
second is for six accepted Friday. Both are posted after Monday. Prepared lots
remain invisible, and a legacy lot exposes its ERP posting with null physical
acceptance. The disposable fixture expands the spindle order to check 50/51
genuine postings and simulates an invalid Inventory line head. Procurement
keeps commitments and returns null timing when Inventory evidence is denied,
invalid or over the limit. The historical assessment stays `unknown` even
when the observed posting snapshot is complete. These are evidence pins for
the opt-in route; there is no production cutoff or rollout decision.

With the native Rust and Python contract prerequisites, both Backend commits
in a local Git repository, and a disposable runner with its own Docker daemon:

```sh
# Keep the assigned disposable COMPOSE_PROJECT_NAME set.
python -B tests/integration/joined_receipt_timing.py /path/to/public/backend
```

### Synthetic line delivery assessment interchange

The [assessment fixture rehearsal](docs/compatibility/delivery-assessment-fixture.md)
regenerates the scoped explanations from the exact Backend #342 evaluator.
Independent Rust and Python readers check the original promise, physical
receipt and posting evidence, and explicit unknowns against reviewed test data.

### Synthetic job forecast interchange

The [forecast fixture check](tests/contracts/job_forecast_fixture.py) projects
the reviewed Backend #330 results into JSON and feeds an
[independent JavaScript reader](tests/contracts/job_forecast_reader.cjs).
It checks exact EUR cents, unchanged EAC when committed work is recognized,
and absence of totals when evidence is incomplete. See the
[test-only format and compatibility handoff](docs/compatibility/job-forecast-fixture.md)
for the pinned source, local command and owner decisions still open.

### Issued purchase commitment and unknown job cost inputs

The [owner assembly replay](tests/contracts/job_cost_owner_interchange.py) uses
the deterministic test from [Backend #340](https://github.com/erp4us-org/erp4us/pull/340)
at `7271b9d46e9e857fdbc84293a20a8932782f0750`, the same source as
[UI #112](https://github.com/erp4us-org/erp4us-ui/pull/112). It verifies the
source blobs before replaying the assembly in isolation. An independent Rust
reader checks the exact tenant, organization, Sales and Procurement line
references, revisions, issuance time, inclusive `as_of` and fixture observation
`known_at`. It accepts one issued line of 12 EA at EUR 361.20 gross. The
assembly explicitly lists baseline, comparable plan, recognized actuals,
open commitments, rates and quotes, and uncommitted remaining estimates as
unresolved, along with remaining cost, completion cost and both variances.

The reader rejects altered evidence, missing unknowns, duplicate JSON members
and added cost totals. This is separate from the synthetic forecast calculation
above. It replays test data without live owner calls or authorization; the
[Backend proof](https://github.com/erp4us-org/erp4us/blob/7271b9d46e9e857fdbc84293a20a8932782f0750/docs/development/job-cost-owner-evidence.md)
covers the authorized read separately. Local issuance alone establishes no
financial open balance, and the fixture's observation time is no proof of
historical availability.

```sh
# Supply a local Backend Git repository containing the pinned commit and blobs.
python3 -B tests/contracts/job_cost_owner_interchange.py --backend-root /path/to/public/backend
```

### Synthetic shared-capacity explanation interchange

The [capacity fixture rehearsal](docs/compatibility/shared-capacity-fixture.md)
regenerates UI #108's test projection from the exact Backend #332 evaluator.
Independent Rust and Python readers check the same bytes and reject malformed
or inconsistent evidence. This proof covers the pinned fixture only.

### Supplier-price preview compatibility fixture

The [shared HTTP fixture](contracts/examples/supplier-price-preview.json) models
the read-only Master Data preview merged in [Backend #308](https://github.com/erp4us-org/erp4us/pull/308)
at `5d5e6da6b279a0f1139c7a63ed7f67a5575ab375`. Its synthetic exchanges cover
both scope headers, supplier selection, source rows, typed outcomes and
verbatim decimal strings. A matched Article has mapping provenance and reports
`currentPriceUnknown`.

Rust decodes the responses into test-only types. Python independently checks
the request, scope headers and response against the pinned owner OpenAPI and
its referenced schemas. It verifies the SHA-256 of each raw Git blob before
parsing. Run from the SDK root with the Python contract requirements installed
and a local Backend checkout (Git 2.45 or newer) containing the pinned commit
and blobs:

```sh
cargo test --locked -p erp4us-messaging --test supplier_price_preview
python -B tests/contracts/test_supplier_price_preview.py --owner-root /path/to/public/backend -v
```

The fixture establishes compatibility with this schema and contains no apply
path. Runtime evidence comes separately from the green
[Backend Compose job](https://github.com/erp4us-org/erp4us/actions/runs/47784662389/job/146513233744)
on the PR head, whose Git tree is identical to the pinned merge. The owner's
smoke test checks the scoped read grant, foreign-scope denial, unchanged Article
and catalogue lookups and unchanged collection counts (including the outbox).
The SDK fixture does not start the owner or prove those runtime properties.

### Scoped NovaMotion Article catalog compatibility fixture

The [shared HTTP fixture](contracts/examples/article-catalog.json) covers the
read-only `GET /v1/articles` from [Backend #299](https://github.com/erp4us-org/erp4us/pull/299),
merged at `26ceefa8b4737e98f85460d075726a2fb4912149`. Both scope headers select
the same tenant and organization for the list and the existing UUID detail
route. The examples combine a case-sensitive `sku_prefix` with exact `name`
matching, walk ascending binary SKU order using `next_after` as the exclusive
`after` position, and distinguish an empty `200` with a null position from a
`503` problem. Pages are live reads and provide no total count.

Rust decodes the exchanges into test-only types. Python independently checks
the parameters and bodies against the Master Data OpenAPI and referenced
schemas, and checks Article identities against the NovaMotion seed. It verifies
raw SHA-256 digests of the schema, OpenAPI and seed Git blobs before parsing.
With the Python contract requirements installed and a local Backend Git
repository containing the pinned commit and blobs, run:

```sh
cargo test --locked -p erp4us-messaging --test article_catalog
python -B tests/contracts/test_article_catalog.py --owner-root /path/to/public/backend -v
```

Separately, the [green Backend Compose job](https://github.com/erp4us-org/erp4us/actions/runs/47752119434/job/146408108493)
ran [`preview_catalog.py`](https://github.com/erp4us-org/erp4us/blob/26ceefa8b4737e98f85460d075726a2fb4912149/tests/integration/preview_catalog.py)
on head `5e7791a0f8d0ac0dcd3aa30987e41eb7f6e9bf3f`, whose Git tree equals the
pinned merge. It exercised the real read grant, foreign-scope isolation,
filtered pages, stable detail IDs on seed replay, and the persistence failure
and recovery path. The SDK fixture uses synthetic exchanges and makes no live
owner call.

### Role-scoped platform observation compatibility fixture

The [synthetic exchanges](contracts/examples/platform-observation.json) use the
Backend Diagnostics contracts from the exact Backend pin in reviewed
[Platform #11](https://github.com/erp4us-org/erp4us-platform/pull/11):
[`diagnostics-v1.yaml`](https://github.com/erp4us-org/erp4us/blob/1c05ca999d63525412cbae7235f829e21c14c5ac/contracts/openapi/diagnostics-v1.yaml)
and [`diagnostics-runtime-preview-v1.yaml`](https://github.com/erp4us-org/erp4us/blob/1c05ca999d63525412cbae7235f829e21c14c5ac/contracts/openapi/diagnostics-runtime-preview-v1.yaml).
Python checks the raw Git blob digests before validating the responses against
the owner's OpenAPI. Rust checks the same observations and exercises SDK
identity authorization with synthetic verified tokens: a tenant admin can
authorize only in the granted tenant and organization, and each Platform
reader can use only its explicit health, runtime or logs permission.

Health and heartbeat do not establish container state. The runtime sample
distinguishes running, exited and absent in a completed scan; stale and
unavailable evidence carry no current services. Unknown runtime state is
rejected. The log sample preserves an explicit gap and an opaque cursor; both
readers reject oversized pages and injected raw log or token fields. The
SDK fixture does not mint real grants or run a collector. The
[pinned live rehearsal](https://github.com/erp4us-org/erp4us-platform/actions/runs/47418376464)
at `d12c726eaa52a227258f5f5d4cefbfff2a7a656e` supplies separate evidence for
stop/recovery, foreign project exclusion, selector and cursor denial, and
canary redaction through the artifact, API and browser. The preview scope is
one disposable Compose project; these contracts expose no container
image/version or deployment metadata.

```sh
cargo test --locked -p erp4us-identity platform_observation
python -B tests/contracts/test_platform_observation.py --owner-root /path/to/public/backend -v
```

### Configured Diagnostics Git consumer

The [standalone Git-pinned client rehearsal](tests/integration/diagnostics_client.py)
uses merged Backend #619 (`bd097bb415b6e44165221bdb46ba24018afc2d5d`) with its
original lock and verifies the raw v1 and v2 OpenAPI digests. The same check
exercises signed synthetic operators, disposable JetStream and MongoDB,
independent v1 preview coverage, grant denials and recovery. V2 uses the
exact Platform #244 collector with synthetic Engine replies to produce the
artifact read by the real owner. The Rust client checks two replicas, stale
or unavailable evidence, catalog-ID joins, independent release records,
event page limits, actor and service cursor binding and generation gaps.
Loopback replies also check HTTP body ceilings. This fixture exercises
collector projection and real owner ingestion, not live Engine sampling or
the production mount overlay.

From a clean owner checkout at that pin, with the assigned disposable
`COMPOSE_PROJECT_NAME` and the SDK Git revision accessible to Cargo:

```sh
export CARGO_TARGET_DIR="$TMPDIR/diagnostics-target"
cargo build --manifest-path "$OWNER_CHECKOUT/Cargo.toml" --locked -p diagnostics
collector_revision=61e6cb544c684e6495cf882ace62f1bdb948a0ac
curl -fsSL "https://raw.githubusercontent.com/erp4us-org/erp4us-platform/$collector_revision/scripts/observe-preview-runtime.py" \
  -o "$TMPDIR/observe-preview-runtime.py"
python3 -B tests/integration/diagnostics_client.py "$OWNER_CHECKOUT" "$(git rev-parse HEAD)" \
  --collector "$TMPDIR/observe-preview-runtime.py"
```

The harness verifies the collector digest before loading it. The standalone
consumer's reconciled lock must match the declared SDK revision and the pinned
owner's registry package set. `--consumer-build-only` checks the pins, lock and
executable's service metadata (including unknown inputs) without Compose or
the collector argument. The full harness tears down its Compose volumes.

The [Stage 01 scoped owner-read experiment](docs/compatibility/scoped-owner-read-delegation.md)
uses synthetic proofs to evaluate caller-to-Procurement delegation for a
single Inventory allocation read.

### Scoped administration restart preview compatibility fixture

The [synthetic exchanges](contracts/examples/service-restart-preview.json) use
the [Diagnostics OpenAPI](https://github.com/erp4us-org/erp4us/blob/49e501b426ec3da8ec6fb10c2880eee34583045d/contracts/openapi/diagnostics-restart-preview-v1.yaml)
from Backend [#321](https://github.com/erp4us-org/erp4us/pull/321). This internal
contract requires the explicit `platform.service.restart` grant and targets one
configured deployment and `manufacturing`. It accepts no tenant, organization,
or query selectors. Clients return only the original preview ID, exact target
and `confirm_restart: true`; the owner binds the verified actor and the original
revision and state. The [owner runbook](https://github.com/erp4us-org/erp4us/blob/49e501b426ec3da8ec6fb10c2880eee34583045d/docs/development/diagnostics-restart-preview.md)
specifies 60 seconds to confirm and same-confirmation receipt replay for up to
five minutes from issuance within the same Diagnostics process.

Rust round-trips the bodies as test-only types; Python checks the same bodies
against the raw, SHA-256-verified OpenAPI blob. The fixtures distinguish a
bodyless grant denial from target denial, `preview_gone` for unknown, other-actor
or expired previews, `state_changed` for stale snapshots, and `host_unavailable`
before dispatch versus `recovery_required` when host state needs reconciliation.
A `null` fixture body represents an empty HTTP body. The replay examples
preserve the original terminal outcome, including `recovery_required`.
They exercise representation, not authorization, timing, dispatch counts or
persistence. After uncertainty, keep the original preview ID for reconciliation;
a fresh preview is not a retry.

```sh
cargo test --locked -p erp4us-messaging --test service_restart_preview
python -B tests/contracts/test_service_restart_preview.py --owner-root /path/to/public/backend -v
```

The [typed Platform adapter](https://github.com/erp4us-org/erp4us-platform/blob/4c07e9d44a9a5426033329b92a3ba1653fa13172/crates/erpctl/src/compose/restart_agent.rs)
and [local protocol](https://github.com/erp4us-org/erp4us-platform/blob/4c07e9d44a9a5426033329b92a3ba1653fa13172/docs/development/diagnostics-restart-agent.md)
at [Platform #93](https://github.com/erp4us-org/erp4us-platform/pull/93) use the
same target, snapshot and preview shapes. The private socket receives the
verified actor and original preview from Diagnostics. Platform owns durable
host receipts and operator reconciliation; the HTTP contract has no progress
stream or recovery command. Joint runtime evidence remains with
[Backend #324](https://github.com/erp4us-org/erp4us/pull/324).

**Remaining operator contract gaps.** The pinned
[Platform erpctl guide](https://github.com/erp4us-org/erp4us-platform/blob/b76f30ef7e0c3471f6bf3d18d3347df9ba03fec7/docs/development/erpctl.md)
documents local development-project restart and a typed, offline
`update plan-component` result. The plan hash is not an authorization; the
owner already tests plan generation and stale-plan rejection. The reviewed
contracts still do not cover selective download/install with exact-plan
confirmation and durable progress/recovery, or demo reset with deployment
ownership and admission checks. Those typed requests, outcomes and dedicated
grants remain with the owners in
[erp4us#154](https://github.com/erp4us-org/erp4us/issues/154),
[Platform #68](https://github.com/erp4us-org/erp4us-platform/issues/68) and
[erp4us#153](https://github.com/erp4us-org/erp4us/issues/153).

## ERP4US ecosystem

- [ERP4US](https://github.com/erp4us-org/erp4us): business services, architecture and requirements.
- [ERP4US UI](https://github.com/erp4us-org/erp4us-ui): Angular workspace and browser tests.
- [ERP4US Platform](https://github.com/erp4us-org/erp4us-platform): public orchestration and lifecycle tooling.
- [Project website](https://erp4us.org) · [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [Apache-2.0 license](LICENSE).

The permanent backend Cargo Git adoption was merged in [erp4us#207](https://github.com/erp4us-org/erp4us/pull/207) at `47be8c3f2b0eb49f306c38bb58d650018e98c6ca` after successful [candidate CI](https://github.com/erp4us-org/erp4us/actions/runs/47283955431). The newer identity revision was adopted in [erp4us#211](https://github.com/erp4us-org/erp4us/pull/211), with successful [backend main CI](https://github.com/erp4us-org/erp4us/actions/runs/47334721031); the subsequent [backend main CI after #212](https://github.com/erp4us-org/erp4us/actions/runs/47344582122/attempts/2) also passed. The SDK's separate pinned consumer rehearsal passed on the adopted SDK main revision against the previous backend baseline ([run](https://github.com/erp4us-org/erp4us-sdk/actions/runs/47328722483)). Full artifact-only Platform installation and coordinated cutover remain separate acceptance steps. The original source paths remain until the coordinated cutover. No crates.io publication is planned for this migration.
