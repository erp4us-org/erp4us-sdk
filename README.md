# ERP4US SDK

Part of [erp4us#190](https://github.com/erp4us-org/erp4us/issues/190). The initial extraction was merged in [SDK #5](https://github.com/erp4us-org/erp4us-sdk/pull/5) and originated from source commit `dcb9bb8963594d25c5d6794d4a40a416c2d07c89`, not a released SDK. Original Git history and retained source snapshots remain in the main repository until a coordinated cutover. The pinned SDK is now the source of the backend's technical crate dependencies.

## Repository responsibilities

- `crates/erp4us-messaging`: technical NATS client, subject routing, versions and envelope.
- `crates/erp4us-identity`: technical authentication/identity utilities used by Rust services.
- `third-party/nkeys-compat`: existing workspace dependency patch; retain until upstream compatibility is reviewed.
- `contracts/schemas/nats-envelope-v1.json`: shared protocol schema candidate.
- Article schema and example are copied only to preserve the existing wire compatibility test. Master Data owns the business payload; no independent schema authority is declared yet.
- `erpctl`, business services and domain-specific OpenAPI remain outside this SDK snapshot.

The Cargo workspace is reduced to the two technical crates. The standalone Cargo.lock was reconciled from the upstream seed and committed at `18fcce207f12edd6476cec3e107fb0c1234e1b68`; [SDK CI](https://github.com/erp4us-org/erp4us-sdk/actions/runs/47063579887) passed the committed-lock gate. Keep `publish = false`; no package publishing or official releases. See the [messaging crate guide](crates/erp4us-messaging/README.md).

Protocol major in the NATS subject prefix, schema major at the suffix, complete versions in headers and explicit supported ranges remain unchanged. Standalone CI includes an isolated broker lane and language-neutral schema checks. Do not remove upstream copies until the final coordinated cutover is verified. The technical identity subset of upstream PR #176 was integrated in [SDK #8](https://github.com/erp4us-org/erp4us-sdk/pull/8); remaining domain and UI/Platform integration work is coordinated in #190. Upstream dependency-resolution PR #10 still requires separate disposition.

## Versioning and consumer migration

- Each Rust crate has its own package version (currently `0.1.0`); the NATS protocol major, payload schema major and producer service version are separate compatibility dimensions. A crate version does not imply a protocol or domain schema upgrade.
- The envelope is the shared technical contract; the Article schema and example are compatibility fixtures, not a transfer of domain ownership. Non-Rust consumers can apply the [envelope compatibility cases](contracts/examples/nats/article-registered-envelope-compatibility.json) to the named `base` example for a reader that supports exactly `1.0.0` on both wire axes. Each case starts from the base, optionally replaces the transport `subject`, and overlays top-level `envelope` fields and exact-name `headers` (`null` removes a header). Preserve differently cased header names as separate entries when building the message. `expected` describes the reader outcome; JSON Schema validation covers only the envelope shape.
- The [offline Python reader](tests/contracts/article_reader.py) takes the transport subject, a list of header name/value pairs (including repeated entries), and UTF-8 envelope bytes. It uses the shared schema for shape, then checks the Article Registered route, tenant and version mapping, exact wire-version support, and header consistency, including the JetStream message ID. The [reader tests](tests/contracts/test_article_reader.py) assert the canonical message and all eight shared outcomes. This example leaves the domain payload opaque and shows offline wire compatibility only; live broker behavior has its own integration gate, and non-Rust service registration remains open in [erp4us#20](https://github.com/erp4us-org/erp4us/issues/20).
- The backend uses both crates as Cargo Git dependencies pinned to `22a40011935fa0e6d8b0c04d86812ad3db9c18ae` with a committed lockfile. Evaluate any new immutable SDK revision in a disposable downstream workspace before changing the pin; do not use a floating branch or invent a published package.
- Cargo patches are applied by the consuming workspace root. The existing `third-party/nkeys-compat` patch must be available and reconciled with the consumer's lockfile before switching to an external SDK revision. A passing standalone SDK lock does not prove consumer resolution.
- The identity subset of [#176](https://github.com/erp4us-org/erp4us/pull/176) has landed in SDK #8 and is consumed by backend #211. Reconcile remaining upstream dependency changes in [#10](https://github.com/erp4us-org/erp4us/pull/10) before cutover. Verify owner service builds and the public platform's real NATS integration using the exact candidate revision. Preserve historical fixtures, source paths and rollback to the original workspace until that evidence is accepted.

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
```

CI verifies Cargo metadata, the committed standalone lock, Rust checks and the independent language-neutral contract lane. A lock change requires a reviewed dependency update; never accept an implicit change. No crate is published. The broker binds a random loopback port and is removed on exit; this is a real broker test, not the full platform security or delivery suite.

## Pinned downstream rehearsal (candidate)

The independent `Pinned SDK consumer rehearsal` workflow uses the public backend revision `9a7e749c228590bae37ab8afb0f98bc30fe5b87c` and the exact immutable SDK PR head SHA (or pushed main SHA). It archives the exact backend into a temporary directory, substitutes only the two technical workspace dependencies with immutable Git revisions, retains the consuming root's nkeys patch, rejects unrelated lock package/source/checksum drift, and checks that both Sales and Inventory resolve both SDK crates before running their locked default tests. The original checkout and both committed locks are unchanged. The SDK candidate is selected by GitHub's immutable event SHA; the public backend revision remains a reviewed fixed baseline. After the default tests, the workflow invokes the same pinned backend's `tests/integration/joined_dispatch.py` inside the disposable workspace, exercising the exact Sales → Inventory → Sales tests against isolated MongoDB replica-set databases and a scoped JetStream broker that restarts between stages. The test verifies cross-owner database denial and durable dispatch delivery; dependency resolution and unrelated lock inventory are rechecked after the proof. A successful candidate run establishes compatibility with this backend baseline only, not a new protocol change, artifact-qualified Platform installation, or release. The linked contract evolution and Platform runtime rehearsal remain separate acceptance criteria of erp4us#190.

## ERP4US ecosystem

- [ERP4US](https://github.com/erp4us-org/erp4us): business services, architecture and requirements.
- [ERP4US UI](https://github.com/erp4us-org/erp4us-ui): Angular workspace and browser tests.
- [ERP4US Platform](https://github.com/erp4us-org/erp4us-platform): public orchestration and lifecycle tooling.
- [Project website](https://erp4us.org) · [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [Apache-2.0 license](LICENSE).

The permanent backend Cargo Git adoption was merged in [erp4us#207](https://github.com/erp4us-org/erp4us/pull/207) at `47be8c3f2b0eb49f306c38bb58d650018e98c6ca` after successful [candidate CI](https://github.com/erp4us-org/erp4us/actions/runs/47283955431). The newer identity revision was adopted in [erp4us#211](https://github.com/erp4us-org/erp4us/pull/211), with successful [backend main CI](https://github.com/erp4us-org/erp4us/actions/runs/47334721031); the subsequent [backend main CI after #212](https://github.com/erp4us-org/erp4us/actions/runs/47344582122/attempts/2) also passed. The SDK's separate pinned consumer rehearsal passed on the adopted SDK main revision ([run](https://github.com/erp4us-org/erp4us-sdk/actions/runs/47328722483)); its backend baseline is still the older immutable revision documented above. Full artifact-only Platform installation and coordinated cutover remain separate acceptance steps. The original source paths remain until the coordinated cutover. No crates.io publication is planned for this migration.
