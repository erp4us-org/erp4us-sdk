"""Rehearse the partial fulfillment clients from an exact SDK revision."""

import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import shutil
import subprocess
from tempfile import TemporaryDirectory
import tomllib
from uuid import uuid4

from async_owner_reads import registry_packages
from consumer import FULL_SHA, SDK_URL, backend_blob, command, require, sdk_source
from sales_order_workflow import catalog_environment, seed_catalogs
from warehouse_workflow import WAREHOUSES, exchange, owner_http, replica_set
from workspace_session import identity_fixture

OWNER = "00cc878317a2c984f1fedaaff316ad1686b99f8f"
OWNER_LOCK = "f4f5c8f42a3ceec76091eee66fac39c3182236ee76a71ba01648f940b7a16bf7"
SDK = Path(__file__).resolve().parents[2]
PACKAGES = {"erp4us-owner-http", "erp4us-partner-catalog", "erp4us-sales", "erp4us-warehouse"}


def build_consumer(owner, revision, root):
    require(FULL_SHA.fullmatch(revision), "Expected an exact SDK Git SHA")
    owner_lock = backend_blob(owner, OWNER, "Cargo.lock")
    require(sha256(owner_lock).hexdigest() == OWNER_LOCK, "Partial fulfillment Backend lock digest mismatch")
    deps = tomllib.loads(backend_blob(owner, OWNER, "Cargo.toml").decode())["workspace"]["dependencies"]
    tokio, = (package["version"] for package in tomllib.loads(owner_lock.decode())["package"]
              if package["name"] == "tokio")
    (root / "Cargo.toml").write_text(f"""
[package]
name = "partial-fulfillment-proof"
version = "0.0.0"
edition = "2024"
publish = false

[dependencies]
erp4us-owner-http = {{ git = "{SDK_URL}", rev = "{revision}", features = ["hyper-transport"] }}
erp4us-sales = {{ git = "{SDK_URL}", rev = "{revision}" }}
erp4us-warehouse = {{ git = "{SDK_URL}", rev = "{revision}" }}
serde = {{ version = {json.dumps(deps["serde"]["version"])}, features = ["derive"] }}
serde_json = {json.dumps(deps["serde_json"])}
tokio = {{ version = "={tokio}", features = ["macros", "rt"] }}
uuid = {{ version = {json.dumps(deps["uuid"]["version"])}, features = ["serde", "v4"] }}
""", encoding="utf-8")
    lock = root / "Cargo.lock"
    lock.write_bytes(owner_lock)
    (root / "rust-toolchain.toml").write_bytes(backend_blob(owner, OWNER, "rust-toolchain.toml"))
    src = root / "src"
    src.mkdir()
    shutil.copyfile(Path(__file__).with_name("partial_fulfillment_client.rs"), src / "main.rs")
    name = "partial-fulfillment-v1.json"
    shutil.copyfile(SDK / "contracts/examples" / name, src / name)

    command("cargo", "metadata", "--format-version", "1", cwd=root, capture=True)
    reconciled = lock.read_bytes()
    before, after = (tomllib.loads(data.decode()) for data in (owner_lock, reconciled))
    require(registry_packages(after) <= registry_packages(before), "Unexpected Backend registry lock drift")
    expected = {(name, sdk_source(revision)) for name in PACKAGES}
    git_packages = {(pkg["name"], pkg["source"]) for pkg in after["package"] if pkg.get("source", "").startswith("git+")}
    require(git_packages == expected, "Unexpected SDK Git sources in the consumer lock")
    metadata = json.loads(command("cargo", "metadata", "--locked", "--format-version", "1", cwd=root, capture=True))
    require({(pkg["name"], pkg["source"]) for pkg in metadata["packages"] if pkg["name"] in PACKAGES} == expected,
            "Locked metadata did not resolve the exact SDK revision")
    command("cargo", "test", "--locked", cwd=root)
    output = command("cargo", "build", "--locked", "--message-format", "json", cwd=root, capture=True)
    executable, = (message["executable"] for message in map(json.loads, output.splitlines())
                   if message.get("reason") == "compiler-artifact" and message.get("executable"))
    require(lock.read_bytes() == reconciled, "Consumer lock changed during verification")
    print(f"Verified the locked consumer against Backend {OWNER} and SDK {revision}.", flush=True)
    return Path(executable)


def exercise(owner, bins, executable, scratch, uris, seed_opening_stock):
    identity, auth = identity_fixture(owner, scratch)
    policy = json.loads((auth / "identity-policy.json").read_bytes())
    operator = "synthetic-admission-operator"
    scope = {"tenant_id": identity.TENANT, "organization_id": identity.ORGANIZATION}
    foreign_scopes = [scope | {"organization_id": identity.OTHER_ORGANIZATION},
                      scope | {"tenant_id": identity.OTHER_TENANT}]

    def bearer(subject):
        return identity.token(subject=subject, key=auth / "issuer-test.key")

    identity.DIRECTORY = auth
    env = catalog_environment(identity, uris, scratch)
    env.update(INVENTORY_MONGO_URI=uris["inventory"], ERP4US_PARTIAL_FULFILLMENT_REFERENCE="1")
    seed_catalogs(bins / "master-data", bins / "manufacturing", env)
    provision = subprocess.run([bins / "inventory", "provision-warehouse"], env=env,
                               capture_output=True, timeout=35)
    require(provision.returncode == 0, "Inventory warehouse provisioning failed")
    headers = {"X-Erp4us-Tenant": identity.TENANT, "X-Erp4us-Organization": identity.ORGANIZATION}
    writer_token = bearer("synthetic-writer")
    operator_token = bearer(operator)

    with owner_http([bins / "master-data"], env, port=8080) as mdm_port, \
         owner_http([bins / "manufacturing"], env, port=8090), \
         owner_http([bins / "sales"], env) as sales_port:
        inventory_env = env | {"INVENTORY_SALES_ADMISSION_PEER": f"127.0.0.1:{sales_port}"}
        with owner_http([bins / "inventory", "serve"], inventory_env) as inventory_port:
            customers = exchange(mdm_port, {"method": "GET", "path": "/v1/partners",
                                            "query": {"role": "customer", "after": "BZ"}},
                                 headers, writer_token)
            assert customers["status"] == 200
            customer = next(row["id"] for row in customers["body"]["items"] if row["code"] == "CUS-ATLAS")

            def post(path, body):
                reply = exchange(inventory_port, {"method": "POST", "path": path, "body": body},
                                 headers, operator_token)
                assert reply["status"] == 201, f"Inventory setup returned {reply['status']} for {path}"
                return reply["body"]

            def warehouse(code, stock):
                site = post(WAREHOUSES, {"code": code, "name": code})
                path = f"{WAREHOUSES}/{site['id']}"
                location = post(path + "/locations", {"code": "A", "name": "Bin A",
                                                      "parent_id": None, "expected_revision": site["revision"]})
                revision = location["warehouse_revision"]
                for sku, quantity in stock.items():
                    # The reviewed owner fixture seeds opening pool stock.
                    # Placement moves those pieces into a bin; it cannot create stock.
                    seed_opening_stock({
                        "tenantId": identity.TENANT, "organizationId": identity.ORGANIZATION,
                        "warehouseId": site["id"], "catalogSku": sku, "productRevision": "A", "unit": "EA",
                    }, int(quantity))
                    post(path + "/stock-placements", {
                        "movement_id": str(uuid4()), "location_id": location["id"], "expected_revision": revision,
                        "sku": sku, "revision": "A", "direction": "put_away", "quantity": quantity,
                    })
                return {"warehouse": site["id"], "bin": location["id"], "revision": revision}

            fixture = {
                "scope": scope, "foreign_scopes": foreign_scopes, "customer": customer,
                "sales": f"127.0.0.1:{sales_port}", "inventory": f"127.0.0.1:{inventory_port}",
                "writer": "Bearer " + writer_token, "operator": "Bearer " + operator_token,
                "operator_actor": policy["principals"][operator]["actor_id"],
                "shipping": warehouse("SDK-SHIPPING", {"NM-1000": "6", "NM-2000": "3"}),
                "source": warehouse("SDK-SOURCE", {"NM-1000": "4"}),
            }
            subprocess.run([executable], input=json.dumps(fixture), text=True, check=True, timeout=90)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("owner", type=Path, help="Local Git repository containing the pinned Backend")
    parser.add_argument("sdk_revision", help="Exact SDK Git SHA")
    parser.add_argument("--owner-binaries", type=Path,
                        help="Directory containing the four owners built from the pinned Backend lock")
    args = parser.parse_args()
    owner = args.owner.resolve()
    with TemporaryDirectory(prefix="partial-fulfillment-") as directory:
        scratch = Path(directory)
        consumer = build_consumer(owner, args.sdk_revision, scratch)
        if args.owner_binaries:
            require(command("git", "rev-parse", "HEAD", cwd=owner, capture=True).strip() == OWNER,
                    "Live proof requires the pinned Backend checkout")
            require(not command("git", "status", "--porcelain", cwd=owner, capture=True),
                    "Live proof requires a clean Backend checkout")
            with replica_set(extra_owners=("manufacturing",)) as (_, uris, db):
                def seed_opening_stock(key, quantity):
                    db(f"dbi.balances.insertOne({{_id:{json.dumps(key)}, available:NumberInt({quantity}),"
                       f"onHand:NumberInt({quantity}), expected:NumberInt(0), schemaVersion:NumberInt(1)}});")

                exercise(owner, args.owner_binaries, consumer, scratch, uris, seed_opening_stock)
            require(sha256((owner / "Cargo.lock").read_bytes()).hexdigest() == OWNER_LOCK, "Backend lock drift")
