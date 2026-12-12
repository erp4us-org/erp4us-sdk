"""Verify the Rust example against the immutable Inventory #529 HTTP owner."""

import argparse
from contextlib import contextmanager
from datetime import datetime
from http.client import HTTPConnection
import json
import os
from pathlib import Path
import re
import secrets
import select
import socket
import subprocess
import sys
from tempfile import TemporaryDirectory, TemporaryFile
from time import monotonic, sleep
from urllib.parse import urlencode
from uuid import uuid4

OWNER = "6278a4a7e58f1a879a009664f3e78fd2c6cc7de8"
COMPOSE = ["docker", "compose", "-f", str(Path(__file__).with_name("compose.warehouse.yaml").resolve())]
SHELL_URI = "mongodb://127.0.0.1/?directConnection=true&serverSelectionTimeoutMS=1000"
READ = ["inventory.warehouse.read", "inventory.warehouse-stock.read"]
WRITE = ["inventory.warehouse.write", "inventory.warehouse-stock.place"]
JOURNAL = ["inventory.warehouse-stock.journal.read"]
TRANSFER = ["inventory.warehouse-stock.transfer"]
REVERSE = ["inventory.warehouse-stock.reverse"]
ERRORS = {400: "InvalidRequest", 401: "Unauthorized", 403: "Forbidden",
          404: "NotFound", 409: "Conflict", 503: "Unavailable"}
WAREHOUSES = "/v1/inventory/warehouses"


@contextmanager
def replica_set():
    if not os.getenv("COMPOSE_PROJECT_NAME"):
        raise RuntimeError("Set COMPOSE_PROJECT_NAME for the disposable warehouse fixture")
    shell = COMPOSE + ["exec", "-T", "mongo", "mongosh", "--quiet", "--nodb", "--file", "/dev/stdin"]

    def mongo(script):
        run = subprocess.run(shell, input=script, text=True, capture_output=True, timeout=30)
        if run.returncode:
            raise RuntimeError("Mongo fixture command failed")
        return run.stdout.strip()

    try:
        subprocess.run(COMPOSE + ["up", "-d"], check=True, timeout=120)
        deadline = monotonic() + 40
        while True:
            probe = subprocess.run(
                COMPOSE + ["exec", "-T", "mongo", "mongosh", "--quiet", SHELL_URI, "--eval",
                           "quit(db.adminCommand({ping:1}).ok === 1 ? 0 : 1)"],
                capture_output=True, timeout=10,
            )
            if probe.returncode == 0:
                break
            if monotonic() >= deadline:
                raise RuntimeError("Mongo fixture did not start")
            sleep(0.25)
        address = subprocess.check_output(COMPOSE + ["port", "mongo", "27017"], text=True, timeout=10).strip()
        assert re.fullmatch(r"127\.0\.0\.1:[0-9]+", address), "fixture must be published on loopback"
        port = int(address.rsplit(":", 1)[1])
        bootstrap, password = secrets.token_hex(32), secrets.token_hex(32)
        mongo(f'''
            const admin = new Mongo("{SHELL_URI}").getDB("admin");
            if (!admin.runCommand({{replSetInitiate:{{_id:"fixture",members:[{{_id:0,host:"localhost:27017"}}]}}}}).ok)
                throw Error("replica set initialization failed");
            const deadline = Date.now() + 20000;
            while (!admin.runCommand({{hello:1}}).isWritablePrimary) {{
                if (Date.now() > deadline) throw Error("no primary");
                sleep(100);
            }}
            admin.createUser({{user:"bootstrap",pwd:"{bootstrap}",roles:["root"]}});
            admin.auth("bootstrap","{bootstrap}");
            admin.createUser({{user:"fixture",pwd:"{password}",roles:[{{role:"readWrite",db:"inventory"}}]}});
        ''')
        uri = f"mongodb://fixture:{password}@{address}/?authSource=admin&directConnection=true&serverSelectionTimeoutMS=5000"
        inside = uri.replace(address, "127.0.0.1:27017", 1)

        def db(script):
            return mongo(f'const dbi = new Mongo("{inside}").getDB("inventory");\n' + script)

        yield port, uri, db
    finally:
        subprocess.run(COMPOSE + ["down", "--volumes"], check=True, timeout=60)


def exchange(port, outgoing, headers, bearer):
    headers = {"Accept": "application/json", **headers}
    if bearer is not None:
        headers["Authorization"] = f"Bearer {bearer}"
    path = outgoing["path"]
    assert path == WAREHOUSES or path.startswith(WAREHOUSES + "/")
    if outgoing.get("query"):
        path += "?" + urlencode(outgoing["query"])
    data = None
    if "body" in outgoing:
        headers["Content-Type"] = "application/json"
        data = json.dumps(outgoing["body"])
    # Loopback only, without redirects, automatic retries or ambient proxy settings.
    conn = HTTPConnection("127.0.0.1", port, timeout=12)
    try:
        conn.request(outgoing["method"], path, data, headers)
        reply = conn.getresponse()
        raw = reply.read()
        assert reply.getheader("Cache-Control") == "no-store"
        if reply.status in (200, 201):
            assert reply.getheader("Content-Type").split(";")[0] == "application/json"
        return {"status": reply.status, "body": json.loads(raw) if raw else None}
    finally:
        conn.close()


def run_example(example, port, scope, bearer, action, *, expected, **options):
    tenant, organization = scope
    operation = {"scope": {"tenant_id": tenant, "organization_id": organization},
                 "action": action, **options}
    expected_headers = {"X-Erp4us-Tenant": tenant, "X-Erp4us-Organization": organization}
    statuses, result = [], None
    with TemporaryFile(mode="w+") as stderr, subprocess.Popen(
        [example], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=stderr, text=True,
    ) as process:
        try:
            process.stdin.write(json.dumps(operation) + "\n")
            process.stdin.flush()
            for _ in range(len(expected) + 1):
                assert select.select([process.stdout], [], [], 17)[0], "SDK example stalled"
                line = process.stdout.readline()
                if not line:
                    break
                message = json.loads(line)
                if "result" in message:
                    result = message["result"]
                    break
                assert dict(message["headers"]) == expected_headers and len(message["headers"]) == 2
                reply = exchange(port, message["request"], expected_headers, bearer)
                statuses.append(reply["status"])
                process.stdin.write(json.dumps(reply) + "\n")
                process.stdin.flush()
            assert statuses == expected, (action, statuses, expected)
            error = ERRORS.get(expected[-1])
            assert process.wait(timeout=5) == (1 if error else 0)
            stderr.seek(0)
            assert stderr.read() == (f"warehouse owner: {error}\n" if error else "")
            return result
        finally:
            if process.poll() is None:
                process.kill()


def exercise(example, inventory, identity, inventory_http, uri, db):
    warehouse = str(uuid4())
    scope = identity.TENANT, identity.ORGANIZATION
    foreign_org = identity.TENANT, identity.OTHER_ORGANIZATION
    foreign_tenant = identity.OTHER_TENANT, identity.ORGANIZATION
    # BSON embedded _id equality is field-order sensitive; use the legacy stock key order.
    base = dict(tenantId=scope[0], organizationId=scope[1], warehouseId=warehouse)
    tracked = dict(base, catalogSku="BOOK-1", productRevision="A", unit="EA")
    legacy = dict(base, catalogSku="BOOK-2", productRevision=None, unit="EA")
    article, receipt, plan, posting, dispatch = (str(uuid4()) for _ in range(5))
    legacy_article = dict(base, articleId=article, unit="EA")
    db(f'''
        dbi.balances.insertMany([
            {{_id:{json.dumps(tracked)}, available:NumberInt(6), onHand:NumberInt(10),
              expected:NumberInt(2), schemaVersion:NumberInt(1)}},
            {{_id:{json.dumps(legacy)}, available:NumberInt(5), schemaVersion:NumberInt(1)}}
        ]);
        // Historical ledger shapes; the owner must read them without rewriting them.
        const stock = {json.dumps(tracked)};
        const opening = {{schemaVersion:NumberInt(1), createdAt:new Date("2000-01-01T00:00:00Z"),
                          actor:"inventory.preview-seed"}};
        const posted = {{...opening, createdAt:new Date("2000-01-02T00:00:00Z"), actor:"{identity.ACTOR}"}};
        dbi.stock_movements.insertMany([
            {{...opening, _id:{{stock:{json.dumps(legacy_article)}, kind:"preview-opening"}}, quantity:NumberInt(10)}},
            {{...posted, _id:{{stock, kind:"purchase-receipt", receiptId:"{receipt}"}},
              planId:"{plan}", quantity:NumberInt(3)}},
            {{...posted, _id:{{stock, kind:"production-posting", planId:"{plan}", sku:"KIT-1", revision:"A"}},
              postingId:"{posting}", quantity:NumberInt(-2)}},
            {{...posted, _id:{{stock, kind:"dispatch-posting", dispatchId:"{dispatch}"}},
              postingId:"{posting}", quantity:NumberInt(-1)}}
        ]);
    ''')
    with TemporaryDirectory() as directory:
        identity.DIRECTORY = Path(directory) / "identity"
        identity.KEY = identity.DIRECTORY / "issuer-test.key"
        identity.AUDIENCE = "erp4us-sdk-warehouse-test"
        identity.initialize()
        policy_path = identity.DIRECTORY / "identity-policy.json"
        policy = json.loads(policy_path.read_text())

        def principal(actor, scopes, permissions):
            return {"actor_id": actor, "grants": [
                {"tenant_id": tenant, "organization_id": organization, "permissions": permissions}
                for tenant, organization in scopes
            ]}

        policy["principals"] = {
            "synthetic-writer": principal(identity.ACTOR, [scope], READ + WRITE + JOURNAL + TRANSFER + REVERSE),
            "synthetic-reader": principal(str(uuid4()), [scope], READ),
            "synthetic-journal-reader": principal(str(uuid4()), [scope], JOURNAL),
            "synthetic-foreign": principal(str(uuid4()), [foreign_org, foreign_tenant],
                                           READ + WRITE + JOURNAL + TRANSFER + REVERSE),
            "synthetic-other-steward": principal(str(uuid4()), [scope], WRITE + TRANSFER),
        }
        policy_path.write_text(json.dumps(policy))
        env = {**os.environ, "ERP4US_IDENTITY_POLICY": str(policy_path),
               "ERP4US_ISSUER_JWKS": str(identity.DIRECTORY / "issuer-jwks.json"),
               "INVENTORY_MONGO_URI": uri, "INVENTORY_TENANT_ID": scope[0],
               "INVENTORY_ORGANIZATION_ID": scope[1], "INVENTORY_WAREHOUSE_ID": warehouse}
        with inventory_http(inventory, env) as port:
            run_example(example, port, scope, identity.token(), "create_warehouse",
                        command={"code": "EARLY", "name": "Too early"}, expected=[503])
        provision = subprocess.run([inventory, "provision-warehouse"], env=env, capture_output=True, timeout=35)
        assert provision.returncode == 0, "Inventory warehouse provisioning failed"

        def run(action, expected=(200,), *, selected=scope, actor="synthetic-writer", **options):
            bearer = identity.token(subject=actor) if actor else None
            return run_example(example, port, selected, bearer, action, expected=list(expected), **options)

        def stock(sku="BOOK-1", revision="A", location_id=None, **options):
            return run("stock", warehouse_id=warehouse,
                       selection={"sku": sku, "revision": revision, "location_id": location_id}, **options)

        def placement(command, expected=(201,), **options):
            return run("place", expected, warehouse_id=warehouse, command=command, **options)

        def transfer(command, expected=(201,), **options):
            return run("transfer", expected, warehouse_id=warehouse, command=command, **options)

        def reverse(transfer_id, command, expected=(201,), **options):
            return run("reverse_transfer", expected, warehouse_id=warehouse,
                       transfer_id=transfer_id, command=command, **options)

        def journal(expected=(200,), **options):
            return run("journal", expected, warehouse_id=warehouse, **options)

        with inventory_http(inventory, env) as port:
            run("warehouses", (401,), actor=None)
            assert run("warehouses") == []
            before = stock()
            assert before["buckets"] == [{"location_id": None, "physical": "10", "reserved": "4", "available": "6"}]
            adoption = {"code": "MAIN", "name": "Main", "adopt_warehouse_id": warehouse}
            run("create_warehouse", (403,), actor="synthetic-reader", command=adoption)
            adopted = run("create_warehouse", (201,), command=adoption)
            assert adopted["id"] == warehouse and adopted["linked_existing"] and stock() == before
            for foreign in [foreign_org, foreign_tenant]:
                run("warehouse", (403,), selected=foreign, warehouse_id=warehouse)
                run("warehouse", (404,), selected=foreign, warehouse_id=warehouse, actor="synthetic-foreign")
            empty = run("create_warehouse", (201,), command={"code": "MAIN-2", "name": "Empty"})
            assert run("warehouses", (200, 200), prefix="MAIN", limit=1) == [adopted, empty]
            general, = run("locations", warehouse_id=warehouse)["rows"]
            assert general["code"] == "GENERAL" and general["parent_id"] is None
            foreign_location, = run("locations", warehouse_id=empty["id"])["rows"]
            rack = {"expected_revision": 1, "code": "RACK", "name": "Rack", "parent_id": general["id"]}
            run("create_location", (400,), warehouse_id=warehouse,
                command={**rack, "parent_id": foreign_location["id"]})
            rack = run("create_location", (201,), warehouse_id=warehouse, command=rack)
            bin_ = run("create_location", (201,), warehouse_id=warehouse,
                       command={"expected_revision": 2, "code": "BIN", "name": "Bin", "parent_id": rack["id"]})
            location = bin_["id"]
            assert run("location", warehouse_id=warehouse, location_id=location) == bin_
            hierarchy = run("locations", (200, 200, 200), warehouse_id=warehouse, limit=1)
            assert [row["code"] for row in hierarchy["rows"]] == ["BIN", "GENERAL", "RACK"]
            assert hierarchy["warehouse_revision"] == 3
            run("update_location", (400,), warehouse_id=warehouse, location_id=rack["id"],
                command={"expected_revision": 3, "name": "Rack", "active": True, "parent_id": location})
            edit = {"expected_revision": 3, "name": "Central", "active": True}
            assert run("update_warehouse", warehouse_id=warehouse, command=edit)["revision"] == 4
            run("update_warehouse", (409,), warehouse_id=warehouse, command={**edit, "name": "Stale"})
            run("update_location", warehouse_id=empty["id"], location_id=foreign_location["id"],
                command={"expected_revision": 1, "name": "General", "active": False})
            assert not run("update_warehouse", warehouse_id=empty["id"],
                           command={"expected_revision": 2, "name": "Empty", "active": False})["active"]
            assert stock(location_id=location)["total"] is None
            assert stock(revision=None)["total"] is None  # not a wildcard for A
            assert stock("BOOK-2", None)["total"] == {"physical": None, "reserved": None, "available": "5"}

            movement = {"movement_id": str(uuid4()), "location_id": location, "expected_revision": 4,
                        "sku": "BOOK-1", "revision": "A", "direction": "put_away", "quantity": "3"}
            placement(movement, (403,), actor="synthetic-reader")
            placement({**movement, "quantity": "7"}, (409,))
            placement({**movement, "expected_revision": 3}, (409,))
            assert stock() == before
            assert placement(movement) == {"outcome": "committed", "movement_id": movement["movement_id"]}
            assert placement(movement, (200,))["outcome"] == "replayed"
            placement(movement, (409,), actor="synthetic-other-steward")
            placement({**movement, "quantity": "2"}, (409,))
            after = stock()
            assert after["total"] == before["total"]
            assert after["buckets"] == [
                {"location_id": None, "physical": "7", "reserved": "4", "available": "3"},
                {"location_id": location, "physical": "3", "reserved": "0", "available": "3"},
            ]
            assert stock(location_id=location, actor="synthetic-reader")["buckets"] == after["buckets"][1:]
            assert stock(location_id=rack["id"])["total"] is None  # no descendant aggregation

            move = {"movement_id": str(uuid4()), "source_location_id": location,
                    "destination_location_id": general["id"], "expected_revision": 4,
                    "sku": "BOOK-1", "revision": "A", "quantity": "2", "business_reference": "MOVE-14"}
            correction = {"movement_id": str(uuid4()), "expected_revision": 4, "reason": "Wrong bin"}
            journal((401,), actor=None)
            journal((403,), actor="synthetic-reader")
            for foreign in [foreign_org, foreign_tenant]:
                journal((403,), selected=foreign)
                assert journal(selected=foreign, actor="synthetic-foreign") == []
                transfer(move, (403,), selected=foreign)
                transfer(move, (404,), selected=foreign, actor="synthetic-foreign")
                reverse(move["movement_id"], correction, (404,), selected=foreign, actor="synthetic-foreign")
            transfer(move, (403,), actor="synthetic-journal-reader")
            transfer({**move, "destination_location_id": foreign_location["id"]}, (404,))
            transfer({**move, "expected_revision": 3}, (409,))
            transfer({**move, "quantity": "4"}, (409,))
            assert stock() == after
            assert transfer(move) == {"outcome": "committed", "movement_id": move["movement_id"]}
            assert transfer(move, (200,)) == {"outcome": "replayed", "movement_id": move["movement_id"]}
            transfer(move, (409,), actor="synthetic-other-steward")
            transfer({**move, "business_reference": "CHANGED"}, (409,))
            moved = stock()
            assert moved["total"] == before["total"] and moved["buckets"][0] == after["buckets"][0]
            assert {row["location_id"]: row["available"] for row in moved["buckets"]} == {
                None: "3", location: "1", general["id"]: "2",
            }

        with inventory_http(inventory, env) as port:
            original = move["movement_id"]
            assert stock() == moved and transfer(move, (200,))["outcome"] == "replayed"
            assert placement(movement, (200,))["outcome"] == "replayed"
            reverse(original, correction, (403,), actor="synthetic-other-steward")
            reverse(original, {**correction, "expected_revision": 3}, (409,))
            shifted = {**movement, "movement_id": str(uuid4()), "location_id": general["id"],
                       "direction": "return_to_pool", "quantity": "1"}
            placement(shifted)
            remaining = stock()
            reverse(original, correction, (409,))
            assert stock() == remaining
            placement({**shifted, "movement_id": str(uuid4()), "direction": "put_away"})
            assert stock() == moved
            assert reverse(original, correction) == {"outcome": "committed", "movement_id": correction["movement_id"]}
            assert reverse(original, correction, (200,))["outcome"] == "replayed"
            reverse(original, {**correction, "reason": "Changed"}, (409,))
            reverse(original, {**correction, "movement_id": str(uuid4())}, (409,))
            reverse(correction["movement_id"], {**correction, "movement_id": str(uuid4())}, (404,))
            reversed_stock = stock()
            assert reversed_stock["total"] == after["total"]
            assert [bucket for bucket in reversed_stock["buckets"] if bucket["location_id"] != general["id"]] == after["buckets"]
            assert stock(location_id=general["id"])["total"] == {"physical": "0", "reserved": "0", "available": "0"}
            returned = {**movement, "movement_id": str(uuid4()), "direction": "return_to_pool"}
            placement({**returned, "quantity": "4"}, (409,))
            assert stock() == reversed_stock
            assert placement(returned)["outcome"] == "committed"
            assert placement(returned, (200,))["outcome"] == "replayed"
            assert stock()["buckets"][0] == before["buckets"][0]
            assert stock(location_id=location)["total"] == {"physical": "0", "reserved": "0", "available": "0"}
            edited = run("update_location", warehouse_id=warehouse, location_id=location,
                         command={"expected_revision": 4, "name": "Bin", "active": False})
            assert not edited["active"] and edited["warehouse_revision"] == 5 and edited["parent_id"] is None
            assert placement(movement, (200,))["outcome"] == "replayed"

        with inventory_http(inventory, env) as port:
            assert transfer(move, (200,))["outcome"] == "replayed"
            assert reverse(original, correction, (200,))["outcome"] == "replayed"
            rows = journal((200,) * 10, limit=1, actor="synthetic-journal-reader")
            assert rows == journal() and len(rows) == 10
            assert [row["recorded_at"] for row in rows] == sorted(
                (row["recorded_at"] for row in rows), key=datetime.fromisoformat, reverse=True,
            )
            # The physical rows have no movement UUID; preserve producer references.
            historical = {row["kind"]: row for row in rows[6:]}
            opening = historical["preview-opening"]
            assert opening["item"] == {"article_id": article} and opening["actor"] == "inventory.preview-seed"
            assert opening["source"] is None and opening["destination"] == {"location_id": None}
            assert opening["quantity"] == opening["warehouse_delta"] == "10"
            received = historical["purchase-receipt"]
            assert received["references"] == {"receipt_id": receipt, "plan_id": plan}
            assert received["item"] == {"sku": "BOOK-1", "revision": "A"}
            assert received["quantity"] == received["warehouse_delta"] == "3"
            produced = historical["production-posting"]
            assert produced["quantity"] == produced["warehouse_delta"] == "-2"
            assert produced["references"] == {"posting_id": posting, "plan_id": plan}
            assert produced["source"] == {"location_id": None} and produced["destination"] is None
            assert historical["dispatch-posting"]["references"] == {"dispatch_id": dispatch, "posting_id": posting}
            internal = {row["references"]["movement_id"]: row for row in rows[:6]}
            assert len(internal) == 6 and all(row["warehouse_delta"] == "0" for row in internal.values())
            outgoing, compensated = internal[original], internal[correction["movement_id"]]
            assert outgoing["kind"] == "location-transfer" and compensated["kind"] == "location-transfer-reversal"
            assert outgoing["quantity"] == compensated["quantity"] == "2"
            assert outgoing["source"] == compensated["destination"] == {"location_id": location}
            assert outgoing["destination"] == compensated["source"] == {"location_id": general["id"]}
            assert compensated["references"] == {"movement_id": correction["movement_id"], "reverses": original,
                                                 "business_reference": "MOVE-14", "reason": "Wrong bin"}
            assert internal[movement["movement_id"]]["kind"] == "location-placement"

    assert db(f'print(dbi.balances.findOne({{_id:{json.dumps(tracked)}}}).expected)') == "2"
    assert db(f'print(dbi.stock_movements.countDocuments({{"_id.warehouseId":"{warehouse}"}}))') == "6"
    print("Pinned Inventory proof passed: scoped layout, stock, placement, journal paging across legacy rows, "
          "transfer, linked reversal, conflicts, actor-bound replay and Inventory restart.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--owner-root", type=Path, required=True)
    parser.add_argument("--inventory", type=Path, required=True)
    parser.add_argument("--example", type=Path, required=True)
    args = parser.parse_args()
    root = args.owner_root.resolve()
    head = subprocess.check_output(["git", "-C", root, "rev-parse", "HEAD"], text=True).strip()
    if head != OWNER or subprocess.run(["git", "-C", root, "diff", "--quiet", "HEAD"]).returncode:
        parser.error(f"the owner checkout must be clean at {OWNER}")
    sys.path.insert(0, str(root / "tests/integration"))
    import identity_fixture
    from inventory_stock_threshold import inventory_http

    with replica_set() as (port, uri, db):
        # A remote Docker daemon can publish a port in a different loopback namespace.
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=3):
                pass
        except OSError:
            parser.error("the Docker-published Mongo fixture port is unreachable on the runner's loopback")
        exercise(args.example.resolve(), args.inventory.resolve(), identity_fixture, inventory_http, uri, db)


if __name__ == "__main__":
    main()
