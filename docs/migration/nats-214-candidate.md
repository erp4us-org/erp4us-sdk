# NATS 2.14.10 candidate evaluation

SDK [#78](https://github.com/erp4us-org/erp4us-sdk/issues/78) for the
[Platform demonstrator #81](https://github.com/erp4us-org/erp4us-platform/issues/81).
NATS skipped 2.13, so 2.14 is the direct successor of 2.12. This evaluation
does not select a new series or change any product, SDK CI broker, or Cargo
pin. The previously rejected 2.12.15 digests were not rescanned.

**Decision: neither variant advances to runtime qualification.** Alpine fails
the advisory gate. Scratch passes that gate at the recorded DB revision but
still lacks the trusted provenance required by the
[Platform qualification policy][platform]. Obtain signed provenance for the
exact scratch child or a reviewed reproducible build tied to these bytes, plus
the reviewed notices, before a runtime follow-up. For Alpine, also wait for a
publisher rebuild carrying the fixed packages and scan that new digest.

## Exact image evidence

All digests in the table are SHA-256. The probe verifies the raw index,
manifest, config and layers from `docker.io/library/nats` by digest.

| Docker Official tag | OCI index | Linux amd64 child | Fixable HIGH / CRITICAL |
|---|---|---|---:|
| `2.14.10-alpine` | `311da47e2f31c26e99c623cd78d486a1e8ab039c49b32652770bb91a4f70512e` | `9bfe7d4c18d64f9af67cf94a09699b5864ca82245cc07d5e2387f9b9545e84c3` | 7 / 0 |
| `2.14.10-scratch` | `7dc8ba8aaab317faddf18761579eda0cb9677bd6f16322240879847875998fc8` | `922270c252033e351a5f2870f0e927f8437dd5eb1b88d0e666d32239ce0c7ab5` | 0 / 0 |

The [Docker Official Images catalog][catalog] names the
[NATS Docker recipe revision][recipes]. Each index includes one Linux amd64
in-toto SLSA v0.2 statement naming its child digest, the corresponding
Dockerfile and `https://github.com/docker-library` as builder. Alpine names
base child `sha256:9db2934886712d877c932e07249c75a59e6ca27adfbccc05261987a17bef2d63`;
scratch names the evaluated Alpine child as its binary source. These statements
are bound to the registry index but have no verified publisher signature. The
child referrer lists were empty, and conventional `.sig`, `.att` and `.sbom`
tags returned 404 for both children. No image-bound publisher SPDX was found.
The public recipes identify the inputs but have not been independently rebuilt
and verified against either image.

Both images contain the same `nats-server` as the [publisher release][release]:
binary SHA-256 `23d9e784fa45087238a5ff368632947f483fea09068f98b813df31faf908182e`.
The GitHub-verified source tag resolves to
`d3b938b8e7045e2fba2d218eb14118ebf2e4e9dc`; the tag signature authenticates the
source tag, and the archive checksum verifies the bytes separately. The
release SPDX identifies that binary and inventories Go `1.26.11` and its
modules, including their license expressions. The release archive supplies
the NATS Apache-2.0 license. Independent Trivy SPDX covers the observed 18
Alpine packages plus the binary's Go inventory; scratch has only the Go
package inventory. The release SPDX and scanner inventory are evidence for
review and do not close the image provenance or full notices review.

### Advisory findings

Applied the unchanged [owner scan and predicate][gate] from Platform's
qualification record read-only. Trivy `0.76.2`, DB updated
`2026-12-07T13:03:22.937858219Z` (`trivy.db` SHA-256
`ca3f53f24816cbbb815e3c8422463a17df32759d0b8095279eb9206428ddd91e`).
Both scans identified the Go binary and returned no HIGH/CRITICAL matches
for it. All seven findings are on the Alpine 3.22.8 OS target; each
package/advisory match counts separately.

| Advisory | Severity | Packages | Installed | Fixed |
|---|---|---|---|---|
| CVE-2026-140044 | HIGH | `busybox`, `busybox-binsh`, `ssl_client` | `1.37.0-r20` | `1.37.0-r21` |
| CVE-2026-107494 | HIGH | `libcrypto3`, `libssl3` | `3.5.9-r0` | `3.5.10-r0` |
| CVE-2026-124709 | HIGH | `libcrypto3`, `libssl3` | `3.5.9-r0` | `3.5.9-r2` |

Raw scan SHA-256: Alpine
`95f886c330eeb64c5043d76942e5f7238addbe3c74ef093a14a4f1861082d6aa`;
scratch `e084442669ef8d46f79251ae15052374b1e1036e1d76b24d12aa907797263428`.
The local record in `.sortie/nats-214-evidence/` contains the raw scans,
registry responses, DB metadata and SPDX. Reports include a creation time.

### Reproduce without a broker

Use Python 3, `jq`, and Trivy from the [pinned owner installer][installer].
Run in a disposable shell without registry credentials. This uses the
current scanner DB; compare its metadata before comparing findings. The
recorded DB came from `mirror.gcr.io/aquasec/trivy-db` manifest
`sha256:bdfb9e33927f1f67faa84b2cc94bd16023a80f829a9feef1733d3888aee5ae21`.

```sh
set -eu
cache=$(mktemp -d "${TMPDIR:?}/nats-214-trivy.XXXXXX")
out=.sortie/nats-214-reproduction
mkdir -p .sortie
python3 -B tests/integration/nats_214_evidence.py "$out"
trivy --cache-dir "$cache" image --download-db-only --no-progress
cp "$cache/db/metadata.json" "$out/trivy-db.json"
for digest in \
    9bfe7d4c18d64f9af67cf94a09699b5864ca82245cc07d5e2387f9b9545e84c3 \
    922270c252033e351a5f2870f0e927f8437dd5eb1b88d0e666d32239ce0c7ab5
do
    image=docker.io/library/nats@sha256:$digest
    report="$out/$digest.scan.json"
    trivy --cache-dir "$cache" image --skip-db-update --image-src remote \
        --platform linux/amd64 --scanners vuln --severity HIGH,CRITICAL \
        --format json --output "$report" "$image"
    jq -e --arg image "$image" \
        '.ArtifactName == $image and any(.Results[]; .Type == "gobinary")' "$report"
    if jq -e '[.Results[].Vulnerabilities[]? | select((.FixedVersion // "") != "")] | length == 0' "$report"; then
        printf '%s: advisory gate passed\n' "$image"
    else
        test "$?" -eq 1
        printf '%s: advisory gate failed\n' "$image"
    fi
    trivy --cache-dir "$cache" image --skip-db-update --image-src remote \
        --platform linux/amd64 --format spdx-json --output "$out/$digest.spdx.json" "$image"
done
```

## Upgrade and rollback boundary

The [2.14 upgrade guide][upgrade] says the v1 JetStream ACK and flow-control
subjects remain the default in 2.14; review scoped ACK/FC ACLs and account
imports/exports before opting into v2 or adopting a release where it is the
default. Remove `feature_flags` before going back to 2.12. During mixed
versions, WorkQueue/Interest sourcing or mirroring can temporarily fall back,
and 2.14 consumers using `AckFlowControl` can be offline on 2.12. Leave these
new features out of a future like-for-like test. Monitor JetStream health
independently of Core readiness: 2.14 can freeze a stream after a filestore
I/O error while Core continues serving traffic.

If a later candidate clears the supply-chain checks, reuse the SDK Core,
JetStream and organization-account fixtures with a disposable candidate-only
image override. Scratch has no `wget`, so its readiness check must come from
outside the image and verify JetStream as well as Core. Reconnect after a
candidate restart on the same synthetic volume and assert messages, consumer
position and acknowledgements. Roll back by starting the original pinned
broker on a **fresh** volume, bootstrapping from the original configuration
and restoring a verified pre-upgrade backup if testing data recovery. Never
infer that 2.12 can open a store written by 2.14 from a fresh-volume test.
No 2.14 broker was started, and no compatibility, restart or rollback result
is claimed.

[platform]: https://github.com/erp4us-org/erp4us-platform/blob/09f7843b507f88af977b5421d81bb1a51ac95ba6/docs/development/demonstrator-qualification-90.md#same-series-store-candidates
[catalog]: https://github.com/docker-library/official-images/blob/98a926b3db7b827950ad99cc7525bfbd46eb1712/library/nats
[recipes]: https://github.com/nats-io/nats-docker/tree/28d8df6d32abe43a6116bf9e40bbc3cf37ee9f56/2.14.x
[release]: https://github.com/nats-io/nats-server/releases/tag/v2.14.10
[gate]: https://github.com/erp4us-org/erp4us/blob/9f5b2d998fab0195d781b595b658fe0c8d885f8e/.github/workflows/database-image.yml
[installer]: https://github.com/erp4us-org/erp4us/blob/9f5b2d998fab0195d781b595b658fe0c8d885f8e/scripts/install-dependency-scanner.sh
[upgrade]: https://docs.nats.io/release-notes/upgrade-to-2.14
