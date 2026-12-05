# ERP4US SDK

Part of [erp4us#190](https://github.com/erp4us-org/erp4us/issues/190). The initial extraction was merged in [SDK #5](https://github.com/erp4us-org/erp4us-sdk/pull/5) and originated from source commit `dcb9bb8963594d25c5d6794d4a40a416c2d07c89`, not a released SDK. Original Git history and retained source snapshots remain in the main repository until a coordinated cutover. The pinned SDK is now the source of the backend's technical crate dependencies.

## Repository responsibilities

- `crates/erp4us-messaging`: technical NATS client, subject routing, versions and envelope.
- `crates/erp4us-identity`: technical authentication/identity utilities used by Rust services.
- `third-party/nkeys-compat`: existing workspace dependency patch; retain until upstream compatibility is reviewed.
- `contracts/schemas/nats-envelope-v1.json`: standalone copy of the shared protocol schema pending the authority handoff described under [contract ownership](#contract-ownership).
- The Article schema and example are compatibility fixtures for the Master Data contract.
- `erpctl`, business services and domain-specific OpenAPI remain outside this SDK snapshot.

The Cargo workspace is reduced to the two technical crates. The standalone Cargo.lock was reconciled from the upstream seed and committed at `18fcce207f12edd6476cec3e107fb0c1234e1b68`; [SDK CI](https://github.com/erp4us-org/erp4us-sdk/actions/runs/47063579887) passed the committed-lock gate. Keep `publish = false`; no package publishing or official releases. See the [messaging crate guide](crates/erp4us-messaging/README.md).

Protocol major in the NATS subject prefix, schema major at the suffix, complete versions in headers and explicit supported ranges remain unchanged. Standalone CI includes an isolated broker lane and language-neutral schema checks. See the [reconciliation and rollback record](docs/migration/sdk-reconciliation.md) for the reviewed lockfiles, upstream PRs and exact Platform pins.

## Contract ownership

- **Shared protocol:** During the development migration, use the backend [NATS wire specification](https://github.com/erp4us-org/erp4us/blob/main/docs/specifications/nats-messaging.md) and its [referenced envelope schema](https://github.com/erp4us-org/erp4us/blob/main/contracts/schemas/nats-envelope-v1.json). Backend schemas resolve their envelope references within the local contract bundle. The [SDK copy](contracts/schemas/nats-envelope-v1.json) keeps standalone validation offline. [erp4us#190](https://github.com/erp4us-org/erp4us/issues/190) assigns shared protocol schemas to the SDK; SDK and backend maintainers still need to accept the reference switch together before treating the SDK copy as authoritative.
- **Business payloads:** The producing service owns its schema. The [Master Data manifest](https://github.com/erp4us-org/erp4us/blob/main/contracts/manifests/master-data-v1.json) identifies the [Article Registered v1 contract](https://github.com/erp4us-org/erp4us/blob/main/contracts/schemas/nats-article-registered-v1.json); the [SDK schema](contracts/schemas/nats-article-registered-v1.json) and [example](contracts/examples/nats/article-registered-v1.json) are pinned compatibility fixtures. Sales owns [Order Confirmed v1](https://github.com/erp4us-org/erp4us/blob/main/contracts/schemas/nats-sales-order-confirmed-v1.json), which Inventory consumes; Inventory owns its [dispatch stock-posted event](https://github.com/erp4us-org/erp4us/blob/main/contracts/schemas/nats-inventory-dispatch-stock-posted-v1.json), which Sales consumes. Review shared envelope changes with both providers and consumers; keep business schemas in their owner repository.

## Versioning and consumer migration

- Each Rust crate has its own package version (currently `0.1.0`); the NATS protocol major, payload schema major and producer service version are separate compatibility dimensions. A crate version does not imply a protocol or domain schema upgrade.
- The envelope is the shared technical contract; the Article schema and example are compatibility fixtures, not a transfer of domain ownership. The [envelope compatibility cases](contracts/examples/nats/article-registered-envelope-compatibility.json) start from the named `base`, optionally replace the transport `subject`, and overlay top-level `envelope` fields and exact-name `headers` (`null` removes a header). Apply `removeEnvelopeFields` after the overlay. When provided, serialize `prependEnvelopeMembers` before the other members of the same JSON object so both occurrences of a repeated name reach the reader. Preserve differently cased header names as separate entries. `expected` describes the reader outcome; `schemaErrorPaths` records expected shape errors in the object before any wire-only prefix is inserted.
- The [offline Python reader](tests/contracts/article_reader.py) and Rust wire tests exercise the same cases with exact `1.0.0` support on both wire axes. The cases cover scope, actor and header consistency, rejection of duplicate known envelope metadata, and JetStream deduplication IDs for normal delivery and replay. The Python example leaves owner payload validation to the owner. The [live Python example](tests/contracts/article_jetstream.py) publishes the canonical Article fixture through `nats-py` and passes the received subject, headers and body to the same reader. It checks broker redelivery after a missed ACK and rejection of mismatched tenant scope and unsupported protocol and schema versions before any simulated business effect.
- The backend uses both crates as Cargo Git dependencies pinned to `22a40011935fa0e6d8b0c04d86812ad3db9c18ae` with a committed lockfile. Evaluate any new immutable SDK revision in a disposable downstream workspace before changing the pin; do not use a floating branch or invent a published package.
- Cargo patches are applied by the consuming workspace root. The existing `third-party/nkeys-compat` patch must be available and reconciled with the consumer's lockfile before switching to an external SDK revision. A passing standalone SDK lock does not prove consumer resolution.
- Verify owner service builds and the public Platform's real NATS integration using the exact candidate revision. Preserve historical fixtures and source paths until that evidence and the rollback are accepted under [erp4us#190](https://github.com/erp4us-org/erp4us/issues/190).

## Standalone development and checks

Clone this public repository and use the Rust toolchain declared in `rust-toolchain.toml`, Python and Docker for the isolated integration test.

```sh
git clone https://github.com/erp4us-org/erp4us-sdk.git
cd erp4us-sdk
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
sh tests/integration/messaging.sh
python -m pip install -r tests/contracts/requirements.txt
python tests/contracts/check.py
python -B tests/contracts/test_article_reader.py -v
python -m pip install --require-hashes -r tests/contracts/requirements-jetstream.txt
sh tests/integration/messaging.sh python -B tests/contracts/article_jetstream.py -v
python -B tests/integration/test_consumer.py -v
```

CI verifies Cargo metadata, the committed standalone lock, Rust checks and the independent language-neutral contract lane. A lock change requires a reviewed dependency update; never accept an implicit change. No crate is published. The broker binds a random loopback port and is removed on exit; this is a real broker test, not the full platform security or delivery suite.

The Python example uses one durable pull consumer with explicit acknowledgements and at most two deliveries. It confirms ACK after applying the simulated effect or recognizing its duplicate, and sends TERM for permanently invalid messages after recording the stream sequence and rejection reason in memory. Deduplication is keyed by tenant, organization and message ID in a single test process; it does not survive restart or prove exactly-once processing. This test exercises the headers exposed by the native client for these fixtures; the offline cases separately exercise repeated header entries. Manifest registration, operator activation/deactivation and platform authorization remain open in [erp4us#20](https://github.com/erp4us-org/erp4us/issues/20).

## Pinned downstream rehearsal (candidate)

The independent `Pinned SDK consumer rehearsal` workflow uses the public backend revision [`e1fb71341c6a00cd9951e82f03364633de3108c0`](https://github.com/erp4us-org/erp4us/actions/runs/47499616518) and the exact SDK PR head SHA (or pushed main SHA). It archives that backend commit into a temporary directory and replaces only the two existing workspace SDK `rev` values. It retains the consuming root's nkeys patch, checks the original Git pins against the committed backend lock, and rejects unrelated lock drift during reconciliation. Both Sales and Inventory must directly resolve both SDK crates from the exact candidate Git source before their locked default tests run. The rehearsal verifies that the original backend checkout and SDK lock are unchanged.

Before Cargo or runtime checks, the rehearsal compares the SDK's shared envelope schema and the two Master Data Article Registered v1 compatibility fixtures (schema and example) byte for byte with Git blobs from that same backend revision. It fails on missing files or any byte difference, including formatting. SDK-only reader cases have no upstream counterpart. The comparison provides evidence for the coordinated handoff while preserving the [current ownership](#contract-ownership).

Run just the comparison offline with Python and Git 2.45 or newer. Supply a full backend commit SHA whose commit and fixture blobs are already in the local repository. The command reads the current SDK files and the pinned backend blobs, irrespective of the backend's checked-out files. It exits nonzero if the pin or any fixture is unavailable; it never fetches or updates either repository.

```sh
python tests/integration/consumer.py /path/to/public/backend \
  e1fb71341c6a00cd9951e82f03364633de3108c0 --fixtures-only
```

The workflow then runs the pinned backend's `tests/integration/joined_dispatch.py` in the same disposable workspace. It exercises Sales → Inventory → Sales using isolated MongoDB replica-set databases and a scoped JetStream broker that restarts between stages. The test verifies cross-owner database denial and durable dispatch delivery. Locked resolution is rechecked after the proof, and the reconciled lock must remain unchanged throughout the tests. The synthetic guard tests in the checks above run without network access or Docker. The full rehearsal requires Docker and a public SDK commit:

```sh
# Set SDK_REVISION to the full 40-character SHA of the public SDK candidate.
python tests/integration/consumer.py /path/to/clean/public/backend \
  e1fb71341c6a00cd9951e82f03364633de3108c0 "$SDK_REVISION"
```

Passing establishes compatibility with this backend baseline. Linked contract evolution and artifact-qualified Platform installation remain separate acceptance criteria of [erp4us#190](https://github.com/erp4us-org/erp4us/issues/190).

## ERP4US ecosystem

- [ERP4US](https://github.com/erp4us-org/erp4us): business services, architecture and requirements.
- [ERP4US UI](https://github.com/erp4us-org/erp4us-ui): Angular workspace and browser tests.
- [ERP4US Platform](https://github.com/erp4us-org/erp4us-platform): public orchestration and lifecycle tooling.
- [Project website](https://erp4us.org) · [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [Apache-2.0 license](LICENSE).

The permanent backend Cargo Git adoption was merged in [erp4us#207](https://github.com/erp4us-org/erp4us/pull/207) at `47be8c3f2b0eb49f306c38bb58d650018e98c6ca` after successful [candidate CI](https://github.com/erp4us-org/erp4us/actions/runs/47283955431). The newer identity revision was adopted in [erp4us#211](https://github.com/erp4us-org/erp4us/pull/211), with successful [backend main CI](https://github.com/erp4us-org/erp4us/actions/runs/47334721031); the subsequent [backend main CI after #212](https://github.com/erp4us-org/erp4us/actions/runs/47344582122/attempts/2) also passed. The SDK's separate pinned consumer rehearsal passed on the adopted SDK main revision against the previous backend baseline ([run](https://github.com/erp4us-org/erp4us-sdk/actions/runs/47328722483)). Full artifact-only Platform installation and coordinated cutover remain separate acceptance steps. The original source paths remain until the coordinated cutover. No crates.io publication is planned for this migration.
