"""Verify an exact Git consumer of Registry v1.1; optionally run it against the real owner."""

import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import shutil
import subprocess
from tempfile import TemporaryDirectory
from time import monotonic, sleep
import tomllib

from async_owner_reads import registry_packages
from consumer import FULL_SHA, SDK_URL, backend_blob, command, require, sdk_source
from warehouse_workflow import COMPOSE, replica_set
from workspace_session import identity_fixture, read, write


OWNER = "2f374404ce21b405cd0099e9145c2f76b3d0694e"
OWNER_LOCK = "76d43016f755f8889fe1a5126c591b8e76a18909072206ea132fe43fbe233a4b"
SDK = Path(__file__).resolve().parents[2]
FIXTURE = "/tmp/registry-model-policy"
EXEC = COMPOSE + ["exec", "-T", "--user", "10001:10001"]
ADMIN = "registry.workspace-model.admin"
WRITE = "registry.workspace-model.policy.write"


def build_consumer(owner, revision, root, *, live):
    require(FULL_SHA.fullmatch(revision), "Expected an exact SDK Git SHA")
    owner_lock = backend_blob(owner, OWNER, "Cargo.lock")
    require(sha256(owner_lock).hexdigest() == OWNER_LOCK, "Registry owner lock digest mismatch")
    owner_manifest = tomllib.loads(backend_blob(owner, OWNER, "Cargo.toml").decode())
    registry_manifest = tomllib.loads(backend_blob(owner, OWNER, "services/registry/Cargo.toml").decode())
    deps = owner_manifest["workspace"]["dependencies"]
    tokio = registry_manifest["dependencies"]["tokio"]["version"]
    (root / "Cargo.toml").write_text(f"""
[package]
name = "registry-model-policy-proof"
version = "0.0.0"
edition = "2024"
publish = false

[features]
default = ["hyper-transport"]
hyper-transport = ["erp4us-registry-models/hyper-transport"]

[dependencies]
erp4us-registry-models = {{ git = "{SDK_URL}", rev = "{revision}", version = "0.1.0" }}
serde_json = {json.dumps(deps["serde_json"])}
tokio = {{ version = "{tokio}", features = ["io-util", "macros", "net", "rt", "time"] }}
uuid = {json.dumps(deps["uuid"]["version"])}
""", encoding="utf-8")
    lock = root / "Cargo.lock"
    lock.write_bytes(owner_lock)
    (root / "rust-toolchain.toml").write_bytes(backend_blob(owner, OWNER, "rust-toolchain.toml"))
    shutil.copytree(SDK / "crates/erp4us-registry-models/tests", root / "tests")
    if live:
        (root / "src").mkdir()
        shutil.copyfile(Path(__file__).with_name("registry_model_policy_adapter.rs"), root / "src/main.rs")

    command("cargo", "metadata", "--format-version", "1", cwd=root, capture=True)
    reconciled = lock.read_bytes()
    before, after = (tomllib.loads(data.decode()) for data in (owner_lock, reconciled))
    require(registry_packages(after) <= registry_packages(before), "Unexpected owner registry lock drift")
    packages = {"erp4us-registry-models", "erp4us-owner-http"}
    expected = {(name, sdk_source(revision)) for name in packages}
    sources = {
        (pkg["name"], pkg["source"]) for pkg in after["package"] if pkg.get("source", "").startswith("git+")
    }
    require(sources == expected, "Consumer lock did not resolve both SDK packages at the exact revision")
    metadata = json.loads(command("cargo", "metadata", "--locked", "--format-version", "1",
                                  cwd=root, capture=True))
    require({(pkg["name"], pkg["source"]) for pkg in metadata["packages"] if pkg["name"] in packages}
            == expected, "Locked metadata did not resolve both SDK packages at the exact revision")
    command("cargo", "test", "--locked", cwd=root)
    if live:
        output = command("cargo", "build", "--locked", "--message-format", "json", cwd=root, capture=True)
        executable, = (
            msg["executable"] for msg in map(json.loads, output.splitlines())
            if msg.get("reason") == "compiler-artifact" and msg.get("executable")
        )
    require(lock.read_bytes() == reconciled, "Consumer lock changed during verification")
    print(f"Verified the locked model policy consumer against owner {OWNER} and SDK {revision}.", flush=True)
    return Path(executable) if live else None


def prepare(owner, root):
    identity, auth = identity_fixture(owner, root)
    scopes = [{"tenant_id": tenant, "organization_id": org} for tenant, org in (
        (identity.TENANT, identity.ORGANIZATION),
        (identity.OTHER_TENANT, identity.ORGANIZATION),
        (identity.TENANT, identity.OTHER_ORGANIZATION),
    )]
    policy_path = auth / "identity-policy.json"
    policy = read(policy_path)
    for subject, permissions in [
        ("synthetic-writer", [ADMIN, WRITE]),
        ("synthetic-reader", [ADMIN]),
        ("synthetic-editor", [WRITE]),
    ]:
        policy["principals"][subject]["grants"] = [scope | {"permissions": permissions} for scope in scopes]
    write(policy_path, policy)
    observer_bundle = owner / "tests/integration/fixtures/observer-bundle/examples/article-observer/bundle-v1.json"
    write(root / "approval.json", {
        "publisherId": "synthetic:sdk-publisher",
        "bundleSha256": sha256(observer_bundle.read_bytes()).hexdigest(),
        "tenantId": identity.TENANT, "organizationId": identity.ORGANIZATION,
        "operatorActorId": identity.ACTOR,
    })
    profile = {
        "capability": "text", "loopback_mock": True, "json_mode": True, "cost": "free",
        "openai": {"endpoint": "127.0.0.1:9", "model": "synthetic-policy", "max_input_tokens": 4096},
    }
    write(root / "workspace.json", {
        "master_data": "127.0.0.1:9",
        "inventory": "127.0.0.1:9",
        "model": {
            "scope": {"tenant": identity.TENANT, "organization": identity.ORGANIZATION},
            "egress": "loopback_no_upstream", "calls_per_minute": 10,
            "assistant": {"limits": {"model_calls_per_minute": 5}}, "editable_assistant": True,
            "profiles": {key: profile for key in ("local-assistant", "local-reasoning", "storage-rejected")}
                        | {"embedding-only": {"capability": "embedding"}},
            "budget": {"monthly_limit_micro_eur": 7000, "ledger_file": f"{FIXTURE}/ledger.json"},
        },
    })

    def bearer(subject):
        return "Bearer " + identity.token(subject=subject, key=auth / "issuer-test.key")

    return auth, {
        "scope": scopes[0], "other_tenant": scopes[1], "other_organization": scopes[2],
        "writer": bearer("synthetic-writer"), "reader": bearer("synthetic-reader"),
        "write_only": bearer("synthetic-editor"),
    }


def start_registry(port, uri, *, editable):
    settings = {
        "ERP4US_REGISTRY_PORT": str(port),
        "ERP4US_REGISTRY_MONGO_URI": uri,
        "ERP4US_IDENTITY_POLICY": f"{FIXTURE}/identity-policy.json",
        "ERP4US_ISSUER_JWKS": f"{FIXTURE}/issuer-jwks.json",
        "ERP4US_OBSERVER_APPROVAL": f"{FIXTURE}/approval.json",
    }
    if editable:
        settings["ERP4US_WORKSPACE_INTENT_CONFIG"] = f"{FIXTURE}/workspace.json"
    args = [arg for key in settings for arg in ("-e", key)]
    # Keep the generated MongoDB credential out of command arguments and logs.
    env = os.environ | settings
    process = [*args, "mongo", f"{FIXTURE}/registry"]
    if editable:
        subprocess.run(EXEC + process + ["provision-model-ledger"], env=env, check=True, timeout=15)
    subprocess.run(EXEC + ["--detach"] + process, env=env, check=True, timeout=15)
    deadline = monotonic() + 25
    while monotonic() < deadline:
        ready = subprocess.run(
            EXEC + ["mongo", "bash", "-c", 'exec 3<>/dev/tcp/127.0.0.1/"$1"', "--", str(port)],
            capture_output=True, timeout=3,
        )
        if ready.returncode == 0:
            return
        sleep(0.25)
    raise AssertionError(f"Registry policy fixture on loopback port {port} did not start")


def live_proof(owner, registry, consumer, root):
    require(command("git", "rev-parse", "HEAD", cwd=owner, capture=True).strip() == OWNER,
            "Live evidence requires the exact Registry checkout")
    require(not command("git", "status", "--porcelain", cwd=owner, capture=True),
            "Live Registry checkout must be clean")
    require(sha256((owner / "Cargo.lock").read_bytes()).hexdigest() == OWNER_LOCK, "Registry lock drift")
    auth, credentials = prepare(owner, root)
    with replica_set(extra_owners=("registry",)) as (port, uris, db):
        db('dbi.createCollection("workspace_model_policy_v1", '
           '{validator: {"selection.routes.assistant": {$ne: "storage-rejected"}}});', owner="registry")
        subprocess.run(EXEC + ["mongo", "mkdir", FIXTURE], check=True, timeout=15)
        for path, target in [
            (registry, "registry"), (consumer, "consumer"),
            (root / "workspace.json", "workspace.json"), (root / "approval.json", "approval.json"),
            (auth / "identity-policy.json", "identity-policy.json"), (auth / "issuer-jwks.json", "issuer-jwks.json"),
        ]:
            subprocess.run(COMPOSE + ["cp", str(path.resolve()), f"mongo:{FIXTURE}/{target}"],
                           check=True, timeout=30)
        subprocess.run(COMPOSE + ["exec", "-T", "mongo", "chmod", "0555", f"{FIXTURE}/registry",
                                  f"{FIXTURE}/consumer"], check=True, timeout=15)
        uri = uris["registry"].replace(f"127.0.0.1:{port}", "127.0.0.1:27017", 1)
        start_registry(8080, uri, editable=False)
        start_registry(8081, uri, editable=True)
        subprocess.run(EXEC + ["mongo", f"{FIXTURE}/consumer"], input=json.dumps(credentials),
                       text=True, check=True, timeout=60)
    require(sha256((owner / "Cargo.lock").read_bytes()).hexdigest() == OWNER_LOCK, "Registry lock drift")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("owner", type=Path, help="Local Git repository containing the pinned owner")
    parser.add_argument("sdk_revision", help="Exact public SDK Git revision")
    parser.add_argument("--registry", type=Path, help="Registry binary built with the pinned owner lock")
    args = parser.parse_args()
    with TemporaryDirectory(prefix="policy-consumer-") as directory:
        root = Path(directory)
        owner = args.owner.resolve()
        consumer = build_consumer(owner, args.sdk_revision, root, live=args.registry is not None)
        if args.registry:
            live_proof(owner, args.registry, consumer, root)
