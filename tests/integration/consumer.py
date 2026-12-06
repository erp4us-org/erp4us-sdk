"""Prove pinned SDK consumption without modifying the upstream checkout."""

import argparse
import copy
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import tempfile
import tomllib

SDK_URL = "https://github.com/erp4us-org/erp4us-sdk"
SDK_VERSION = "0.1.0"
SDK_CRATES = ("erp4us-identity", "erp4us-messaging")
OWNERS = ("sales", "inventory", "procurement")
FULL_SHA = re.compile(r"[0-9a-f]{40}")
ENVELOPE = "contracts/schemas/nats-envelope-v1.json"
SHARED_FIXTURES = (
    ("Shared protocol envelope schema", ENVELOPE),
    ("Master Data Article Registered schema", "contracts/schemas/nats-article-registered-v1.json"),
    ("Master Data Article Registered example", "contracts/examples/nats/article-registered-v1.json"),
)


def require(condition, message):
    if not condition:
        raise SystemExit(message)


def command(*args, cwd, capture=False):
    return subprocess.run(
        args, cwd=cwd, check=True, text=True, stdout=subprocess.PIPE if capture else None
    ).stdout


def sdk_source(revision):
    return f"git+{SDK_URL}?rev={revision}#{revision}"


def prepare_manifest(path, revision):
    require(FULL_SHA.fullmatch(revision), "Expected a full SDK Git SHA")
    original = path.read_bytes().decode("utf-8")
    manifest = tomllib.loads(original)
    dependencies = manifest.get("workspace", {}).get("dependencies", {})
    expected = copy.deepcopy(manifest)
    updated = original
    pins = {}
    for name in SDK_CRATES:
        dependency = dependencies.get(name)
        require(isinstance(dependency, dict), f"Missing workspace Git dependency: {name}")
        pin = dependency.get("rev")
        require(
            isinstance(pin, str)
            and FULL_SHA.fullmatch(pin)
            and dependency == {"git": SDK_URL, "rev": pin, "version": SDK_VERSION},
            f"Unexpected workspace Git pin: {name}",
        )
        # Match the reviewed declaration exactly; preserve all other manifest bytes.
        old = f'{name} = {{ git = "{SDK_URL}", rev = "{pin}", version = "{SDK_VERSION}" }}'
        pattern = re.compile(rf"^{re.escape(old)}(?=\r?$)", re.MULTILINE)
        updated, count = pattern.subn(old.replace(f'rev = "{pin}"', f'rev = "{revision}"'), updated)
        require(count == 1, f"Expected exactly one revision declaration: {name}")
        expected["workspace"]["dependencies"][name]["rev"] = revision
        pins[name] = pin
    require(tomllib.loads(updated) == expected, "Unexpected workspace manifest change")
    path.write_bytes(updated.encode("utf-8"))
    return pins


def lock_inventory(path, pins):
    lock = tomllib.loads(path.read_text(encoding="utf-8"))
    packages = lock["package"]
    for name in SDK_CRATES:
        matches = [p for p in packages if p["name"] == name]
        require(len(matches) == 1, f"Expected exactly one locked {name}")
        package = matches[0]
        require(
            package["version"] == SDK_VERSION
            and package.get("source") == sdk_source(pins[name])
            and "checksum" not in package,
            f"Unexpected lock entry for {name}: expected the exact SDK Git pin",
        )
    lock["package"] = [p for p in packages if p["name"] not in SDK_CRATES]
    return lock


def verify_resolution(metadata, revision):
    packages = metadata["packages"]
    nodes = {node["id"]: node for node in metadata["resolve"]["nodes"]}
    ids = set()
    for name in SDK_CRATES:
        matches = [p for p in packages if p["name"] == name]
        require(len(matches) == 1, f"Expected exactly one resolved {name}")
        package = matches[0]
        require(package["version"] == SDK_VERSION, f"Unexpected version of {name}")
        require(
            package["source"] == sdk_source(revision),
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
        dependencies = {
            dep["pkg"]
            for dep in nodes[owners[0]["id"]]["deps"]
            if {"kind": None, "target": None} in dep["dep_kinds"]
        }
        require(ids <= dependencies, f"{name} does not consume both pinned SDK crates")
        print(f"{name}: both technical dependencies resolve from {revision}", flush=True)


def verify_originals(backend, backend_revision, sdk):
    require(
        command("git", "rev-parse", "HEAD", cwd=backend, capture=True).strip()
        == backend_revision,
        "Backend checkout is not the pinned revision",
    )
    require(
        not command("git", "status", "--porcelain", "--untracked-files=no", cwd=backend, capture=True),
        "Original backend checkout has tracked changes",
    )
    require(
        not command("git", "status", "--porcelain", "--", "Cargo.lock", cwd=sdk, capture=True),
        "Original SDK lock differs from the committed Cargo.lock",
    )


def fixture_object(backend, *args):
    try:
        return subprocess.run(
            ["git", "--no-lazy-fetch", "--no-replace-objects", "cat-file", *args],
            cwd=backend, capture_output=True, timeout=10,
        )
    except (OSError, subprocess.TimeoutExpired) as error:
        raise SystemExit(f"Cannot read local backend Git objects: {error}") from error


def verify_fixtures(backend, revision, sdk):
    require(FULL_SHA.fullmatch(revision), "Expected a full backend Git SHA")
    commit = fixture_object(backend, "-t", revision)
    require(
        commit.returncode == 0 and commit.stdout == b"commit\n",
        f"Backend pin {revision} is not an available local commit; no fetch was attempted",
    )
    for label, path in SHARED_FIXTURES:
        blob = fixture_object(backend, "blob", f"{revision}:{path}")
        require(blob.returncode == 0, f"{label}: missing blob {path} at backend {revision}")
        try:
            sdk_bytes = (sdk / path).read_bytes()
        except OSError as error:
            raise SystemExit(f"{label}: cannot read SDK fixture {path}: {error}") from error
        require(sdk_bytes == blob.stdout, f"{label}: byte drift in {path} against backend {revision}")
        print(f"{label}: {path} matches backend {revision} byte for byte", flush=True)


def verify_adopted_envelope(workspace, sdk):
    gate = ["sh", "scripts/quality/check-nats-envelope.sh"]
    env = {**os.environ, "SDK_GIT": str(sdk)}
    subprocess.run(gate, cwd=workspace, env=env, check=True)

    envelope = workspace / ENVELOPE
    original = envelope.read_bytes()
    try:
        for case, changed_bytes, reason in (
            ("missing", None, f"[Errno 2] No such file or directory: '{ENVELOPE}'"),
            ("byte drift", original + b"\n", f"SHA-256 mismatch: {ENVELOPE}"),
        ):
            if changed_bytes is None:
                envelope.unlink()
            else:
                envelope.write_bytes(changed_bytes)
            result = subprocess.run(gate, cwd=workspace, env=env, capture_output=True, text=True)
            require(
                result.returncode == 1
                and f"NATS bundle verification failed: {reason}" in result.stderr.splitlines(),
                f"Backend envelope gate did not reject {case} as expected:\n"
                f"{result.stdout}{result.stderr}",
            )
            print(f"Backend envelope gate rejected {case}: {reason}", flush=True)
    finally:
        envelope.write_bytes(original)
    subprocess.run(gate, cwd=workspace, env=env, check=True)


def rehearse(backend, backend_revision, sdk, sdk_revision):
    # Only the disposable archive is edited. The original workspace remains untouched.
    with tempfile.TemporaryDirectory(prefix="erp4us-sdk-consumer-") as directory:
        root = Path(directory)
        archive = root / "backend.tar"
        workspace = root / "backend"
        workspace.mkdir()
        subprocess.run(
            ["git", "archive", "--format=tar", "-o", str(archive), backend_revision],
            cwd=backend, check=True,
        )
        with tarfile.open(archive) as source:
            source.extractall(workspace, filter="data")
        archive.unlink()
        lock = workspace / "Cargo.lock"
        before = lock_inventory(lock, prepare_manifest(workspace / "Cargo.toml", sdk_revision))
        candidate_pins = dict.fromkeys(SDK_CRATES, sdk_revision)
        # Reconcile the changed source IDs only in the disposable lock.
        command("cargo", "metadata", "--format-version", "1", cwd=workspace, capture=True)
        require(before == lock_inventory(lock, candidate_pins), "Unrelated dependency lock drift")
        reconciled = lock.read_bytes()
        metadata = json.loads(command(
            "cargo", "metadata", "--locked", "--format-version", "1",
            cwd=workspace, capture=True,
        ))
        verify_resolution(metadata, sdk_revision)
        verify_adopted_envelope(workspace, sdk)
        require(reconciled == lock.read_bytes(), "Disposable lock changed after envelope gate")
        command(
            sys.executable, "-B", str(sdk / "tests/contracts/owner_envelope_compatibility.py"),
            str(workspace), cwd=workspace,
        )
        owner_packages = [arg for owner in OWNERS for arg in ("-p", owner)]
        command("cargo", "test", "--locked", *owner_packages, cwd=workspace)
        require(reconciled == lock.read_bytes(), "Disposable lock changed after owner tests")
        print("Pinned consumer unit-test rehearsal passed.", flush=True)
        # Reuse the pinned backend's existing isolated Mongo/JetStream proof.
        # It checks the three exact ignored tests, scope and broker restart.
        command(sys.executable, "tests/integration/joined_dispatch.py", cwd=workspace)
        metadata = json.loads(command(
            "cargo", "metadata", "--locked", "--format-version", "1",
            cwd=workspace, capture=True,
        ))
        require(reconciled == lock.read_bytes(), "Disposable lock changed after live proof")
        verify_resolution(metadata, sdk_revision)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("backend", type=Path)
    parser.add_argument("backend_revision")
    parser.add_argument("sdk_revision", nargs="?")
    parser.add_argument(
        "--fixtures-only", action="store_true",
        help="compare SDK files with pinned local backend Git blobs without network or runtime tests",
    )
    args = parser.parse_args()
    backend = args.backend.resolve()
    sdk = Path(__file__).resolve().parents[2]
    if args.fixtures_only:
        if args.sdk_revision is not None:
            parser.error("--fixtures-only compares the current SDK files; omit sdk_revision")
        verify_fixtures(backend, args.backend_revision, sdk)
        return
    if args.sdk_revision is None:
        parser.error("sdk_revision is required for the full rehearsal")
    for revision in (args.backend_revision, args.sdk_revision):
        require(FULL_SHA.fullmatch(revision), "Expected a full Git SHA")
    verify_originals(backend, args.backend_revision, sdk)
    verify_fixtures(backend, args.backend_revision, sdk)
    try:
        rehearse(backend, args.backend_revision, sdk, args.sdk_revision)
    finally:
        verify_originals(backend, args.backend_revision, sdk)
    print("Pinned consumer joined dispatch rehearsal passed; original checkouts verified.", flush=True)


if __name__ == "__main__":
    main()
