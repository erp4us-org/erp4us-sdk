# SDK reconciliation checkpoint

Evidence for [SDK #2](https://github.com/erp4us-org/erp4us-sdk/issues/2) and the approved development migration in [erp4us#190](https://github.com/erp4us-org/erp4us/issues/190).

## Envelope authority and Platform proof

[Platform #49](https://github.com/erp4us-org/erp4us-platform/pull/49) merged at `17363e45745cf8280e61075c3cdbc98062ae2f52`. The [live workflow](https://github.com/erp4us-org/erp4us-platform/actions/runs/47627887373) passed runtime rehearsal, material allocation, operator entry and reset/reseed on exact head `54e6c15086e9dc78f3d55b42094de605cabdd0c5`. The merged [runtime source pins](https://github.com/erp4us-org/erp4us-platform/blob/17363e45745cf8280e61075c3cdbc98062ae2f52/scripts/rehearsal/runtime.sh) retain backend `b183cd2e4f2720eb3c0814f41673559cf382c0f2` and UI `f0108974f3401772a74ef856d13709f4f22994d2`. That backend's `Cargo.lock` blob `e9a8046aab5492c7cfc3882aebf5ae83e9b60c9a` resolves both SDK crates (`0.1.0`) to `4a70a6cd851de3d85a718b986c188ae4adea794f`. The offline backend envelope mirror has the same Git blob (`02e5c4ee0d7b4eaa268fc389caeb99a13fe05141`) as the pinned SDK schema.

This completes the Platform source proof for the development handoff. The SDK maintains the shared envelope; only the backend's Master Data service owns the Article schema and example. The SDK's Article files remain pinned compatibility fixtures. The authority change only updates SDK metadata and guidance; the Platform run used the existing immutable SDK pin, and neither wire bytes nor dependency pins change here.

For Platform source rollback, restore the reviewed [Platform #46](https://github.com/erp4us-org/erp4us-platform/pull/46) pin set together and rerun its live gates. For a separate backend bundle rollback, restore the matching reference, vendored bytes and gate with the previous Cargo pins and lock as described below. An authority rollback requires coordination with the same owners. Original source and history remain in place; publication and artifact-only cutover are separate.

## Backend bundle adoption (SDK #31)

[Backend #264](https://github.com/erp4us-org/erp4us/pull/264) merged at `bf54de9724fe8b9afa5de935b0672f3b5a6a01d7` (committed `Cargo.lock` blob `e9a8046aab5492c7cfc3882aebf5ae83e9b60c9a`), pinning both SDK crates to `4a70a6cd851de3d85a718b986c188ae4adea794f`. The rehearsal uses that backend tree, substitutes the exact SDK candidate in the disposable manifest and lock, and runs the adopted envelope gate before the locked Sales/Inventory tests and joined dispatch. The gate must reject a missing or whitespace-drifted vendored envelope and pass again after restoration. The SDK envelope and Article schema/example match the adoption merge and the manifest's historical Article source `e1fb71341c6a00cd9951e82f03364633de3108c0` byte for byte.

The last verified pre-adoption rehearsal paired backend `535330d3ff58f33c57086cbb0df6690dd6618727` (lock blob `429f15302005ba55217a35df62b6ac0351748c22`) with SDK #30 merge `6980e933c39b218314532a5109b0625f47d9232f` ([passing run](https://github.com/erp4us-org/erp4us-sdk/actions/runs/47593621610)). To reproduce that fallback, use the rehearsal at that SDK revision with its backend pin; the older backend does not have the adopted gate. A backend adoption rollback is separate: in a reviewed backend PR, restore both Cargo pins to `22a40011935fa0e6d8b0c04d86812ad3db9c18ae` and restore the matching lock, envelope/reference and old gate together, as recorded in #264.

The disposable rehearsal does not change the backend's committed Cargo pins; the exact published source proof is recorded above.

## Consumer rehearsal baseline (SDK #29)

The rehearsal targets backend [`535330d3ff58f33c57086cbb0df6690dd6618727`](https://github.com/erp4us-org/erp4us/commit/535330d3ff58f33c57086cbb0df6690dd6618727). Its committed `Cargo.lock` blob is `429f15302005ba55217a35df62b6ac0351748c22`. Its root manifest and lock pin both SDK crates (`0.1.0`) to `22a40011935fa0e6d8b0c04d86812ad3db9c18ae`, and the root retains the `third-party/nkeys-compat` patch. The disposable rehearsal substitutes the exact SDK head and checks locked metadata, runs the Sales and Inventory tests and the backend's joined dispatch proof with a JetStream restart, then rechecks the lock and resolution.

The envelope and both Master Data Article Registered files match the SDK fixtures byte for byte at the new baseline and at the manifest's recorded Article source, `e1fb71341c6a00cd9951e82f03364633de3108c0`. The [envelope authority handoff](https://github.com/erp4us-org/erp4us/issues/263) and Platform acceptance remain separate.

The previous verified pair is backend `e1fb71341c6a00cd9951e82f03364633de3108c0` (committed `Cargo.lock` blob `d3550eb824837747ce760b506849d74332c58c68`) and SDK `4a70a6cd851de3d85a718b986c188ae4adea794f` ([passing rehearsal](https://github.com/erp4us-org/erp4us-sdk/actions/runs/47587596744)). If the new combination fails, keep or restore that backend pin in `.github/workflows/consumer-rehearsal.yml` and rerun the same gates. Use the exact previous pair to reproduce the known-good result; a run against a newer SDK head is a fresh compatibility check. Discard the disposable candidate workspace and lock.

## Ownership handoff evidence (SDK #27)

The backend [NATS wire specification](https://github.com/erp4us-org/erp4us/blob/84e961df58de69b873a94ce130df63568457efd0/docs/specifications/nats-messaging.md) still links the local envelope; owner schemas still use relative `$ref`s. The [Master Data manifest](https://github.com/erp4us-org/erp4us/blob/84e961df58de69b873a94ce130df63568457efd0/contracts/manifests/master-data-v1.json) references the Article Registered schema. The backend remains authoritative for the shared envelope until the paired backend PR is accepted; Master Data continues to own the Article schema and example.

| Compared revision | Exact commit | Committed `Cargo.lock` blob |
| --- | --- | --- |
| SDK main (assignment base) | `24a494a5e222a8e4315286be8749aaa553ff7788` | `ffdfc36adfc091e7799bc612ec2fffada7e61d5b` |
| Backend main | `84e961df58de69b873a94ce130df63568457efd0` | `429f15302005ba55217a35df62b6ac0351748c22` |
| Platform's runtime backend pin | `7b3542da1d2e4398f72553a64c78e19e5a080a42` | `429f15302005ba55217a35df62b6ac0351748c22` |
| SDK consumer rehearsal baseline and Article fixture source | `e1fb71341c6a00cd9951e82f03364633de3108c0` | `d3550eb824837747ce760b506849d74332c58c68` |

All four revisions contain these identical Git blobs, and the offline fixture comparison passed against the three backend commits:

| Path | Git blob |
| --- | --- |
| `contracts/schemas/nats-envelope-v1.json` | `02e5c4ee0d7b4eaa268fc389caeb99a13fe05141` |
| `contracts/schemas/nats-article-registered-v1.json` | `388912c00c2c0fd9292ffcecbc9d6db9ed6892ab` |
| `contracts/examples/nats/article-registered-v1.json` | `353fb04f6bcc1c8ff92740c2ed39d1912fb42fdf` |

Sales and Inventory declare both technical crates as workspace dependencies on backend main and at the Platform pin. All three backend revisions declare and lock `erp4us-identity` and `erp4us-messaging` `0.1.0` to `git+https://github.com/erp4us-org/erp4us-sdk?rev=22a40011935fa0e6d8b0c04d86812ad3db9c18ae#22a40011935fa0e6d8b0c04d86812ad3db9c18ae`. The consumer root still patches `nkeys` via `third-party/nkeys-compat`. These are committed pin and lock comparisons; the SDK CI rehearsal separately substitutes the exact PR head.

The [Platform main runtime script](https://github.com/erp4us-org/erp4us-platform/blob/131140413d274ebc655a93cb729061c746a80ca4/scripts/rehearsal/runtime.sh) at `131140413d274ebc655a93cb729061c746a80ca4` (script blob `4576286b642a2efb800c210e2069009ac71f39f9`) pins the backend above and UI `27371f5a45aebc9d4c5ad3c9ba711f34f2977ffc`. The [Platform #42 source rehearsal](https://github.com/erp4us-org/erp4us-platform/actions/runs/47578188495/job/145856399305) is prior evidence for that source-built combination.

- **Backend [#10](https://github.com/erp4us-org/erp4us/pull/10) remains open and unmerged.** Head `f2bda9445fb28d2f2145750079582db738af2d02` has lock blob `64f52583c05b1a5b7c9905ea9d8db108c9659f92`: its local SDK paths and `serde{,_core,_derive}` `1.0.229` / `serde_derive` on syn `3.0.10` differ from the actual backend pins and the compared SDK/backend locks (`1.0.228`, derive on syn `2.0.119`). A dependency upgrade needs a separate coordinated change.
- **Backend [#176](https://github.com/erp4us-org/erp4us/pull/176#issuecomment-7444895090) was closed as superseded, without merging.** Its head `be9cfb3d7ce32b6ccb18d192a5350d3be92255da` matches backend main's Diagnostics OpenAPI (`ae390cfb6bb0696a340d74a48411614f696bfba2`) and `services/diagnostics/src/preview.rs` (`d26c38e7d23bb9a63a32e40d39f15d9d0895b4f8`). The legacy identity file blob `bc9eb450ec96f2d12438d844928de9c7f03b851a` differs from the active SDK blob `0f6cab5909485c09c4b0384711d7b153cd4a1f95` (same at the locked SDK pin and SDK main); both implement `platform_actor` with the same grant check, adopted via SDK #8 and backend #211. The UI decoder blob `51ea037b0296a6c784a71ac789a02b470fde9708` matches at the Platform UI pin and UI main `638f627a5962d5b9f5fb283cac48538750c72e1f`; Platform's host observer matches blob `6d1cb894e382341435954c0a06368faa22a42d34`. The split implementations and historical attribution remain in their respective repositories.

### Verify and adopt the envelope bundle

The [bundle manifest](../../contracts/nats-envelope-bundle-v1.json) versions the inventory independently of the NATS protocol and schema versions. SHA-256 covers raw file bytes. The SDK verifier checks the bundle and optionally compares the backend's vendored envelope against the same digest. The separate [fixture comparison](../../README.md#pinned-downstream-rehearsal-candidate) checks the Article files against their declared upstream Git commit; the local digest check alone does not establish provenance.

For the paired backend PR, record a full, reviewed `SDK_REVISION` whose commit is available locally in `SDK_GIT`. From the backend root, verify the existing vendored file using the manifest and verifier from that immutable SDK revision:

```sh
(
  set -eu
  test "$(git -C "$SDK_GIT" rev-parse --verify "${SDK_REVISION}^{commit}")" = "$SDK_REVISION"
  bundle=$(mktemp -d)
  trap 'rm -rf "$bundle"' EXIT
  git -C "$SDK_GIT" archive -o "$bundle/sdk.tar" "$SDK_REVISION" contracts
  tar -xf "$bundle/sdk.tar" -C "$bundle"
  python3 -B "$bundle/contracts/verify_nats_bundle.py" \
    --vendored-envelope contracts/schemas/nats-envelope-v1.json
)
```

In that PR, retain the vendored envelope path so local `$ref`s still resolve offline; take its bytes from the verified SDK archive if an update is needed. Make the backend contract gate fail on a missing or changed vendored file and point the specification at the immutable SDK source. Run the backend contract gate and locked Sales/Inventory tests, then prove the reviewed combination at the Platform's exact pins. Record the reference switch with the SDK, backend and affected owners in [erp4us#190](https://github.com/erp4us-org/erp4us/issues/190) before changing the manifest's current authority. No wire schema or fixture bytes need to change for this handoff.

If verification or downstream evidence fails, keep the current reference. After adoption, roll back the SDK bundle pin, matching vendored bytes and reference together in a reviewed backend PR. If Cargo pins moved too, restore their matching committed lock and rerun the owner and Platform gates. The linked Sales/Inventory contract evolution and artifact-only installation remain separate evidence.

## Earlier checkpoint (SDK #22, 2026-12-05)

### Contracts and historical PRs

- Compared SDK main `ed4c35de98a9929fbe258d6ac5d9d104a3d15766`, backend main `0750bfc9661e6017f6205094ba6a051f6a1923b9` and the Platform's pinned backend `e1fb71341c6a00cd9951e82f03364633de3108c0`. The envelope schema, Article Registered v1 schema and Article v1 example are byte-identical across those trees. The backend wire specification and relative `$ref`s still point to the backend envelope; the Master Data manifest still points to the owner schema. See [contract ownership](../../README.md#contract-ownership). SDK, backend and affected service maintainers need to confirm the reference switch and immutable bundle contents; matching bytes alone do not transfer schema authority. Keep one editable source after the switch, with version-pinned copies if a consumer needs offline bundle validation.
- **[erp4us#176](https://github.com/erp4us-org/erp4us/pull/176)** is open in the legacy repository. Its technical change (`Auth::platform_actor`, with `authorize_platform` delegating to it) is already in [SDK #8](https://github.com/erp4us-org/erp4us-sdk/pull/8) with authorization tests; backend [#211](https://github.com/erp4us-org/erp4us/pull/211) consumes that SDK. The retained backend identity source predates the new method and is outside the active Cargo workspace. The six provider files from [backend #212](https://github.com/erp4us-org/erp4us/pull/212) match the legacy PR head `be9cfb3d7ce32b6ccb18d192a5350d3be92255da`; Diagnostics calls `platform_actor` and its lock entry includes `base64` and `ring`. The decoder and browser proof went to [UI #9](https://github.com/erp4us-org/erp4us-ui/pull/9); the observer and live proof went to [Platform #11](https://github.com/erp4us-org/erp4us-platform/pull/11). Platform main retains the observer, overlay and tests; its live proof uses a separate fixture-preparation step and the pinned backend's identity fixture. The remaining legacy workflow, documentation and fixture differences belong to those repositories. Preserve the legacy PR for maintainer disposition.
- **[erp4us#10](https://github.com/erp4us-org/erp4us/pull/10)** is open and proposes `serde`, `serde_core` and `serde_derive` `1.0.229`, moving `serde_derive` to syn 3. Both actual main locks still resolve all three to `1.0.228`; `serde_derive` uses syn `2.0.119`, even though syn `3.0.10` is already present for other dependencies. The backend root, Inventory and Master Data still require `=1.0.228`, as does the SDK workspace. The old patch also assumes local SDK paths. A future upgrade needs a coordinated manifest and lock change across the SDK and its consumers, with fresh locked checks.

### Lock and runtime evidence

| Scope | Verified state |
| --- | --- |
| Standalone SDK lock | The reduced lock has 178 package entries. Every SDK registry `(name, source, version)` appears in the 319-entry extraction seed `dcb9bb8963594d25c5d6794d4a40a416c2d07c89`, the Platform-pinned backend lock and the audited backend main lock. [SDK main CI](https://github.com/erp4us-org/erp4us-sdk/actions/runs/47530457332) passed locked Rust checks and real Rust/Python JetStream tests. |
| Consuming backend lock | Both technical crates are `0.1.0` and resolve from `git+https://github.com/erp4us-org/erp4us-sdk?rev=22a40011935fa0e6d8b0c04d86812ad3db9c18ae#22a40011935fa0e6d8b0c04d86812ad3db9c18ae`. Locked metadata on audited backend main and on the Platform-pinned backend confirms that Sales and Inventory both directly consume both crates. The root still patches `nkeys` with the byte-identical `third-party/nkeys-compat` shim (`0.4.5` → registry `0.6.0`). The only package delta between those backend locks is the addition of the local model adapter; registry entries and SDK pins match. |
| SDK candidate rehearsal | [SDK #17](https://github.com/erp4us-org/erp4us-sdk/pull/17) verifies the two owners against an exact candidate on the disposable `e1fb71341c6a00cd9951e82f03364633de3108c0` backend. The [SDK main rehearsal at `ed4c35d`](https://github.com/erp4us-org/erp4us-sdk/actions/runs/47530457319) passed locked Sales and Inventory tests and the joined dispatch with MongoDB and a JetStream restart. [SDK #19](https://github.com/erp4us-org/erp4us-sdk/pull/19) and [#21](https://github.com/erp4us-org/erp4us-sdk/pull/21) add offline wire vectors and live Python proof for the existing versions. |
| Public Platform source rehearsal | Platform main [`d418e11e7c453ca3e2d0f66649277f0ca72a640f`](https://github.com/erp4us-org/erp4us-platform/blob/d418e11e7c453ca3e2d0f66649277f0ca72a640f/scripts/rehearsal/runtime.sh) pins backend `e1fb71341c6a00cd9951e82f03364633de3108c0` and UI `27371f5a45aebc9d4c5ad3c9ba711f34f2977ffc`. The backend lock therefore selects SDK `22a40011935fa0e6d8b0c04d86812ad3db9c18ae`. [Platform #24's live PR run](https://github.com/erp4us-org/erp4us-platform/actions/runs/47511866553) includes the scoped Sales-to-Inventory flow; the [main run](https://github.com/erp4us-org/erp4us-platform/actions/runs/47525358033) is static. The live proof builds from source at the reviewed pins. |

### Remaining acceptance and rollback

[Backend #207](https://github.com/erp4us-org/erp4us/pull/207) and [#211](https://github.com/erp4us-org/erp4us/pull/211) are linked adoption evidence for both consumers. The combined evidence above covers development compatibility at existing versions. A new contract change still needs an owner-reviewed candidate, linked Sales and Inventory changes with locked tests, and a Platform run that actually consumes that exact candidate through the backend lock. The SDK rehearsal substitutes its candidate; the public Platform rehearsal uses the backend's committed SDK pin. Neither is artifact-only installation evidence.

Keep the last known working set above as the development fallback. If candidate checks fail, discard the disposable rehearsal workspace; its lock was never adopted. If a candidate pin has been adopted, restore the previous SDK revisions **and** corresponding backend `Cargo.lock` together in a reviewed backend PR, retain the root nkeys patch, and verify locked owner tests. Restore the corresponding tested public Platform pins together if they changed, then rerun the live rehearsal. The retained backend source and history remain available for a separately reviewed return to the original workspace; they are outside the current workspace and are not an automatic fallback. Coordinated retirement and artifact rollback remain under [erp4us#190](https://github.com/erp4us-org/erp4us/issues/190) and the [Platform cutover checklist](https://github.com/erp4us-org/erp4us-platform/blob/main/docs/migration/cutover-checklist.md).
