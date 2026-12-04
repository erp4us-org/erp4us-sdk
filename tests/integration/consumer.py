"""Prove pinned SDK consumption without modifying the upstream checkout."""

import argparse
import copy
import json
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import tempfile
import tomllib

SDK_URL = "https://github.com/erp4us-org/erp4us-sdk"
SDK_CRATES = ("erp4us-identity", "erp4us-messaging")
OWNERS = ("sales", "inventory")


def require(condition, message):
    if not condition:
        raise SystemExit(message)


def command(*args, cwd, capture=False):
    return subprocess.run(
        args, cwd=cwd, check=True, text=True, capture_output=capture
    ).stdout


def prepare_manifest(path, revision):
    original = path.read_text(encoding="utf-8")
    expected = copy.deepcopy(tomllib.loads(original))
    updated = original
    for name in SDK_CRATES:
        member = f"crates/{name}"
        old = f'{name} = {{ path = "{member}", version = "0.1.0" }}'
        new = f'{name} = {{ git = "{SDK_URL}", rev = "{revision}", version = "0.1.0" }}'
        member_line = f'    "{member}",\n'
        require(updated.count(old) == 1, f"Unexpected dependency definition: {name}")
        require(updated.count(member_line) == 1, f"Unexpected workspace member: {member}")
        updated = updated.replace(old, new).replace(member_line, "")
        expected["workspace"]["members"].remove(member)
        expected["workspace"]["dependencies"][name] = {
            "git": SDK_URL,
            "rev": revision,
            "version": "0.1.0",
        }
    require(tomllib.loads(updated) == expected, "Unexpected workspace manifest change")
    path.write_text(updated, encoding="utf-8")


def lock_inventory(path):
    packages = tomllib.loads(path.read_text(encoding="utf-8"))["package"]
    return sorted(
        (p["name"], p["version"], p.get("source", ""), p.get("checksum", ""))
        for p in packages
        if p["name"] not in SDK_CRATES
    )


def verify_resolution(metadata, revision):
    packages = metadata["packages"]
    nodes = {node["id"]: node for node in metadata["resolve"]["nodes"]}
    ids = set()
    for name in SDK_CRATES:
        matches = [p for p in packages if p["name"] == name]
        require(len(matches) == 1, f"Expected exactly one resolved {name}")
        package = matches[0]
        require(package["version"] == "0.1.0", f"Unexpected version of {name}")
        require(
            package["source"] == f"git+{SDK_URL}?rev={revision}#{revision}",
            f"{name} did not resolve from the exact SDK Git revision",
        )
        require(package["id"] not in metadata["workspace_members"], f"{name} remains local")
        ids.add(package["id"])
    for name in OWNERS:
        owners = [
            p for p in packages
            if p["name"] == name and p["id"] in metadata["workspace_members"]
        ]
        require(len(owners) == 1, f"Unexpected workspace owner: {name}")
        dependencies = set(nodes[owners[0]["id"]]["dependencies"])
        require(ids <= dependencies, f"{name} does not consume both pinned SDK crates")
        print(f"{name}: both technical dependencies resolve from {revision}", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("backend", type=Path)
    parser.add_argument("backend_revision")
    parser.add_argument("sdk_revision")
    args = parser.parse_args()
    for revision in (args.backend_revision, args.sdk_revision):
        require(re.fullmatch(r"[0-9a-f]{40}", revision), "Expected a full Git SHA")
    backend = args.backend.resolve()
    require(
        command("git", "rev-parse", "HEAD", cwd=backend, capture=True).strip()
        == args.backend_revision,
        "Backend checkout is not the pinned revision",
    )

    # Only the disposable archive is edited. The original workspace remains untouched.
    with tempfile.TemporaryDirectory(prefix="erp4us-sdk-consumer-") as directory:
        root = Path(directory)
        archive = root / "backend.tar"
        workspace = root / "backend"
        workspace.mkdir()
        subprocess.run(
            ["git", "archive", "--format=tar", "-o", str(archive), args.backend_revision],
            cwd=backend, check=True,
        )
        with tarfile.open(archive) as source:
            source.extractall(workspace, filter="data")
        archive.unlink()
        lock = workspace / "Cargo.lock"
        before = lock_inventory(lock)
        prepare_manifest(workspace / "Cargo.toml", args.sdk_revision)
        # Reconcile the changed source IDs only in the disposable lock. Fail on
        # any unrelated package version, source or registry checksum drift.
        command("cargo", "metadata", "--format-version", "1", cwd=workspace, capture=True)
        require(before == lock_inventory(lock), "Unrelated dependency lock drift")
        metadata = json.loads(command(
            "cargo", "metadata", "--locked", "--format-version", "1",
            cwd=workspace, capture=True,
        ))
        verify_resolution(metadata, args.sdk_revision)
        command("cargo", "test", "--locked", "-p", "sales", "-p", "inventory", cwd=workspace)
        require(before == lock_inventory(lock), "Unrelated dependency drift after tests")
        print("Pinned consumer unit-test rehearsal passed.", flush=True)
        # Reuse the pinned backend's existing isolated Mongo/JetStream proof.
        # It checks the three exact ignored tests, scope and broker restart.
        command(sys.executable, "tests/integration/joined_dispatch.py", cwd=workspace)
        require(before == lock_inventory(lock), "Unrelated dependency drift after live proof")
        metadata = json.loads(command(
            "cargo", "metadata", "--locked", "--format-version", "1",
            cwd=workspace, capture=True,
        ))
        verify_resolution(metadata, args.sdk_revision)
        print("Pinned consumer joined dispatch rehearsal passed.", flush=True)


if __name__ == "__main__":
    main()
