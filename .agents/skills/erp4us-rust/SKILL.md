---
name: erp4us-rust
description: Implement or review Rust crate, Cargo workspace, domain values, errors and async changes in erp4us.
---

Required reading: [Rust](https://github.com/erp4us-org/erp4us/blob/main/docs/engineering/rust.md) and [examples](https://github.com/erp4us-org/erp4us/blob/main/docs/engineering/references.md#rust).

1. Inspect the closest crate, existing types, lint inheritance and dependency definitions.
2. Represent outcomes explicitly, map errors at the boundary, and find timeout/cancellation/retry paths.
3. Run the SDK Rust checks documented in README and the candidate CI workflow, plus any feature-specific checks.

Do not panic on external errors, use binary floating point for authoritative money, or suppress a lint across a crate.

**Done:** positive and negative invariants are tested, and the chosen toolchain and feature checks are recorded.
