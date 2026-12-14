"""Prove pinned SDK consumption without modifying the upstream checkout."""

import argparse
import copy
from hashlib import sha256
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
REGISTRY = "registry+https://github.com/rust-lang/crates.io-index"
INVENTORY_MANIFEST = "services/inventory/Cargo.toml"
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


def command(*args, cwd, capture=False, env=None):
    return subprocess.run(
        args, cwd=cwd, check=True, text=True, stdout=subprocess.PIPE if capture else None, env=env
    ).stdout


def sdk_source(revision):
    return f"git+{SDK_URL}?rev={revision}#{revision}"


def sdk_crate_version(sdk, revision, crate):
    manifest = backend_blob(sdk, revision, f"crates/{crate}/Cargo.toml")
    return tomllib.loads(manifest.decode())["package"]["version"]


def reconcile_coupled_sdk_pins(manifest, lock, old_pin, revision, sdk):
    """Reconcile the ten coupled pins in the disposable Manufacturing/Sales fixtures."""
    old_revision = f'rev = "{old_pin}"'
    old_source = sdk_source(old_pin)
    require(manifest.count(old_revision) == 10, "Expected the ten coupled SDK declarations")
    require(lock.count(old_source) == 10, "Expected the ten coupled SDK lock entries")
    for crate, suffix in (("erp4us-service-runtime", ","), ("erp4us-procurement", " }")):
        old_version = 'version = "0.1.0"'
        dependency = f'{crate} = {{ git = "{SDK_URL}", {old_revision}, {old_version}{suffix}'
        package = f'name = "{crate}"\n{old_version}\nsource = "{old_source}"'
        require(manifest.count(dependency) == lock.count(package) == 1,
                f"Expected the reviewed {crate} dependency and lock entry")
        version = f'version = "{sdk_crate_version(sdk, revision, crate)}"'
        manifest = manifest.replace(dependency, dependency.replace(old_version, version))
        lock = lock.replace(package, package.replace(old_version, version))
    return (manifest.replace(old_revision, f'rev = "{revision}"'),
            lock.replace(old_source, sdk_source(revision)))


def rewrite_sdk_pins(original, revision):
    require(FULL_SHA.fullmatch(revision), "Expected a full SDK Git SHA")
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
    return updated, pins


def prepare_manifest(path, revision):
    updated, pins = rewrite_sdk_pins(path.read_bytes().decode("utf-8"), revision)
    path.write_bytes(updated.encode("utf-8"))
    return pins


def normalize_sdk_sources(lock, pins):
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
        del package["source"]
    return lock


def lock_inventory(path, pins):
    return normalize_sdk_sources(tomllib.loads(path.read_text(encoding="utf-8")), pins)


def verify_serde_json_lock_transition(before, after):
    old_json = [p for p in before["package"] if p["name"] == "serde_json"]
    require(len(old_json) == 1, "Expected one baseline serde_json lock entry")
    package = old_json[0]
    require(
        package["version"] == "1.0.150"
        and package["source"] == REGISTRY
        and package["checksum"] == "e8014e44b4736ed0538adeecded0fce2a272f22dc9578a7eb6b2d9993c74cfb9"
        and "indexmap" in package["dependencies"]
        and not any(p["name"] == "foldhash" for p in before["package"]),
        "Unexpected baseline serde_json lock or preserve_order dependencies",
    )
    foldhash = [p for p in after["package"] if p["name"] == "foldhash"]
    require(foldhash == [{
        "name": "foldhash", "version": "0.2.0", "source": REGISTRY,
        "checksum": "77ce24cb58228fbb8aa041425bb1050850ac19177686ea6e0f41a70416f56fdb",
    }], "Expected exactly the foldhash dependency required by preserve_order")
    package["version"] = "1.0.157"
    package["checksum"] = "debc07d7854b58dfc9e9b75c1ed833dbc8fa7e5a1458fc0c7e33d217567eb9cc"
    package["dependencies"].insert(0, "foldhash")
    after["package"].remove(foldhash[0])
    require(before == after, "Unexpected lock drift in the serde_json dependency transition")


def backend_blob(backend, revision, path):
    blob = fixture_object(backend, "blob", f"{revision}:{path}")
    require(blob.returncode == 0, f"Missing Backend blob {path} at {revision}")
    return blob.stdout


def verify_dependency_transition(backend, baseline, candidate, sdk_revision):
    paths = ("Cargo.toml", INVENTORY_MANIFEST, "Cargo.lock")
    changed = command("git", "diff", "--name-only", baseline, candidate, cwd=backend, capture=True)
    require(sorted(changed.splitlines()) == sorted(paths),
            "Unexpected files in the Backend dependency transition")
    require(not command("git", "diff", "--summary", baseline, candidate, cwd=backend, capture=True),
            "Unexpected file mode or type changes in the Backend dependency transition")
    original_manifest = command("git", "show", f"{baseline}:Cargo.toml", cwd=backend, capture=True)
    root_manifest, old_pins = rewrite_sdk_pins(original_manifest, sdk_revision)
    inventory_manifest = command(
        "git", "show", f"{baseline}:{INVENTORY_MANIFEST}", cwd=backend, capture=True,
    )
    for path, manifest in (("Cargo.toml", root_manifest), (INVENTORY_MANIFEST, inventory_manifest)):
        updated, count = re.subn(
            r'^serde_json = "=1\.0\.150"$', 'serde_json = "=1.0.157"', manifest, flags=re.MULTILINE,
        )
        require(count == 1 and backend_blob(backend, candidate, path) == updated.encode("utf-8"),
                f"Unexpected serde_json pin or manifest drift: {path}")
    original_lock = command("git", "show", f"{baseline}:Cargo.lock", cwd=backend, capture=True)
    before = normalize_sdk_sources(tomllib.loads(original_lock), old_pins)
    after = normalize_sdk_sources(
        tomllib.loads(backend_blob(backend, candidate, "Cargo.lock").decode("utf-8")),
        dict.fromkeys(SDK_CRATES, sdk_revision),
    )
    verify_serde_json_lock_transition(before, after)
    print("Verified the exact Backend SDK and serde_json dependency transition.", flush=True)


def verify_resolution(metadata, revision, *, workspace_intent=False):
    packages = metadata["packages"]
    nodes = {node["id"]: node for node in metadata["resolve"]["nodes"]}
    ids = {}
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
        ids[name] = package["id"]
    consumers = {name: SDK_CRATES for name in OWNERS}
    if workspace_intent:
        consumers.update({"registry": ("erp4us-identity",), "master-data": SDK_CRATES})
    for name, crates in consumers.items():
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
        require({ids[crate] for crate in crates} <= dependencies,
                f"{name} does not consume the expected pinned SDK crates")
        print(f"{name}: {', '.join(crates)} resolve from {revision}", flush=True)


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


def rehearse(backend, backend_revision, sdk, sdk_revision, transition=None, reviewed_main=None):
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
        if transition:
            baseline, dependency_revision = transition
            transition_candidate = backend_revision
            if reviewed_main:
                transition_candidate, lock_digest = reviewed_main
                require(sha256(lock.read_bytes()).hexdigest() == lock_digest,
                        "Archived Cargo.lock does not match the reviewed Backend main lock")
                for path in ("Cargo.toml", INVENTORY_MANIFEST):
                    require((workspace / path).read_bytes() == backend_blob(backend, transition_candidate, path),
                            f"Backend main changed the reviewed dependency declaration: {path}")
            verify_dependency_transition(backend, baseline, transition_candidate, dependency_revision)
            original_lock = lock.read_bytes()
            metadata = json.loads(command(
                "cargo", "metadata", "--locked", "--format-version", "1",
                cwd=workspace, capture=True,
            ))
            verify_resolution(metadata, dependency_revision, workspace_intent=bool(reviewed_main))
            require(original_lock == lock.read_bytes(), "Reviewed Backend lock changed during resolution")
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
        verify_resolution(metadata, sdk_revision, workspace_intent=bool(reviewed_main))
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
        if reviewed_main:
            command("cargo", "build", "--locked", "-p", "registry", "-p", "master-data", cwd=workspace)
            command(sys.executable, "-B", str(sdk / "tests/integration/novamotion_workspace.py"),
                    cwd=workspace)
        metadata = json.loads(command(
            "cargo", "metadata", "--locked", "--format-version", "1",
            cwd=workspace, capture=True,
        ))
        require(reconciled == lock.read_bytes(), "Disposable lock changed after live proof")
        verify_resolution(metadata, sdk_revision, workspace_intent=bool(reviewed_main))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("backend", type=Path)
    parser.add_argument("backend_revision")
    parser.add_argument("sdk_revision", nargs="?")
    parser.add_argument(
        "--dependency-transition", nargs=2, metavar=("BACKEND_BASE", "SDK_DEPENDENCY_SHA"),
        help="verify the coordinated serde_json lock and manifest delta before the exact-head rehearsal",
    )
    parser.add_argument(
        "--reviewed-main", nargs=2, metavar=("TRANSITION_CANDIDATE", "BACKEND_LOCK_SHA256"),
        help="retain the historical transition check, verify the reviewed main lock and run the workspace probe",
    )
    parser.add_argument(
        "--fixtures-only", action="store_true",
        help="compare SDK files with pinned local backend Git blobs without network or runtime tests",
    )
    args = parser.parse_args()
    backend = args.backend.resolve()
    sdk = Path(__file__).resolve().parents[2]
    if args.reviewed_main and not args.dependency_transition:
        parser.error("--reviewed-main requires --dependency-transition")
    if args.fixtures_only:
        if args.sdk_revision is not None or args.dependency_transition:
            parser.error("--fixtures-only does not take an SDK revision or dependency transition")
        verify_fixtures(backend, args.backend_revision, sdk)
        return
    if args.sdk_revision is None:
        parser.error("sdk_revision is required for the full rehearsal")
    for revision in (args.backend_revision, args.sdk_revision, *(args.dependency_transition or ())):
        require(FULL_SHA.fullmatch(revision), "Expected a full Git SHA")
    if args.reviewed_main:
        candidate, digest = args.reviewed_main
        require(FULL_SHA.fullmatch(candidate) and re.fullmatch(r"[0-9a-f]{64}", digest),
                "Expected a full transition candidate SHA and Backend lock SHA-256")
    require(command("git", "rev-parse", "HEAD", cwd=sdk, capture=True).strip() == args.sdk_revision,
            "SDK checkout is not the exact candidate revision")
    verify_originals(backend, args.backend_revision, sdk)
    verify_fixtures(backend, args.backend_revision, sdk)
    try:
        rehearse(backend, args.backend_revision, sdk, args.sdk_revision,
                 args.dependency_transition, args.reviewed_main)
    finally:
        verify_originals(backend, args.backend_revision, sdk)
    print("Pinned consumer joined dispatch rehearsal passed; original checkouts verified.", flush=True)


if __name__ == "__main__":
    main()
