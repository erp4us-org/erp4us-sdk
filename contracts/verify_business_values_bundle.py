"""Verify the v1 business value bundle offline using raw file hashes."""

import argparse
import json
from pathlib import Path

from verify_nats_bundle import unique_members, verify_digest

SCHEMA = "contracts/schemas/business-values-v1.json"
FIXTURES = "contracts/examples/wp1-business-values/examples.json"


def verify_bundle(root, vendored_schema=None):
    manifest_path = root / "contracts/business-values-bundle-v1.json"
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"), object_pairs_hook=unique_members)
    if not isinstance(manifest, dict) or (
        manifest.get("manifestVersion") != "1"
        or manifest.get("vocabularyVersion") != "1.0.0"
        or manifest.get("authority") != "erp4us-org/erp4us-sdk"
    ):
        raise ValueError("Invalid business value bundle metadata")
    files = manifest.get("files")
    if not isinstance(files, dict) or files.keys() != {SCHEMA, FIXTURES}:
        raise ValueError("Unexpected business value bundle inventory")
    for path, digest in files.items():
        verify_digest(root / path, digest)
    if vendored_schema is not None:
        verify_digest(vendored_schema, files[SCHEMA])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--vendored-schema", type=Path, help="also verify this owner copy")
    args = parser.parse_args()
    try:
        verify_bundle(Path(__file__).resolve().parents[1], args.vendored_schema)
    except (OSError, ValueError) as error:
        parser.exit(1, f"Business value bundle verification failed: {error}\n")
    print("Business value bundle verified")


if __name__ == "__main__":
    main()
