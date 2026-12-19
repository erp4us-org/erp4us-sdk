# NABS SDK

Shared Rust libraries for building and extending the [Not Another Business System (NABS)](https://github.com/erp4us-org/erp4us) services.

The [crates](crates/) cover identity, messaging, notifications, HTTP, service startup,
object storage, exact values and business letters. Service clients and business rules
live with the [owning services](https://github.com/erp4us-org/erp4us/tree/main/services).

See the [wire schemas](contracts/schemas/), [examples](contracts/examples/) and
[project architecture](https://github.com/erp4us-org/erp4us/blob/main/docs/architecture.md).

## Use

Services depend on the SDK by Git revision:

```toml
nabs-messaging = { git = "https://github.com/erp4us-org/erp4us-sdk", rev = "<commit>" }
```

To update, change the revision for all SDK crates in the backend `Cargo.toml` together and run
`cargo update -p <crate>` so `Cargo.lock` follows.

## Develop

```sh
cargo build --workspace --locked
cargo test --workspace --locked
cargo doc --workspace --no-deps --locked
```

See [checks](AGENTS.md#checks) and the [broker integration examples](tests/integration/).
Licensed under [Apache-2.0](LICENSE).
