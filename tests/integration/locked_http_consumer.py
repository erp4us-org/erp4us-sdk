"""Build a standalone HTTP consumer from an exact SDK Git revision."""

from hashlib import sha256
import json
from pathlib import Path
import shutil
import tomllib

from async_owner_reads import registry_packages
from consumer import FULL_SHA, SDK_URL, backend_blob, command, require, sdk_crate_version, sdk_source

SDK = Path(__file__).resolve().parents[2]


def build_http_consumer(owner, owner_revision, owner_digest, revision, root, source, name, crates,
                        *, features=None, build_environment=None, additional_sources=()):
    require(FULL_SHA.fullmatch(revision), "Expected an exact SDK Git SHA")
    sdk_lock = backend_blob(SDK, revision, "Cargo.lock")
    require((SDK / "Cargo.lock").read_bytes() == sdk_lock, "SDK lock differs from the Git pin")
    sdk_versions = {
        crate: sdk_crate_version(SDK, revision, crate)
        for crate in ("erp4us-owner-http", *crates)
    }
    owner_lock = backend_blob(owner, owner_revision, "Cargo.lock")
    require(sha256(owner_lock).hexdigest() == owner_digest, "Owner lock digest mismatch")
    before = tomllib.loads(owner_lock.decode())
    versions = {pkg["name"]: pkg["version"] for pkg in before["package"]}
    features = features or {}
    git_dependencies = []
    for crate in crates:
        flags = f", features = {json.dumps(features[crate])}" if crate in features else ""
        git_dependencies.append(
            f'{crate} = {{ git = "{SDK_URL}", rev = "{revision}", version = "{sdk_versions[crate]}"{flags} }}'
        )
    dependencies = "\n".join(git_dependencies)
    (root / "Cargo.toml").write_text(f"""
[package]
name = "{name}"
version = "0.0.0"
edition = "2024"
publish = false

[dependencies]
erp4us-owner-http = {{ git = "{SDK_URL}", rev = "{revision}", version = "{sdk_versions['erp4us-owner-http']}", features = ["hyper-transport"] }}
{dependencies}
serde = {{ version = "={versions['serde']}", features = ["derive"] }}
serde_json = "={versions['serde_json']}"
tokio = {{ version = "={versions['tokio']}", features = ["rt", "net", "time"] }}
uuid = "={versions['uuid']}"
""", encoding="utf-8")
    lock = root / "Cargo.lock"
    lock.write_bytes(owner_lock)
    (root / "rust-toolchain.toml").write_bytes(backend_blob(owner, owner_revision, "rust-toolchain.toml"))
    (root / "src").mkdir()
    shutil.copyfile(source, root / "src/main.rs")
    for path in additional_sources:
        shutil.copyfile(path, root / "src" / path.name)
    command("cargo", "metadata", "--format-version", "1", cwd=root, capture=True)
    reconciled = lock.read_bytes()
    after = tomllib.loads(reconciled.decode())
    require(registry_packages(after) <= registry_packages(before), "Unexpected owner registry lock drift")
    pins = {(crate, version, sdk_source(revision)) for crate, version in sdk_versions.items()}
    require({(p["name"], p["version"], p["source"]) for p in after["package"] if p.get("source", "").startswith("git+")}
            == pins, "Unexpected Git packages in HTTP consumer lock")
    metadata = json.loads(command("cargo", "metadata", "--locked", "--format-version", "1", cwd=root, capture=True))
    require({(p["name"], p["version"], p["source"]) for p in metadata["packages"] if p["name"].startswith("erp4us-")}
            == pins, "Locked metadata did not resolve the exact SDK revision")
    env = build_environment(root) if build_environment else None
    output = command("cargo", "build", "--locked", "--message-format", "json", cwd=root, capture=True, env=env)
    executable, = (message["executable"] for message in map(json.loads, output.splitlines())
                   if message.get("reason") == "compiler-artifact" and message.get("executable"))
    print(f"Built {name} from SDK {revision}; lock SHA-256 {sha256(reconciled).hexdigest()}.", flush=True)
    return Path(executable), reconciled
