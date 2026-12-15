# erp4us SDK

Shared Rust libraries for the [erp4us](https://github.com/erp4us-org/erp4us) services.

## Crates

| Crate | Purpose |
|---|---|
| `erp4us-identity` | Verify OAuth access tokens (RS256, JWKS), derive tenant/organization scope |
| `erp4us-messaging` | NATS client, versioned subjects, the shared message envelope and the JetStream consumer loop |
| `erp4us-owner-http` | Scoped HTTP helpers for calls between services |
| `erp4us-service-runtime` | Service bootstrap, health endpoints, `GET /v1/version`, graceful shutdown, tracing |
| `erp4us-s3` | Private S3-compatible object storage transport |
| `erp4us-values` | Exact quantities, money and unit prices |
| `erp4us-letter` | The A4 business letter layout of printed documents (letterhead, address window, footer) as PDF |
| `erp4us-notifications` | Scoped user notifications any service raises over JetStream, and the Registry inbox they land in |

Clients for individual business services live next to their service in the
[erp4us](https://github.com/erp4us-org/erp4us) repository (for example `services/sales/client`).

The authoritative NATS envelope schema is `contracts/schemas/nats-envelope-v1.json`.

## Use

Services depend on the SDK by Git revision:

```toml
erp4us-messaging = { git = "https://github.com/erp4us-org/erp4us-sdk", rev = "<commit>" }
```

To update, change the revision for all SDK crates in the backend `Cargo.toml` together and run
`cargo update -p <crate>` so `Cargo.lock` follows.

## Develop

```sh
cargo test --workspace --locked
```

Tests that need a real NATS broker are behind feature flags; see the crate's `Cargo.toml`.
Licensed under [Apache-2.0](LICENSE).
