"""Verify the exact SDK Git consumer against the pinned Sales and MongoDB owner."""

import argparse
from hashlib import sha256
from http.client import HTTPConnection
import json
from pathlib import Path
import shutil
import socket
import subprocess
import sys
from tempfile import TemporaryDirectory
import tomllib
from urllib.parse import urlencode
from uuid import uuid4

from async_owner_reads import registry_packages
from consumer import FULL_SHA, SDK_URL, backend_blob, command, require, sdk_source
from sales_order_workflow import catalog_environment, seed_catalogs
from warehouse_workflow import COMPOSE, exchange, owner_http, replica_set
from workspace_session import identity_fixture

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "contracts"))
from sales_order_directory import OWNER, validators

OWNER_LOCK = "2eb3e830f2677f37249bcc224010f1361111c71067def25c271bc764c9c2dd5d"
PACKAGES = {"erp4us-owner-http", "erp4us-partner-catalog", "erp4us-sales"}
ORDERS = "/v1/sales/orders"
PARTIAL = "/v1/sales/partial-orders"
LEGACY_DIRECTORY = "/v1/sales/order-directory"
EMPTY = {"items": [], "next_after": None}


def build_consumer(owner, revision, root):
    require(FULL_SHA.fullmatch(revision), "Expected an exact SDK Git SHA")
    owner_lock = backend_blob(owner, OWNER, "Cargo.lock")
    require(sha256(owner_lock).hexdigest() == OWNER_LOCK, "Sales owner lock digest mismatch")
    before = tomllib.loads(owner_lock.decode())
    versions = {pkg["name"]: pkg["version"] for pkg in before["package"]}
    (root / "Cargo.toml").write_text(f"""
[package]
name = "sales-order-directory-proof"
version = "0.0.0"
edition = "2024"
publish = false

[dependencies]
erp4us-owner-http = {{ git = "{SDK_URL}", rev = "{revision}", features = ["hyper-transport"] }}
erp4us-sales = {{ git = "{SDK_URL}", rev = "{revision}" }}
serde = {{ version = "={versions['serde']}", features = ["derive"] }}
serde_json = "={versions['serde_json']}"
tokio = {{ version = "={versions['tokio']}", features = ["macros", "rt"] }}
""", encoding="utf-8")
    lock = root / "Cargo.lock"
    lock.write_bytes(owner_lock)
    (root / "rust-toolchain.toml").write_bytes(backend_blob(owner, OWNER, "rust-toolchain.toml"))
    (root / "src").mkdir()
    shutil.copyfile(Path(__file__).with_name("sales_order_directory_client.rs"), root / "src/main.rs")
    command("cargo", "metadata", "--format-version", "1", cwd=root, capture=True)
    reconciled = lock.read_bytes()
    after = tomllib.loads(reconciled.decode())
    require(registry_packages(after) <= registry_packages(before), "Unexpected owner registry lock drift")
    expected = {(name, sdk_source(revision)) for name in PACKAGES}
    git_packages = {(pkg["name"], pkg["source"]) for pkg in after["package"] if pkg.get("source", "").startswith("git+")}
    require(git_packages == expected, "Unexpected Git packages in Sales consumer lock")
    metadata = json.loads(command("cargo", "metadata", "--locked", "--format-version", "1", cwd=root, capture=True))
    require({(pkg["name"], pkg["source"]) for pkg in metadata["packages"] if pkg["name"] in PACKAGES} == expected,
            "Locked metadata did not resolve the exact SDK revision")
    output = command("cargo", "build", "--locked", "--message-format", "json", cwd=root, capture=True)
    executable, = (message["executable"] for message in map(json.loads, output.splitlines())
                   if message.get("reason") == "compiler-artifact" and message.get("executable"))
    require(lock.read_bytes() == reconciled, "Sales consumer lock changed during verification")
    print(f"Built the locked Sales directory consumer at SDK {revision}.", flush=True)
    return Path(executable)


def raw_sales(port, token, scope, method, path, expected, body=None, query=None):
    headers = {"Authorization": f"Bearer {token}", "Content-Type": "application/json",
               "X-Erp4us-Tenant": scope["tenant_id"], "X-Erp4us-Organization": scope["organization_id"]}
    connection = HTTPConnection("127.0.0.1", port, timeout=12)
    try:
        connection.request(method, path + ("?" + urlencode(query) if query else ""),
                           json.dumps(body) if body is not None else None, headers)
        reply = connection.getresponse()
        assert reply.status == expected, (method, path, reply.status, expected)
        assert reply.getheader("Cache-Control") == "no-store"
        return reply.getheader("Sales-Order-Number"), json.loads(reply.read(32 * 1024 + 1))
    finally:
        connection.close()


def exercise(owner, bins, executable, scratch, uris, db):
    response = validators(owner)
    identity, auth = identity_fixture(owner, scratch)
    identity.DIRECTORY = auth
    scope = {"tenant_id": identity.TENANT, "organization_id": identity.ORGANIZATION}
    env = catalog_environment(identity, uris, scratch)

    def bearer(subject):
        return identity.token(subject=subject, key=auth / "issuer-test.key")

    writer = bearer("synthetic-writer")
    observer = bearer("synthetic-sales-observer")
    seed_catalogs(bins / "master-data", bins / "manufacturing", env)
    order_id = str(uuid4())

    def run(port, operation, statuses, token=observer, selected=scope):
        completed = subprocess.run(
            [executable], input=json.dumps({"scope": selected, "address": f"127.0.0.1:{port}",
                                            "bearer": f"Bearer {token}", "operation": operation}),
            capture_output=True, text=True, timeout=20,
        )
        assert completed.returncode == 0, completed.stderr
        replies = [json.loads(line) for line in completed.stdout.splitlines()]
        assert [reply["status"] for reply in replies] == statuses
        bodies = []
        for reply in replies:
            if reply["status"] in response:
                body = json.loads(reply["body"])
                response[reply["status"]].validate(body)
                bodies.append(body)
        return bodies

    def lookup(port, number, outcome, status=200, **context):
        return run(port, {"lookup": {"number": number, "expected": outcome}}, [status], **context)

    def list_rows(port, filter_, count, **context):
        return run(port, {"list": {"filter": filter_, "count": count}}, [200] * max(1, count), **context)

    with owner_http([bins / "sales"], env | {"ERP4US_PARTIAL_FULFILLMENT_REFERENCE": "1"}) as port:
        def sales(method, path, status, body=None, query=None, token=writer):
            return raw_sales(port, token, scope, method, path, status, body, query)

        with owner_http([bins / "master-data"], env, port=8080) as mdm_port, \
             owner_http([bins / "manufacturing"], env, port=8090):
            headers = {"X-Erp4us-Tenant": identity.TENANT, "X-Erp4us-Organization": identity.ORGANIZATION}
            customers = exchange(mdm_port, {"method": "GET", "path": "/v1/partners",
                                            "query": {"role": "customer", "limit": 50}}, headers, writer)
            assert customers["status"] == 200
            customer = next(row for row in customers["body"]["items"] if row["code"] == "CUS-ATLAS")
            draft = {"id": order_id, "customer_id": customer["id"]}
            line = {"sku": "NM-1000", "product_revision": "A", "pieces": "10"}
            _, legacy_draft = sales("POST", ORDERS, 201, draft | line)
            _, partial_draft = sales("POST", PARTIAL, 201, draft | {
                "shipment_terms": "partial-delivery", "lines": [line, line | {"sku": "NM-2000", "pieces": "3"}],
            })

        legacy_path, partial_path = f"{ORDERS}/{order_id}", f"{PARTIAL}/{order_id}"
        legacy = {"kind": "legacy", "order_number": None, "order": legacy_draft}
        partial = {"kind": "partial-delivery", "order_number": None, "order": partial_draft}
        first = {"items": [legacy], "next_after": f"{order_id}:legacy"}
        assert list_rows(port, {"order_id": order_id}, 2) == [first, {"items": [partial], "next_after": None}]
        assert list_rows(port, {"sku": "NM-2000"}, 1) == [{"items": [partial], "next_after": None}]
        assert sales("GET", legacy_path, 200, token=observer)[1] == legacy_draft
        assert sales("GET", partial_path, 200, token=observer)[1] == partial_draft

        def confirm(path):
            return sales("POST", path + "/confirmation", 200,
                         {"command_id": str(uuid4()), "expected_revision": 1})

        legacy_number, legacy_order = confirm(legacy_path)
        _, partial_order = confirm(partial_path)
        partial_number = partial_order["order_number"]
        assert legacy_number != partial_number
        legacy.update(order_number=legacy_number, order=legacy_order)
        partial.update(order_number=partial_number, order=partial_order)
        assert lookup(port, legacy_number, "legacy") == [{"items": [legacy], "next_after": None}]
        assert lookup(port, partial_number, "partial_delivery") == [{"items": [partial], "next_after": None}]
        assert sales("GET", legacy_path, 200, token=observer)[1] == legacy_order
        assert sales("GET", partial_path, 200, token=observer)[1] == partial_order
        assert lookup(port, "SO-99999999", "missing") == [EMPTY]
        lookup(port, partial_number, "unauthorized", 401, token="invalid-fixture-token")
        lookup(port, partial_number, "forbidden", 403, token=bearer("synthetic-reader"))
        for selected in (scope | {"organization_id": identity.OTHER_ORGANIZATION},
                         scope | {"tenant_id": identity.OTHER_TENANT}):
            operator = bearer("synthetic-admission-operator")
            assert lookup(port, partial_number, "missing", token=operator, selected=selected) == [EMPTY]
            assert list_rows(port, {"order_id": order_id}, 0, token=operator, selected=selected) == [EMPTY]

        # A normal confirmation cannot create the collision. Change just the
        # fixture row, then verify the old reader still selects only legacy.
        def set_partial_number(old, new):
            selector = {f"_id.{key}": value for key, value in (scope | {"id": order_id}).items()}
            selector["confirmation.number"] = old
            update = {"$set": {"confirmation.number": new}}
            assert db(f'print(dbi.partial_orders.updateOne({json.dumps(selector)}, '
                      f'{json.dumps(update)}).modifiedCount);', owner="sales") == "1"

        set_partial_number(partial_number, legacy_number)
        assert lookup(port, legacy_number, "ambiguous", 409) == [{"code": "ambiguous_order_number"}]
        assert sales("GET", LEGACY_DIRECTORY, 200, query={"order_number": legacy_number})[1] == {
            "items": [{"order_number": legacy_number, "order": legacy_order}], "next_after": None,
        }
        set_partial_number(legacy_number, partial_number)
        assert lookup(port, partial_number, "partial_delivery") == [{"items": [partial], "next_after": None}]
        legacy_key = scope | {"draft.id": order_id}
        assert db(f'print(dbi.orders.updateOne({json.dumps(legacy_key)}, '
                  '{$unset: {"confirmation.order_number": ""}}).modifiedCount);', owner="sales") == "1"
        legacy["order_number"] = None
        with owner_http([bins / "sales"], env | {"ERP4US_PARTIAL_FULFILLMENT_REFERENCE": "0"}) as disabled:
            assert list_rows(disabled, {"order_id": order_id}, 1) == [{"items": [legacy], "next_after": None}]
            assert lookup(disabled, partial_number, "missing") == [EMPTY]

        subprocess.run(COMPOSE + ["stop", "mongo"], check=True, timeout=25)
        lookup(port, legacy_number, "unavailable", 503)
    print("Sales/MongoDB: detail parity, mixed pagination, exact lookup, isolation, ambiguity and 503 passed.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("owner", type=Path, help="Local Git repository containing the pinned Backend")
    parser.add_argument("sdk_revision", help="Exact SDK Git SHA")
    parser.add_argument("--owner-binaries", type=Path, help="Sales and catalog owners built with the pinned lock")
    args = parser.parse_args()
    owner = args.owner.resolve()
    with TemporaryDirectory(prefix="sales-directory-") as directory:
        scratch = Path(directory)
        executable = build_consumer(owner, args.sdk_revision, scratch)
        if args.owner_binaries:
            require(command("git", "rev-parse", "HEAD", cwd=owner, capture=True).strip() == OWNER,
                    "Live proof requires the pinned Backend checkout")
            require(not command("git", "status", "--porcelain", cwd=owner, capture=True),
                    "Live proof requires a clean Backend checkout")
            with replica_set(extra_owners=("manufacturing",)) as (port, uris, db):
                try:
                    with socket.create_connection(("127.0.0.1", port), timeout=3):
                        pass
                except OSError as error:
                    raise RuntimeError("Docker's disposable MongoDB port is unreachable on runner loopback") from error
                exercise(owner, args.owner_binaries.resolve(), executable, scratch, uris, db)
            require(sha256((owner / "Cargo.lock").read_bytes()).hexdigest() == OWNER_LOCK, "Backend lock drift")
