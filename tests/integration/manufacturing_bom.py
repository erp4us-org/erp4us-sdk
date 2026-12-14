"""Rehearse locked async BOM authoring against disposable Manufacturing and Master Data."""

import argparse
from contextlib import chdir
from hashlib import sha256
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
from tempfile import TemporaryDirectory

from consumer import FULL_SHA, backend_blob, command, require, sdk_source
from manufacturing_runs import SDK, prove_resolution
from warehouse_workflow import replica_set


BACKEND = "c9e5d5653bb29df4b6a894fb6050cd4ca27bf31f"
SDK_BASE = "11de7a72378a92d60af9a603c0a82e2d14eac6e9"
LOCK_SHA = "31c14d7e188b2073fb74bd5f2ab16a70f68df9d60107e806a96d51860353656d"
TEST = ("cargo", "test", "--locked", "-p", "manufacturing", "--test", "bom_owner_authoring")


def journey(tree, target):
    with chdir(tree):
        sys.path.insert(0, str(tree / "tests/integration"))
        import article_pim
        import bom_structure as owner

        owner.BINARY = target / "debug/manufacturing"
        article_pim.BINARY = target / "debug/master-data"

        identity = owner.identity
        with TemporaryDirectory(prefix="bom-identities-") as directory, \
                replica_set(extra_owners=("manufacturing",)) as (_, uris, _):
            root = Path(directory)
            identity.DIRECTORY = root / "identity"
            identity.KEY = identity.DIRECTORY / "issuer-test.key"
            identity.initialize()
            owner.manufacturing_policy(root)
            with owner.master_data(uris["master_data"], root) as md_port:
                owner.register_articles(owner.Client(md_port), owner.A, {
                    "SDK-KIT": "SDK test kit",
                    "SDK-CLIP": "SDK test clip",
                })
                with owner.manufacturing(uris["manufacturing"], md_port, root) as port:
                    fixture = root / "authoring.json"
                    fixture.write_text(json.dumps({
                        "port": port, "tenant": owner.TENANT, "organization": owner.COMPANY_A,
                        "foreign_tenant": identity.OTHER_TENANT,
                        "foreign_organization": identity.EXTERNAL_ORGANIZATION,
                        "releaser": identity.token(subject=owner.RELEASER),
                        "author": identity.token(subject=owner.AUTHOR),
                    }), encoding="utf-8")
                    env = os.environ | {"MANUFACTURING_BOM_SDK_FIXTURE": str(fixture)}
                    subprocess.run(TEST, env=env, check=True, timeout=120)


def rehearse(backend, revision, target):
    require(FULL_SHA.fullmatch(revision), "Expected an exact SDK Git SHA")
    sdk_lock = backend_blob(SDK, revision, "Cargo.lock")
    require((SDK / "Cargo.lock").read_bytes() == sdk_lock, "SDK lock differs from the Git pin")
    upstream_status = command("git", "status", "--porcelain", cwd=backend, capture=True)
    with TemporaryDirectory(prefix="manufacturing-bom-") as directory:
        root = Path(directory)
        archive, tree = root / "backend.tar", root / "backend"
        command("git", "archive", "--format=tar", "-o", str(archive), BACKEND, cwd=backend)
        with tarfile.open(archive) as source:
            source.extractall(tree, filter="data")
        archive.unlink()

        lock, manifest = tree / "Cargo.lock", tree / "Cargo.toml"
        original_lock = lock.read_bytes()
        require(sha256(original_lock).hexdigest() == LOCK_SHA, "Pinned owner lock digest mismatch")
        original_manifest = manifest.read_text(encoding="utf-8")
        require(original_manifest.count(f'rev = "{SDK_BASE}"') == 10, "Unexpected owner SDK declarations")
        manifest.write_text(original_manifest.replace(f'rev = "{SDK_BASE}"', f'rev = "{revision}"'),
                            encoding="utf-8")
        require(original_lock.count(sdk_source(SDK_BASE).encode()) == 10, "Unexpected owner SDK lock sources")
        reconciled = original_lock.replace(sdk_source(SDK_BASE).encode(), sdk_source(revision).encode())
        lock.write_bytes(reconciled)
        prove_resolution(tree, revision)

        shutil.copyfile(Path(__file__).with_name("manufacturing_bom_adapter.rs"),
                        tree / "services/manufacturing/tests/bom_owner_authoring.rs")
        subprocess.run(("cargo", "build", "--locked", "-p", "manufacturing", "-p", "master-data"),
                       cwd=tree, check=True, timeout=900)
        subprocess.run((*TEST, "--no-run"), cwd=tree, check=True, timeout=900)
        journey(tree, target)
        require(lock.read_bytes() == reconciled, "Consumer lock changed after verification")
    require((SDK / "Cargo.lock").read_bytes() == sdk_lock, "SDK lock changed during verification")
    require(command("git", "status", "--porcelain", cwd=backend, capture=True) == upstream_status,
            "Original Backend working tree changed")
    print(f"Locked BOM authoring at SDK {revision}, Backend {BACKEND}; "
          f"consumer lock SHA-256 {sha256(reconciled).hexdigest()}.", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("backend", type=Path, help="Local Git repository containing the pinned owner")
    parser.add_argument("sdk_revision", help="Full Git SHA of the candidate SDK")
    args = parser.parse_args()
    require(Path(os.environ.get("CARGO_TARGET_DIR", "")).is_absolute(),
            "Set CARGO_TARGET_DIR to an absolute temporary directory")
    rehearse(args.backend.resolve(), args.sdk_revision, Path(os.environ["CARGO_TARGET_DIR"]))
