# ERP4US SDK — migration staging

Part of [erp4us#190](https://github.com/erp4us-org/erp4us/issues/190). This draft is a snapshot from source commit `dcb9bb8963594d25c5d6794d4a40a416c2d07c89`, not a released SDK. Original Git history and authoritative paths remain in the main repository until a coordinated cutover.

## Candidate boundaries

- `crates/erp4us-messaging`: technical NATS client, subject routing, versions and envelope.
- `crates/erp4us-identity`: technical authentication/identity utilities used by Rust services.
- `third-party/nkeys-compat`: existing workspace dependency patch; retain until upstream compatibility is reviewed.
- `contracts/schemas/nats-envelope-v1.json`: shared protocol schema candidate.
- Article schema and example are copied only to preserve the existing wire compatibility test. Master Data owns the business payload; no independent schema authority is declared yet.
- `erpctl`, business services and domain-specific OpenAPI remain outside this SDK snapshot.

The Cargo workspace is reduced to the two technical crates. Cargo.lock is an exact upstream resolution seed, not yet a validated standalone lock; reconcile it and test with --locked before merge. The copied crate README still contains monorepo links; update them after the exact snapshot is recorded. Keep publish=false; no package publishing or official releases.

Protocol major in the NATS subject prefix, schema major at the suffix, complete versions in headers and explicit supported ranges remain unchanged. Preserve upstream tests and add an isolated broker lane and language-neutral schema checks. Do not remove upstream copies or repoint consumers until the SDK version, lock, DCO and gates are verified. Upstream PR #176 touches identity and #10 changes dependency resolution; synchronize their reviewed results.

## Standalone checks (migration candidate)

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
sh tests/integration/messaging.sh
python -m pip install -r tests/contracts/requirements.txt
python tests/contracts/check.py
```

During lock reconciliation, CI runs Cargo metadata against the upstream lock seed, uploads the candidate lock for review, then runs locked checks. The job fails if Cargo changes the committed lock; a reviewed follow-up commit must contain the reconciled lock before the gate is green. No crate is published. The broker binds a random loopback port and is removed on exit; this is a real broker test, not the full platform security or delivery suite.
