# Python Article observer

This example supports the independent service journey in
[erp4us#20](https://github.com/erp4us-org/erp4us/issues/20). It consumes Master
Data's Article Registered event using the SDK's existing independent reader.

Run it only with synthetic data on an isolated broker. The
[current Registry](#registry-admission-rehearsal) permits scoped discovery
but refuses external runtime access. Cached historical plans must never be
used to configure the observer or broker.

## Run

From the SDK root with Python 3.13:

```sh
scratch=$(mktemp -d)
python3 -m venv "$scratch/venv"
"$scratch/venv/bin/python" -m pip --cache-dir "$scratch/pip-cache" install -r tests/contracts/requirements.txt
"$scratch/venv/bin/python" -m pip --cache-dir "$scratch/pip-cache" install --require-hashes -r tests/contracts/requirements-jetstream.txt
```

Give the process these environment variables from your disposable broker setup:

| Variable | Value |
| --- | --- |
| `NATS_URL` | `nats://127.0.0.1:<port>` for the isolated local broker |
| `NATS_USER`, `NATS_PASSWORD` | Credentials for the restricted observer identity |
| `ARTICLE_TENANT_ID`, `ARTICLE_ORGANIZATION_ID` | One assigned tenant and organization (non-nil canonical UUIDs) |
| `ARTICLE_STREAM`, `ARTICLE_DURABLE` | Names of the existing stream and durable consumer |
| `ARTICLE_HEALTH_PORT` | Optional loopback HTTP port, defaults to `8080` |

Provision the stream and durable separately with the operator identity. The
durable must be a pull consumer with the exact tenant-specific Article
Registered subject, explicit ACK, `max_deliver=2`, `max_ack_pending=1`, and an
ACK wait of 2–30 seconds without a backoff override. Grant the observer
publication only to that consumer's `INFO`, `MSG.NEXT` and ACK subjects and
subscription only to `_INBOX.article-observer.>`. Only a trusted Master Data
publisher should have the Article subject's publish grant. The
[test setup](../../tests/integration/article_observer.py) shows provisioning
and fixture publication using Python; its
[broker config](../../tests/integration/article_observer.conf) shows the
restricted runtime role.

Start the service independently of the test code:

```sh
PYTHONPATH="$PWD/tests/contracts:$PWD/examples/article-observer" \
  "$scratch/venv/bin/python" -PB examples/article-observer/service.py
```

For the same entry point in a non-root container on a disposable Linux Docker
runner, use host networking so both the broker and health bind stay on loopback:

```sh
docker build --file examples/article-observer/Dockerfile --tag sdk-article-observer .
docker run --rm --network host --read-only --cap-drop ALL --security-opt no-new-privileges \
  --env NATS_URL --env NATS_USER --env NATS_PASSWORD \
  --env ARTICLE_TENANT_ID --env ARTICLE_ORGANIZATION_ID --env ARTICLE_STREAM --env ARTICLE_DURABLE \
  --env ARTICLE_HEALTH_PORT sdk-article-observer
```

`GET /health/live` returns an empty 200 while the endpoint is serving.
`GET /health/ready` returns an empty 200 after binding the verified consumer
and 503 while starting or stopping. Readiness is local to this process.
The observer exits on broker or ACK failure. SIGTERM or SIGINT clears
readiness, completes at most the current pull/delivery and closes the
connection, leaving the durable in place for a later process.

The local observation is a log line with a broker sequence and a fixed
outcome; no payload, identifiers from the envelope or login details are
logged. The observer retains the most recent 128 new scoped message IDs
(FIFO) in memory. It confirms ACK after observation or recognizing a repeat;
permanently invalid deliveries record the sequence and reason before TERM.
This sample quarantine is a log line. The payload stays opaque and there are
no business writes, persistent inbox, automatic retries or exactly-once
guarantees. IDs can be observed again after eviction or restart.

## Smoke check

From the SDK root with the venv above and an isolated Docker daemon:

```sh
(
  set -eu
  export NATS_TEST_CONFIG="$PWD/tests/integration/article_observer.conf"
  export ARTICLE_OBSERVER_TEST_PASSWORD="observer-$("$scratch/venv/bin/python" -c 'import secrets; print(secrets.token_hex(24))')"
  export ARTICLE_OBSERVER_TEST_ADMIN_PASSWORD="admin-$("$scratch/venv/bin/python" -c 'import secrets; print(secrets.token_hex(24))')"
  sh tests/integration/messaging.sh "$scratch/venv/bin/python" -B tests/integration/article_observer.py -v
  docker build --file examples/article-observer/Dockerfile --tag sdk-article-observer .
  ARTICLE_OBSERVER_TEST_IMAGE=sdk-article-observer \
    sh tests/integration/messaging.sh "$scratch/venv/bin/python" -B tests/integration/article_observer.py -v
)
```

Without Docker, start a disposable native JetStream 2.12.15 server bound to
`127.0.0.1` with `-c "$NATS_TEST_CONFIG"`, the two generated fixture passwords
in its environment and a fresh temporary store directory. Run the same
Python test with `NATS_TEST_URL` set to that server's explicit loopback port.
The test starts the observer as an OS process by default; `ARTICLE_OBSERVER_TEST_IMAGE`
selects the container. Both paths use the same test for scoped permissions,
delivery, ACK/TERM, deduplication, health, log redaction and shutdown. The
lifecycle test cuts the running observer's broker connection while JetStream
and its durable remain available to the test provisioner. Readiness becomes
unavailable (503 or a closed listener) and the observer exits with a redacted
failure diagnostic. A fresh process rejects a changed consumer filter. After
the test provisioner restores the filter in place, invalid credentials still
fail; a fresh observer with the assigned identity confirms the pending
in-scope event without replaying the previously acknowledged event or
consuming the foreign-tenant event. This is connection-loss and restart
evidence; it does not exercise operator activation or revocation.

## Manifest handoff

The [example manifest](../../contracts/examples/article-observer/manifest.json)
declares two local [health operations](../../contracts/examples/article-observer/health.openapi.json),
no business capabilities or entities, and one JetStream `consume` entry for
`v1.business.{tenantId}.master-data.event.article.registered.v1`. Delivery is
at least once. The entry supports exactly `1.0.0` on each wire version axis,
independently of the manifest's `1.0-draft` protocol version.

The [bundle index](../../contracts/examples/article-observer/bundle-v1.json)
pins the exact backend commit
[`54c17254677c7159e20c502fc682baeb0cc23194`](https://github.com/erp4us-org/erp4us/commit/54c17254677c7159e20c502fc682baeb0cc23194)
and SHA-256 of every member's raw bytes. The local validation schema is a
byte-for-byte copy of the backend's
[`contracts/schemas/service-manifest-v1.json`](https://github.com/erp4us-org/erp4us/blob/54c17254677c7159e20c502fc682baeb0cc23194/contracts/schemas/service-manifest-v1.json).
The Article schema, envelope schema and example match their corresponding
paths under `contracts/` at that same revision. Master Data owns the Article
contract; the SDK owns the shared envelope. No wire contract has changed and
there is no consumer migration.

The bundle ID is `sha256:2a1d0ad7b8ab85dd26e00d6f8123eedf2fedf7f39501bc9f2298a64be491e65f`:
SHA-256 of the raw `bundle-v1.json` bytes, including whitespace and the final
newline. The digest covers all members through the index and is independent of
archive metadata. A digest establishes byte identity when compared with a
separately reviewed value; it does not authenticate a publisher.

With the venv from [Run](#run), verify and export from the SDK root. `HEAD`
must be the reviewed SDK commit containing this version of the bundle.

```sh
reviewed_digest=2a1d0ad7b8ab85dd26e00d6f8123eedf2fedf7f39501bc9f2298a64be491e65f
git archive --format=tar --output="$scratch/article-observer-bundle.tar" HEAD:contracts \
  examples/article-observer examples/nats/article-registered-v1.json \
  schemas/nats-article-registered-v1.json schemas/nats-envelope-v1.json
mkdir "$scratch/observer-bundle"
tar -xf "$scratch/article-observer-bundle.tar" -C "$scratch/observer-bundle"
"$scratch/venv/bin/python" -B contracts/verify_observer_bundle.py \
  --root "$scratch/observer-bundle" --expected-digest "$reviewed_digest"
```

Verification performs no network lookup. Article references resolve against
their containing document within the listed bundle files, including the
envelope's local JSON Pointers. The verifier rejects missing files, digest
mismatches, symlinks, external or escaping paths and unresolved references.
The health OpenAPI uses inline definitions. The observer process does not load
the bundle or fetch any contract at runtime.

For operator registration under the
[draft protocol](https://github.com/erp4us-org/erp4us/blob/54c17254677c7159e20c502fc682baeb0cc23194/docs/specifications/business-service-protocol.md#service-manifests),
review the referenced contracts and compatibility, authenticate the publisher
and deployment identity independently, then bind the reviewed bundle digest
to those identities. `Unverified SDK example` is descriptive publisher text.
Capability and messaging declarations describe discovery and required access.
The Registry currently refuses external Article observer access: the tenant
subject cannot isolate organizations, and the observer checks the envelope
only after delivery. External access requires a separately reviewed,
organization-isolated boundary. The package confers no authority.
Backend/Platform integration remains tracked in
[erp4us#20](https://github.com/erp4us-org/erp4us/issues/20).

### Registry admission rehearsal

The backend's [Registry API (v1.2 draft)](https://github.com/erp4us-org/erp4us/blob/42515aebf0340fcb82fe6ffdd97f45065f973ada/contracts/openapi/registry-observer-v1.yaml)
accepts the raw index and all six indexed documents as verbatim UTF-8 strings.
`publisherId` and `bundleSha256` come from the separate host approval;
tenant and organization are request headers that must match the verified
operator's grant and the approval. The manifest's publisher text and the
Article example's event scope do not supply those values.

With the Python environment above (including the hash-checked JetStream
requirements), Git 2.45+, OpenSSL, Docker on a disposable runner and the pinned
Rust toolchain, run from the SDK root against a local backend Git repository
containing the reviewed [Backend #315 merge](https://github.com/erp4us-org/erp4us/commit/9f5b2d998fab0195d781b595b658fe0c8d885f8e)
`9f5b2d998fab0195d781b595b658fe0c8d885f8e` after [passing PR CI](https://github.com/erp4us-org/erp4us/actions/runs/47812884204).
The prior admission baseline was [Backend #285](https://github.com/erp4us-org/erp4us/commit/ad87e6ab8928bdbbcbaf1bb5d4d8771f4192c643)
with [passing PR CI](https://github.com/erp4us-org/erp4us/actions/runs/47681083128),
the same tree as merge `42515aebf0340fcb82fe6ffdd97f45065f973ada`, and lock
blob `460ac881676a2e646efa6a210a96679edb9400df`.
Fetch the full commit tree and blobs before running; the rehearsal reads
local Git objects only.

```sh
"$scratch/venv/bin/python" -B tests/integration/observer_admission.py /path/to/public/backend \
  --bundle-root "$scratch/observer-bundle"
```

Omit `--bundle-root` to use the SDK checkout's `contracts/` directly. The
rehearsal builds only Registry from a temporary archive with the backend's
unmodified `Cargo.lock` (Git blob `17f7c90a462ea086d5088c0b669773edb39caa09`).
It compares the raw SDK index and all six documents with the owner's pinned
submission and validates requests and replies against the owner's OpenAPI.
The [hosted consumer check](../../.github/workflows/consumer-rehearsal.yml)
runs the same command and shares the job's disposable Cargo target directory
with the existing consumer build.

The test uses the owner's synthetic identity and authenticated MongoDB replica
set on loopback. Registry restarts preserve the immutable publisher, digest and
manifest and the current desired phase and revision. Exact replay returns the
same record; a different approved publisher cannot replace it. Wrong identity
or scope, tampered bytes (even if rehashed), and stale revisions are rejected.
Active intent makes metadata discoverable to the approved scope after
restart. Its management response contains
`runtimeBlocker: "organization_isolation_unavailable"` and omits `grantPlan`.
The historical offline checker rejects that response. Registered and
inactive records have neither field, and deactivation hides discovery.
Observed state remains `unknown` throughout. The rehearsal starts no
observer or broker and applies no grants. Never use a cached #281 plan for
runtime activation or broker ACLs.

Without Docker, set `OBSERVER_TEST_MONGO_URI` to a fresh authenticated
loopback replica set on `127.0.0.1`, with a disposable user that has `readWrite`
on the `registry` database. Provision and remove that fixture separately.

### Historical grant-plan fixture check (offline only)

The [backend #281 merge](https://github.com/erp4us-org/erp4us/pull/281)
`76cd182b8c3c2760bdacae6dc863237ba7b89e9e` is retained as a historical
synthetic fixture (lock Git blob `2f923e096576b3711e45fc341544a3b1159b357c`).
With that revision available locally, use `--historical-fixture` to save a
test snapshot of its full active management response. The rehearsal
subsequently deactivates discovery. Use the publisher ID and scope from
the fixture's separate synthetic approval:

```sh
"$scratch/venv/bin/python" -B tests/integration/observer_admission.py /path/to/public/backend \
  --historical-fixture --active-record-output "$scratch/historical-registry-active.json"

"$scratch/venv/bin/python" -B examples/article-observer/verify_grant_plan.py \
  "$scratch/historical-registry-active.json" \
  --publisher synthetic:sdk-publisher \
  --tenant ddcae139-c1e8-47d2-8b48-349cb6f30ce5 \
  --organization 3e793fb5-75a7-45f6-8f66-45a58fcec674
```

By default the command uses the checkout's `contracts/`; pass `--bundle-root`
for the exported bundle. Only the offline contract requirements are needed.
The check pins the reviewed raw bundle index digest, verifies the indexed
files and compares the full manifest and provenance. It then checks the exact
tenant filter, stream, tenant/organization-derived durable, INFO/pull/ACK
publishes and observer reply inbox. A bare `grantPlan`, discovery metadata,
a blocked management response, or a blocked response mixed with a cached plan
is rejected. Missing, duplicate or unsupported members and mismatches exit
nonzero. Success reports historical fixture consistency without emitting any
runtime settings. It cannot authenticate the snapshot or establish freshness,
broker state, or authority. Keep external access disabled even if a legacy
snapshot passes. See the [owner's isolation evidence](https://github.com/erp4us-org/erp4us/blob/42515aebf0340fcb82fe6ffdd97f45065f973ada/docs/development/observer-registry.md#external-article-event-access-is-blocked).
