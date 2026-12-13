"""Rehearse the Documents storage adapter against one exact SDK Git revision."""

import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
from tempfile import TemporaryDirectory
import tomllib

from consumer import FULL_SHA, SDK_URL, SDK_VERSION, backend_blob, command, require, sdk_source


BACKEND = "c4e0cf7e63b21ffdd1e7b8df05b176d0c3a3b4e8"
BACKEND_LOCK = "f4f5c8f42a3ceec76091eee66fac39c3182236ee76a71ba01648f940b7a16bf7"
STORAGE = "erp4us-s3"
DOCUMENTS = Path("services/documents")
SDK = Path(__file__).resolve().parents[2]


def verify_lock(before, after, revision):
    baseline = tomllib.loads(before.decode())
    candidate = tomllib.loads(after.decode())
    packages = candidate["package"]
    storage, = [pkg for pkg in packages if pkg["name"] == STORAGE]
    require(storage["version"] == SDK_VERSION and storage["source"] == sdk_source(revision),
            "Storage transport must resolve from the exact SDK Git revision")
    # Strip only the new node and the Documents edge for a comparison against
    # the complete original inventory. Master Data still uses aws-sdk-s3.
    packages.remove(storage)
    documents, = [pkg for pkg in packages if pkg["name"] == "documents"]
    documents["dependencies"].remove(STORAGE)
    documents["dependencies"].append("aws-sdk-s3")
    documents["dependencies"].sort()
    require(candidate == baseline, "Unexpected difference in the original Backend lock graph")


def rehearse(backend, revision, *, live):
    require(FULL_SHA.fullmatch(revision), "Expected an exact SDK Git SHA")
    sdk_lock = (SDK / "Cargo.lock").read_bytes()
    backend_lock = backend_blob(backend, BACKEND, "Cargo.lock")
    require(sha256(backend_lock).hexdigest() == BACKEND_LOCK, "Backend lock digest mismatch")
    backend_status = command("git", "status", "--porcelain", cwd=backend, capture=True)
    with TemporaryDirectory(prefix="documents-s3-") as directory:
        root = Path(directory)
        archive = root / "backend.tar"
        tree = root / "backend"
        command("git", "archive", "--format=tar", "-o", str(archive), BACKEND, cwd=backend)
        with tarfile.open(archive) as source:
            source.extractall(tree, filter="data")
        archive.unlink()
        lock = tree / "Cargo.lock"
        require(lock.read_bytes() == backend_lock, "Archived Backend lock mismatch")
        manifest = tree / DOCUMENTS / "Cargo.toml"
        original = manifest.read_text(encoding="utf-8")
        old, = [line for line in original.splitlines() if line.startswith("aws-sdk-s3 = ")]
        dependency = f'{STORAGE} = {{ git = "{SDK_URL}", rev = "{revision}", version = "{SDK_VERSION}" }}'
        manifest.write_text(original.replace(old, dependency), encoding="utf-8")
        shutil.copyfile(Path(__file__).with_name("documents_s3_adapter.rs"), tree / DOCUMENTS / "src/storage.rs")

        command("cargo", "metadata", "--format-version", "1", cwd=tree, capture=True)
        reconciled = lock.read_bytes()
        verify_lock(backend_lock, reconciled, revision)
        metadata = json.loads(command("cargo", "metadata", "--locked", "--format-version", "1",
                                      cwd=tree, capture=True))
        storage, = [pkg for pkg in metadata["packages"] if pkg["name"] == STORAGE]
        documents, = [pkg for pkg in metadata["packages"] if pkg["name"] == "documents"]
        owner_node, = [node for node in metadata["resolve"]["nodes"] if node["id"] == documents["id"]]
        require(storage["source"] == sdk_source(revision) and storage["id"] in owner_node["dependencies"],
                "Locked Documents must consume this storage transport directly")
        print(f"Locked Documents resolves {storage['source']}; lock SHA-256 {sha256(reconciled).hexdigest()}.",
              flush=True)

        env = os.environ | {"CARGO_TARGET_DIR": os.environ.get("CARGO_TARGET_DIR", str(root / "target"))}
        subprocess.run(["cargo", "test", "--locked", "-p", "documents"], cwd=tree, check=True, env=env)
        if live:
            subprocess.run(["cargo", "build", "--locked", "-p", "documents", "-p", "master-data"],
                           cwd=tree, check=True, env=env)
            target = tree / env["CARGO_TARGET_DIR"] / "debug"
            env |= {"DOCUMENTS_BINARY": str(target / "documents"),
                    "MASTER_DATA_BINARY": str(target / "master-data")}
            subprocess.run([sys.executable, "-B", "tests/integration/documents.py"],
                           cwd=tree, check=True, env=env, timeout=600)
        require(lock.read_bytes() == reconciled, "Consumer lock changed during verification")

    require(command("git", "status", "--porcelain", cwd=backend, capture=True) == backend_status,
            "Original Backend working tree changed")
    require((SDK / "Cargo.lock").read_bytes() == sdk_lock, "Standalone SDK lock changed")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("backend", type=Path, help="Local Git repository containing the pinned Backend commit")
    parser.add_argument("sdk_revision", help="Full Git SHA of the candidate SDK")
    parser.add_argument("--live", action="store_true", help="Run the real Backend Garage and MongoDB test")
    args = parser.parse_args()
    rehearse(args.backend.resolve(), args.sdk_revision, live=args.live)
