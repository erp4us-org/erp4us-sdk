#!/usr/bin/env python3
"""Collect public, digest-bound evidence for SDK #78 without starting either image."""

import argparse
import hashlib
import io
import json
import tarfile
from pathlib import Path
from urllib.error import HTTPError
from urllib.request import Request, urlopen


REGISTRY = "https://registry-1.docker.io/v2/library/nats"
BUILDER = "https://github.com/docker-library"
RECIPE = "https://github.com/nats-io/nats-docker.git#28d8df6d32abe43a6116bf9e40bbc3cf37ee9f56"
MEDIA_TYPES = ", ".join(
    (
        "application/vnd.oci.image.index.v1+json",
        "application/vnd.oci.image.manifest.v1+json",
        "application/vnd.docker.distribution.manifest.v2+json",
    )
)
RELEASE = "https://github.com/nats-io/nats-server/releases/download/v2.14.10"
ASSET = "nats-server-v2.14.10-linux-amd64"
CANDIDATES = {
    "alpine": (
        "sha256:311da47e2f31c26e99c623cd78d486a1e8ab039c49b32652770bb91a4f70512e",
        "sha256:9bfe7d4c18d64f9af67cf94a09699b5864ca82245cc07d5e2387f9b9545e84c3",
        "usr/local/bin/nats-server",
    ),
    "scratch": (
        "sha256:7dc8ba8aaab317faddf18761579eda0cb9677bd6f16322240879847875998fc8",
        "sha256:922270c252033e351a5f2870f0e927f8437dd5eb1b88d0e666d32239ce0c7ab5",
        "nats-server",
    ),
}


def fetch(url, expected=None, bearer=None):
    request = Request(url)
    if bearer is not None:
        request.add_header("Accept", MEDIA_TYPES)
        request.add_unredirected_header("Authorization", f"Bearer {bearer}")
    with urlopen(request, timeout=90) as response:
        body = response.read()
    if expected is not None and checksum(body) != expected:
        raise ValueError(f"{url}: expected {expected}, got {checksum(body)}")
    return body


def checksum(body):
    return f"sha256:{hashlib.sha256(body).hexdigest()}"


def read_member(archive, path):
    member = archive.getmember(path)
    if not member.isfile():
        raise ValueError(f"{path}: expected a regular file")
    return archive.extractfile(member).read()


def inspect_image(output, variant, release_binary, bearer):
    index_digest, child, binary_path = CANDIDATES[variant]
    directory = output / variant
    directory.mkdir()

    def registry(path, name, digest=None):
        body = fetch(f"{REGISTRY}/{path}", digest, bearer)
        (directory / name).write_bytes(body)
        return json.loads(body)

    index = registry(f"manifests/{index_digest}", "index.json", index_digest)
    amd64 = [
        item["digest"]
        for item in index["manifests"]
        if item.get("platform") == {"architecture": "amd64", "os": "linux"}
    ]
    if amd64 != [child]:
        raise ValueError(f"{variant}: unexpected Linux amd64 child {amd64}")
    manifest = registry(f"manifests/{child}", "manifest.json", child)
    config_digest = manifest["config"]["digest"]
    config = registry(f"blobs/{config_digest}", "config.json", config_digest)
    if (config["os"], config["architecture"]) != ("linux", "amd64"):
        raise ValueError(f"{variant}: image config is not Linux amd64")

    binary = None
    for layer in manifest["layers"]:
        digest = layer["digest"]
        payload = fetch(f"{REGISTRY}/blobs/{digest}", digest, bearer)
        with tarfile.open(fileobj=io.BytesIO(payload)) as archive:
            if binary_path in archive.getnames():
                binary = read_member(archive, binary_path)
    if binary != release_binary:
        raise ValueError(f"{variant}: image binary did not match the release binary")
    print(f"{variant}: {child}, config {config_digest}, binary {checksum(binary)}")

    (attachment,) = [
        item["digest"]
        for item in index["manifests"]
        if item.get("annotations", {}).get("vnd.docker.reference.digest") == child
        and item["annotations"].get("vnd.docker.reference.type") == "attestation-manifest"
    ]
    attestation = registry(f"manifests/{attachment}", "attestation.json", attachment)
    for number, layer in enumerate(attestation["layers"], 1):
        digest = layer["digest"]
        statement = registry(f"blobs/{digest}", f"statement-{number}.json", digest)
        if not any(
            item["digest"].get("sha256") == child.removeprefix("sha256:")
            for item in statement["subject"]
        ):
            raise ValueError(f"{variant}: attachment subject does not include {child}")
        predicate_type = statement["predicateType"]
        if predicate_type == "https://slsa.dev/provenance/v0.2":
            predicate = statement["predicate"]
            recipe = "alpine3.22" if variant == "alpine" else "scratch"
            source = predicate["invocation"]["configSource"]
            if predicate["builder"]["id"] != BUILDER or source["uri"] != f"{RECIPE}:2.14.x/{recipe}":
                raise ValueError(f"{variant}: unexpected builder claim or recipe")
        print(f"  {predicate_type}: {digest} (subject matches; signature not verified)")

    # These are attachment discovery paths, not a signature verification policy.
    legacy = f"manifests/{child.replace(':', '-')}"
    for path in (f"referrers/{child}", f"{legacy}.sig", f"{legacy}.att", f"{legacy}.sbom"):
        try:
            result = registry(path, path.rsplit("/", 1)[1] + ".json")
            if path.startswith("referrers/"):
                print(f"  {path}: {len(result['manifests'])} descriptors")
        except HTTPError as error:
            if error.code != 404:
                raise
            print(f"  {path}: HTTP 404")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path, help="new directory for raw evidence")
    args = parser.parse_args()
    args.output.mkdir()

    archive = fetch(
        f"{RELEASE}/{ASSET}.tar.gz",
        "sha256:464f118a8aecf293e405514c1ab2c197a5d9209e58e36a5d05ad9577e5ee9b99",
    )
    with tarfile.open(fileobj=io.BytesIO(archive)) as release:
        binary = read_member(release, f"{ASSET}/nats-server")
        (args.output / "LICENSE").write_bytes(read_member(release, f"{ASSET}/LICENSE"))
    sbom = fetch(
        f"{RELEASE}/{ASSET}.sbom.spdx.json",
        "sha256:73c2eb43a579bd45a4475775ff7fd558b103ce21194de5005ad9299939e1eab1",
    )
    if not any(
        package["name"] == "nats-server" and package.get("versionInfo") == checksum(binary)
        for package in json.loads(sbom)["packages"]
    ):
        raise ValueError("release SPDX does not identify the release binary")
    (args.output / "release.spdx.json").write_bytes(sbom)

    # Anonymous public Docker Hub pull scope. Keep the ephemeral bearer in memory.
    auth = fetch(
        "https://auth.docker.io/token?service=registry.docker.io&scope=repository:library/nats:pull"
    )
    bearer = json.loads(auth)["token"]
    for variant in CANDIDATES:
        inspect_image(args.output, variant, binary, bearer)


if __name__ == "__main__":
    main()
