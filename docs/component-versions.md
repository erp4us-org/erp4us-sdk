# SDK component versions

This repository applies the [maintainer decision in erp4us#617](https://github.com/erp4us-org/erp4us/issues/617). Each SDK crate has its own `0.x.y` SemVer in its `Cargo.toml`. A component version, product release, REST OpenAPI version, NATS protocol version, NATS payload schema version, exact Git commit and OCI digest answer different questions. A bump here does not change a wire version or identify what is installed, compatible or available for deployment.

- Bump affected crates at completion of a coherent functional package: **patch** for compatible fixes; **minor** for new capabilities or an explicitly approved and documented pre-1.0 incompatible change. Wire compatibility rules still apply. Documentation-only changes and intermediate commits do not require a separate bump.
- In the functional PR update matching workspace/member requirements and `Cargo.lock` together. Add a short note below identifying the component, behavior and migration. Keep `publish = false`; these are Git-pinned development packages.
- For a Rust consumer, select one reviewed full SDK commit for related crates. Update each crate's own version requirement where needed and review the consumer's reconciled lock. Keep existing Git revisions and workspace patches for unrelated dependency families.

## Inventory and change notes

The verified baseline is SDK `78d1b24bee40897ab8081a8bdbe1fa01bfaae966` (#213 merge). The inventory records versions actually declared there and the changes in SDK #214.

| SDK crate | Baseline | After #214 |
|---|---|---|
| `erp4us-article-catalog` | `0.1.0` | `0.1.0` |
| `erp4us-diagnostics` | `0.1.0` | `0.3.0` |
| `erp4us-documents` | `0.1.0` | `0.1.0` |
| `erp4us-identity` | `0.1.0` | `0.1.0` |
| `erp4us-manufacturing` | `0.1.0` | `0.1.0` |
| `erp4us-messaging` | `0.1.0` | `0.1.0` |
| `erp4us-notifications` | `0.1.0` | `0.1.0` |
| `erp4us-owner-http` | `0.1.0` | `0.1.0` |
| `erp4us-partner-catalog` | `0.1.0` | `0.1.0` |
| `erp4us-procurement` | `0.1.0` | `0.1.0` |
| `erp4us-registry-models` | `0.1.0` | `0.1.0` |
| `erp4us-s3` | `0.1.0` | `0.1.0` |
| `erp4us-sales` | `0.1.0` | `0.1.0` |
| `erp4us-service-runtime` | `0.1.0` | `0.2.0` |
| `erp4us-warehouse` | `0.1.0` | `0.1.0` |
| `erp4us-workspace-session` | `0.1.0` | `0.1.0` |

`third-party/nkeys-compat` remains the excluded `nkeys` `0.4.5` patch, outside the SDK component inventory.

- **Diagnostics `0.2.0`** adds the configured service catalog and allowlisted MongoDB metadata reads against Backend #614. The actual `0.1.0` baseline already contained NATS/JetStream observations and opt-in restart preview/confirmation; those APIs and their owner contracts carry forward.
- **Diagnostics `0.3.0`** adds configured runtime inventory and structured events against Backend #619's independent v2 contract. The v1 clients and grants are unchanged. Consumers opting into v2 update the exact Git pin and the Diagnostics requirement to `0.3.0`, then reconcile and verify their lock.
- **Service runtime `0.2.0`** adds opt-in service identity, build metadata and per-service SDK dependency provenance. The actual `0.1.0` baseline already contained config, lifecycle, MongoDB readiness and telemetry primitives; existing entry points carry forward.

### Documents `0.2.0` (SDK #216)

The `0.1.0` baseline gains [HTTP v1 metadata, link, category and audit
operations plus a reference owner adapter](../crates/erp4us-documents/README.md).
Existing upload, read and download entry points carry forward. Consumers
adopting the new API select the reviewed full SDK Git SHA, update the Documents
requirement to `0.2.0`, and reconcile and verify the consumer lock.
`erp4us-owner-http` and `erp4us-s3` remain at `0.1.0`; there is no wire or
stored-data migration. Roll back the Documents requirement, pin, lock and call
sites together.

### Documents `0.3.0` (SDK #220)

The existing HTTP v1 client adds `MediaType::Eml` and `MediaType::Msg` for the
[bounded native mail support](../crates/erp4us-documents/README.md#native-mail-evidence)
merged in [Backend #622](https://github.com/erp4us-org/erp4us/pull/622).
Consumers selecting a reviewed full SDK Git SHA update the Documents requirement
to `0.3.0` and reconcile the lock; exhaustive Rust matches on `MediaType`
need the two new arms. Enable these types and commercial references only where
the corresponding owner support is configured. The HTTP API version, existing
file types and storage format carry forward; `erp4us-owner-http` and
`erp4us-s3` remain at `0.1.0`. Older SDK clients cannot decode the new media
values. When rolling back a reader, account for any already-released mail in
its read paths.

### Documents `0.4.0` and Procurement `0.2.0` (SDK #222)

Backend [#624](https://github.com/erp4us-org/erp4us/pull/624) adds the
[immutable EML evidence read](../crates/erp4us-documents/README.md#native-mail-evidence)
and optional provenance on the existing
[Procurement confirmation](../crates/erp4us-procurement/README.md#review-and-confirm-a-supplier-date).
Both SDK changes are additive. Keep the existing read and manual paths.
Consumers opting in update both affected version requirements as applicable
and use the same reviewed SDK Git SHA for all related dependencies. Reconcile
and verify the consumer lock; the SDK rehearsal uses the owner's existing
unmodified dependency pins. No storage migration is needed. Roll back the
call sites, manifest and lock together.

## Consumer pin migration for #214

1. Select the reviewed full SDK Git SHA from #214. Replace `rev` and change `version = "0.1.0"` to `version = "0.2.0"` for any migrated `erp4us-service-runtime` or `erp4us-diagnostics` dependency. The old `0.1.0` requirement excludes `0.2.0`. In Backend at [#614's merge](https://github.com/erp4us-org/erp4us/blob/09284b41193b62644dc779cad5e708720a845708/Cargo.toml), this includes the workspace service-runtime declaration when adopting metadata; retain `mongo` and `json-tracing` and enable `metadata` only in adopting services. For a first producer, Master Data can expose the [private version header](../crates/erp4us-service-runtime/README.md#service-identity-and-build-provenance) on its existing `/health/ready` response.
2. To consume the new catalogs, add `erp4us-diagnostics` at the new pin with `hyper-transport` and use its re-exported `Peer`. If separately declaring `erp4us-owner-http` and passing its types to Diagnostics, use the same SDK revision for it; its version requirement is still `0.1.0`. Reuse the [owner's exact routes and grants](../crates/erp4us-diagnostics/README.md#service-catalog-and-mongodb-metadata).
3. Reconcile with `cargo metadata --format-version 1` in a disposable consumer checkout. Review `Cargo.lock` and check `cargo metadata --locked --format-version 1` for the expected versions and full source revisions. Run the affected owner's locked build and authorization/readiness tests. For a service build, generate its [SDK provenance](../crates/erp4us-service-runtime/README.md#service-identity-and-build-provenance) from this consumer lock using its own target and feature selection.
4. Roll back by restoring the prior manifest, lock and consumer wiring together. There is no stored-data or protocol migration.
