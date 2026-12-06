"""Rehearse SDK observer bundle admission against the pinned loopback Registry."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile
from tempfile import TemporaryDirectory

from jsonschema import Draft202012Validator
from openapi_spec_validator.readers import read_from_filename

ROOT = Path(__file__).resolve().parents[2]
BACKEND_REVISION = "cfb16754ef3386bef893c62d5a461387fc51f18f"
sys.path.insert(0, str(ROOT / "contracts"))
from verify_observer_bundle import INDEX, MANIFEST, read_document, read_file, verify_bundle


def registration_body(bundle, approval):
    digest = verify_bundle(bundle, expected_digest=approval["bundleSha256"])
    raw_index = read_file(bundle, INDEX)
    return {
        "publisherId": approval["publisherId"],
        "bundleSha256": digest,
        "bundleIndex": raw_index.decode("utf-8"),
        "files": [
            {"path": path, "contents": read_file(bundle, path).decode("utf-8")}
            for path in read_document(raw_index)["files"]
        ],
    }


def rehearse(backend, bundle, scratch):
    # Reuse the owner's synthetic approval, isolated server, signed requests and denials.
    sys.path.insert(0, str(backend / "tests/integration"))
    import observer_registry as owner

    env = owner.setup(scratch)
    approval = json.loads(Path(env["ERP4US_OBSERVER_APPROVAL"]).read_bytes())
    body = registration_body(bundle, approval)
    assert body == owner.submission(), "SDK request differs from the owner's reviewed submission"

    path = owner.URL + "/registration"
    api, _ = read_from_filename(str(backend / "contracts/openapi/registry-observer-v1.yaml"))
    request = api["paths"][path]["post"]["requestBody"]["content"]["application/json"]
    Draft202012Validator({
        **request["schema"],
        # Keep the owner document's local BundleSha256 reference resolvable.
        "components": api["components"],
    }).validate(body)

    scope = {"tenant": approval["tenantId"], "organization": approval["organizationId"]}
    with owner.registry(env) as (port, audit):
        owner.invalid_submissions(port, body, path)
        # Trimming even one newline from the raw index must fail with the original digest.
        owner.call(port, (422,), path, body={**body, "bundleIndex": body["bundleIndex"].rstrip()},
                   **scope)
        owner.call(port, (404,), path, **scope)
        _, record = owner.call(port, (201,), path, body=body, **scope)
        assert record["phase"] == "registered"
        assert record["manifest"] == read_document(read_file(bundle, MANIFEST))
        assert owner.call(port, (200,), path, body=body, **scope)[1] == record
        owner.call(port, (404,), subject="synthetic-reader", **scope)

    assert len(audit) == 1, "Expected exactly one successful registration"
    expected = {
        "phase": "registered",
        "previous": "absent",
        "revision": record["revision"],
        "actor_id": approval["operatorActorId"],
        "tenant_id": scope["tenant"],
        "organization_id": scope["organization"],
        "publisher_id": body["publisherId"],
        "bundle_sha256": body["bundleSha256"],
    }
    assert {key: audit[0][key] for key in expected} == expected


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("backend_repository", type=Path, help="local Git repo with the pinned commit")
    parser.add_argument("--bundle-root", type=Path, default=ROOT / "contracts")
    args = parser.parse_args()
    with TemporaryDirectory(prefix="observer-admission-") as directory:
        scratch = Path(directory)
        backend = scratch / "backend"
        archive = scratch / "backend.tar"
        subprocess.run(
            ["git", "--no-lazy-fetch", "-C", str(args.backend_repository), "archive",
             "-o", str(archive),
             BACKEND_REVISION],
            check=True,
        )
        with tarfile.open(archive) as source:
            source.extractall(backend, filter="data")
        # Build only the pinned copy and keep its lockfile and target out of both checkouts.
        env = {**os.environ, "CARGO_TARGET_DIR": str(scratch / "target")}
        subprocess.run(["cargo", "build", "--locked", "-p", "registry"], cwd=backend,
                       env=env, check=True)
        os.environ["CARGO_TARGET_DIR"] = env["CARGO_TARGET_DIR"]
        rehearse(backend, args.bundle_root.resolve(), scratch)
    print(f"Observer admission verified against {BACKEND_REVISION}: "
          "exact SDK submission, scoped registration and tamper rejection.")


if __name__ == "__main__":
    main()
