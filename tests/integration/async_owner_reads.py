"""Exercise the SDK Hyper adapter with a pinned Backend HTTP dependency set."""

import argparse
from hashlib import sha256
import json
from pathlib import Path
import shutil
import tempfile
import tomllib

from consumer import (
    FULL_SHA, INVENTORY_MANIFEST, REGISTRY, SDK_URL, backend_blob, command, require, sdk_source,
)


BACKEND_REVISION = "dfa24ecad6dd9d2ef7d6705e67e0b1fcaa4f3888"
BACKEND_LOCK = "2120ee8c1a7e7cea7fee089a76129fb7460f945452a35784aefd4bdeee7e7c2d"
SDK_PACKAGES = {
    "erp4us-manufacturing", "erp4us-owner-http", "erp4us-sales", "erp4us-partner-catalog",
    "erp4us-procurement", "erp4us-workspace-session",
}


def registry_packages(lock):
    return {
        (pkg["name"], pkg["version"], pkg["checksum"])
        for pkg in lock["package"]
        if pkg.get("source") == REGISTRY
    }


def rehearse(backend, sdk_revision):
    require(FULL_SHA.fullmatch(sdk_revision), "Expected an exact SDK Git SHA")
    backend_lock = backend_blob(backend, BACKEND_REVISION, "Cargo.lock")
    require(sha256(backend_lock).hexdigest() == BACKEND_LOCK, "Backend lock digest mismatch")
    inventory = tomllib.loads(backend_blob(backend, BACKEND_REVISION, INVENTORY_MANIFEST).decode())
    # Standalone test crate: use Inventory's actual HTTP client declarations,
    # without building its binary, stores or brokers. No upstream files are edited.
    dependencies = {name: inventory["dependencies"][name] for name in (
        "axum", "http-body-util", "hyper", "hyper-util", "serde_json", "tokio",
    )}
    require(dependencies["hyper"]["features"] == ["client", "http1"], "Unexpected Hyper features")
    # The raw loopback responder uses Tokio extension traits to write wire bytes.
    dependencies["tokio"]["features"] += ["io-util"]
    inventory_root = tomllib.loads(backend_blob(backend, BACKEND_REVISION, "Cargo.toml").decode())
    dependencies["uuid"] = inventory_root["workspace"]["dependencies"]["uuid"]
    manifest = [
        '[package]\nname = "inventory-owner-http-proof"\nversion = "0.0.0"\n'
        'edition = "2024"\npublish = false\n\n[dependencies]',
    ]
    for name, dependency in dependencies.items():
        if isinstance(dependency, str):
            manifest.append(f"{name} = {json.dumps(dependency)}")
        else:
            manifest.append(
                f'{name} = {{ version = {json.dumps(dependency["version"])}, '
                f'features = {json.dumps(dependency["features"])} }}'
            )
    for name in sorted(SDK_PACKAGES - {"erp4us-partner-catalog"}):
        version = "0.2.0" if name == "erp4us-procurement" else "0.1.0"
        features = (', features = ["hyper-transport"]'
                    if name in {"erp4us-owner-http", "erp4us-workspace-session"} else "")
        manifest.append(
            f'{name} = {{ git = "{SDK_URL}", rev = "{sdk_revision}", version = "{version}"{features} }}'
        )

    with tempfile.TemporaryDirectory(prefix="inventory-owner-http-") as directory:
        root = Path(directory)
        lock = root / "Cargo.lock"
        lock.write_bytes(backend_lock)
        (root / "Cargo.toml").write_text("\n".join(manifest) + "\n", encoding="utf-8")
        (root / "rust-toolchain.toml").write_bytes(
            backend_blob(backend, BACKEND_REVISION, "rust-toolchain.toml")
        )
        (root / "tests").mkdir()
        shutil.copyfile(
            Path(__file__).with_name("async_owner_reads_adapter.rs"), root / "tests/owner_reads.rs",
        )
        crates = Path(__file__).resolve().parents[2] / "crates"
        dispatch_fixture = "novamotion-ship-complete-v1.json"
        (root / "tests/fixtures").mkdir()
        shutil.copyfile(
            crates / "erp4us-sales/tests/fixtures" / dispatch_fixture,
            root / "tests/fixtures" / dispatch_fixture,
        )
        session_tests = crates / "erp4us-workspace-session/tests"
        shutil.copyfile(session_tests / "session_wire.rs", root / "tests/session_wire.rs")
        command("cargo", "metadata", "--format-version", "1", cwd=root, capture=True)
        reconciled = lock.read_bytes()
        before = tomllib.loads(backend_lock.decode())
        after = tomllib.loads(reconciled.decode())
        require(registry_packages(after) <= registry_packages(before), "Unexpected Backend registry lock drift")
        git_packages = {
            (pkg["name"], pkg["source"])
            for pkg in after["package"]
            if pkg.get("source", "").startswith("git+")
        }
        require(git_packages == {(name, sdk_source(sdk_revision)) for name in SDK_PACKAGES},
                "Unexpected SDK Git sources in the reconciled lock")
        command("cargo", "test", "--locked", "--test", "owner_reads", "--test", "session_wire", cwd=root)
        require(lock.read_bytes() == reconciled, "Reconciled lock changed during the adapter tests")
        print(f"Verified Backend {BACKEND_REVISION} HTTP dependencies with SDK {sdk_revision}.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("backend", type=Path, help="Local Git repository containing the exact public Backend pin")
    parser.add_argument("sdk_revision", help="Full Git SHA of the candidate SDK")
    args = parser.parse_args()
    rehearse(args.backend.resolve(), args.sdk_revision)
