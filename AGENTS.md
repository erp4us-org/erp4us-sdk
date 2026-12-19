# Working in erp4us-sdk

Shared **technical** Rust libraries for the erp4us services: identity (token verification),
messaging, notifications, owner HTTP helpers, object storage, service runtime, exact values
and letter layout.
Business rules and business data models belong to the owning service in
[erp4us](https://github.com/erp4us-org/erp4us), not here. See the
[project rules](https://github.com/erp4us-org/erp4us/blob/main/AGENTS.md).

- Typed errors, no panics outside tests, no `unsafe`.
- Keep the NATS envelope schema in `contracts/schemas` and its bundle in sync
  (`python3 contracts/verify_nats_bundle.py`).
- Breaking API changes: bump the pinned revision in the backend in the same change set.

## Checks

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

Do not add process documents, evidence files or run logs to the repository.

## Product principles

[Manifest](https://github.com/erp4us-org/.github/blob/main/MANIFESTO.md) · [Vision](https://github.com/erp4us-org/.github/blob/main/VISION.md) · [English manifesto](https://github.com/erp4us-org/.github/blob/main/MANIFESTO.en.md) · [English vision](https://github.com/erp4us-org/.github/blob/main/VISION.en.md)

Before adding a shared abstraction, identify the duplicated technical work it removes for callers. Keep business decisions in the owning service.
