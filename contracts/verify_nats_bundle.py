"""Verify the NATS envelope bundle offline using raw file hashes."""

import argparse
import hashlib
import json
from pathlib import Path
import re

ENVELOPE = "contracts/schemas/nats-envelope-v1.json"
ARTICLE_FILES = {
    "contracts/schemas/nats-article-registered-v1.json",
    "contracts/examples/nats/article-registered-v1.json",
}
V1 = re.compile(r"1\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)")


def unique_members(pairs):
    members = {}
    for key, value in pairs:
        if key in members:
            raise ValueError(f"Duplicate manifest member: {key}")
        members[key] = value
    return members


def matches(pattern, value):
    return isinstance(value, str) and re.fullmatch(pattern, value)


def verify_digest(path, digest):
    if not matches(r"[0-9a-f]{64}", digest):
        raise ValueError(f"Invalid SHA-256 for {path}")
    if hashlib.sha256(path.read_bytes()).hexdigest() != digest:
        raise ValueError(f"SHA-256 mismatch: {path}")


def verify_bundle(root, vendored_envelope=None):
    manifest_path = root / "contracts/nats-envelope-bundle-v1.json"
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"), object_pairs_hook=unique_members)
    if not isinstance(manifest, dict) or manifest.get("manifestVersion") != "1":
        raise ValueError("Unsupported NATS bundle manifest version")

    envelope = manifest.get("envelope")
    if not isinstance(envelope, dict) or (
        envelope.get("path") != ENVELOPE
        or envelope.get("currentAuthority") != "erp4us-org/erp4us-sdk"
        or envelope.get("targetAuthority") != "erp4us-org/erp4us-sdk"
        or not matches(V1, envelope.get("protocolVersion"))
        or not matches(V1, envelope.get("schemaVersion"))
    ):
        raise ValueError("Invalid NATS envelope metadata")

    article = manifest.get("articleCompatibilityFixtures")
    if not isinstance(article, dict) or (
        article.get("owner") != "Master Data"
        or article.get("upstreamRepository") != "erp4us-org/erp4us"
        or not matches(r"[0-9a-f]{40}", article.get("upstreamRevision"))
    ):
        raise ValueError("Invalid Article fixture provenance")
    files = article.get("files")
    if not isinstance(files, dict) or files.keys() != ARTICLE_FILES:
        raise ValueError("Unexpected Article fixture paths")

    verify_digest(root / ENVELOPE, envelope.get("sha256"))
    for path, digest in files.items():
        verify_digest(root / path, digest)
    if vendored_envelope is not None:
        verify_digest(vendored_envelope, envelope["sha256"])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--vendored-envelope", type=Path, help="also verify this backend copy")
    args = parser.parse_args()
    try:
        verify_bundle(Path(__file__).resolve().parents[1], args.vendored_envelope)
    except (OSError, ValueError) as error:
        parser.exit(1, f"NATS bundle verification failed: {error}\n")
    print("NATS envelope bundle verified")


if __name__ == "__main__":
    main()
