# erp4us SDK

Shared Rust libraries for the [erp4us](https://github.com/erp4us-org/erp4us) services.

## Crates

| Crate | Purpose |
|---|---|
| `erp4us-identity` | Verify OAuth access tokens (RS256, JWKS), derive tenant/organization scope |
| `erp4us-messaging` | NATS client, versioned subjects and the shared message envelope |
| `erp4us-owner-http` | Scoped HTTP helpers for calls between services |
| `erp4us-service-runtime` | Service bootstrap, health endpoints, graceful shutdown, tracing |
| `erp4us-s3` | Private S3-compatible object storage transport |
| `erp4us-notifications` | Publish scoped user notifications |
| `erp4us-workspace-session` | Read the verified workspace session |
| `erp4us-article-catalog`, `erp4us-partner-catalog`, `erp4us-sales`, `erp4us-procurement`, `erp4us-warehouse`, `erp4us-manufacturing`, `erp4us-documents`, `erp4us-diagnostics`, `erp4us-registry-models` | HTTP clients for individual services. These are business clients and are planned to move to their owning services. |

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
