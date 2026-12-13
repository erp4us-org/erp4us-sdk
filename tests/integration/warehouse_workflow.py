"""Verify the Rust example against exact Backend Inventory HTTP revisions."""

import argparse
from concurrent.futures import ThreadPoolExecutor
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
from threading import Barrier
from time import monotonic, sleep
from urllib.parse import urlencode
from uuid import uuid4

OWNER = "08811e72c56f73c3037f2bd8bd8cb2f7cf596532"
SETTLEMENT_OWNER = "96678f4781ea083cb949204e1f2794a987fdbb50"
COMPOSE = ["docker", "compose", "-f", str(Path(__file__).with_name("compose.warehouse.yaml").resolve())]
SHELL_URI = "mongodb://127.0.0.1/?directConnection=true&serverSelectionTimeoutMS=1000"
READ = ["inventory.warehouse.read", "inventory.warehouse-stock.read"]
WRITE = ["inventory.warehouse.write", "inventory.warehouse-stock.place"]
JOURNAL = ["inventory.warehouse-stock.journal.read"]
TRANSFER = ["inventory.warehouse-stock.transfer"]
REVERSE = ["inventory.warehouse-stock.reverse"]
RESERVE = ["inventory.warehouse-stock.reserve"]
RESERVATION_READ = ["inventory.warehouse-stock.reservation.read"]
SETTLE = ["inventory.warehouse-stock.settle"]
DIRECTORY = ["inventory.warehouse-stock.directory.read"]
ADMISSION_READ = ["inventory.reservation.read"]
SALES_READ = ["sales.order.read"]
ERRORS = {400: "InvalidRequest", 401: "Unauthorized", 403: "Forbidden",
          404: "NotFound", 409: "Conflict", 503: "Unavailable"}
WAREHOUSES = "/v1/inventory/warehouses"
STOCK_DIRECTORY = "/v1/inventory/stock"
ADMISSIONS = "/v1/inventory/order-admissions/"
RESERVATIONS = "/v1/inventory/reservations/"
SALES = "/v1/sales/orders/"
QUOTATIONS = "/v1/sales/quotations"
ARTICLES = "/v1/articles"
PARTNERS = "/v1/partners"


@contextmanager
def replica_set(extra_owners=()):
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
        bootstrap = secrets.token_hex(32)
        passwords = {owner: secrets.token_hex(32)
                     for owner in ("inventory", "sales", "master_data", *extra_owners)}
        users = "\n".join(
            f'admin.createUser({{user:"fixture-{owner}",pwd:"{password}",'
            f'roles:[{{role:"readWrite",db:"{owner}"}}]}});'
            for owner, password in passwords.items()
        )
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
            {users}
        ''')
        uris = {
            owner: (f"mongodb://fixture-{owner}:{password}@{address}/"
                    "?authSource=admin&directConnection=true&serverSelectionTimeoutMS=5000")
            for owner, password in passwords.items()
        }

        def db(script, owner="inventory"):
            inside = uris[owner].replace(address, "127.0.0.1:27017", 1)
            return mongo(f'const dbi = new Mongo("{inside}").getDB("{owner}");\n' + script)

        yield port, uris, db
    finally:
        subprocess.run(COMPOSE + ["down", "--volumes"], check=True, timeout=60)


def exchange(port, outgoing, headers, bearer, *, raw_body=False, response_headers=(),
             allow_unmarked_404=False):
    headers = {"Accept": "application/json", **headers}
    if bearer is not None:
        headers["Authorization"] = f"Bearer {bearer}"
    path = outgoing["path"]
    assert path in (WAREHOUSES, STOCK_DIRECTORY, ARTICLES, PARTNERS, SALES.rstrip("/"), "/v1/sales/order-directory",
                    QUOTATIONS) or path.startswith(
        (WAREHOUSES + "/", ADMISSIONS, SALES, QUOTATIONS + "/")
    ) or (
        path.startswith(RESERVATIONS) and path.endswith(("/receipts", "/receipts/intent"))
    ) or re.fullmatch(
        r"/v1/inventory/kanban/(?:replenishment-points/[0-9a-f-]{36}|requests(?:/[0-9a-f-]{36}(?:/fulfillment)?)?)",
        path,
    )
    if outgoing.get("query"):
        path += "?" + urlencode({
            key: str(value).lower() if isinstance(value, bool) else value
            for key, value in outgoing["query"].items()
        })
    data = None
    if "body" in outgoing:
        headers["Content-Type"] = "application/json"
        data = json.dumps(outgoing["body"])
    # Loopback only, without redirects, automatic retries or ambient proxy settings.
    conn = HTTPConnection("127.0.0.1", port, timeout=12)
    try:
        conn.request(outgoing["method"], path, data, headers)
        reply = conn.getresponse()
        raw = reply.read(1024 * 1024 + 1)
        assert len(raw) <= 1024 * 1024, "fixture response exceeds the adapter limit"
        if not (allow_unmarked_404 and reply.status == 404):
            assert reply.getheader("Cache-Control") == "no-store"
        if reply.status in (200, 201):
            assert reply.getheader("Content-Type").split(";")[0] == "application/json"
        if raw_body:
            result = {"status": reply.status, "body": raw.decode("utf-8")}
            if response_headers:
                result["headers"] = {
                    name: [value for key, value in reply.getheaders() if key.lower() == name.lower()]
                    for name in response_headers
                }
            return result
        body = json.loads(raw) if raw else None
        return {"status": reply.status, "body": body}
    finally:
        conn.close()


def run_example(example, port, scope, bearer, action, *, expected, drop_commit=False,
                observe=None, sdk_error=None, count_conflict=None, owner_error=None,
                allow_unmarked_404=False, **options):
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
                reply = exchange(port, message["request"], expected_headers, bearer,
                                 raw_body=observe is not None, allow_unmarked_404=allow_unmarked_404)
                if observe is not None:
                    observe(message["request"], reply)
                statuses.append(reply["status"])
                if drop_commit:
                    assert statuses == [201]
                    process.stdin.close()
                    assert process.wait(timeout=5) == 1
                    stderr.seek(0)
                    assert stderr.read() == "warehouse transport failed\n"
                    assert process.stdout.read() == ""
                    # Fixture observation only; the SDK received no reply.
                    return json.loads(reply["body"]) if observe is not None else reply["body"]
                process.stdin.write(json.dumps(reply) + "\n")
                process.stdin.flush()
            assert statuses == expected, (action, statuses, expected)
            error = ERRORS.get(expected[-1])
            if action == "order_settlement" and expected[-1] == 409:
                error = "LegacyReservation"
            if count_conflict is not None:
                assert expected[-1] == 409
                error = f"StockCountConflict({count_conflict})"
            if owner_error is not None:
                assert error is not None
                error = owner_error
            expected_stderr = f"warehouse owner: {error}\n" if error else ""
            if sdk_error is not None:
                assert result is None and not expected_stderr
                expected_stderr = sdk_error + "\n"
            assert process.wait(timeout=5) == (1 if expected_stderr else 0)
            stderr.seek(0)
            assert stderr.read() == expected_stderr
            return result
        finally:
            if process.poll() is None:
                process.kill()


@contextmanager
def owner_http(command, env, *, port=0):
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", port))
        port = sock.getsockname()[1]
    with subprocess.Popen(command, env={**env, "ERP4US_BIND": f"127.0.0.1:{port}"}) as process:
        try:
            deadline = monotonic() + 15
            while True:
                try:
                    with socket.create_connection(("127.0.0.1", port), timeout=0.25):
                        break
                except OSError:
                    assert process.poll() is None and monotonic() < deadline, "Owner did not listen"
                    sleep(0.05)
            yield port
        finally:
            if process.poll() is None:
                process.kill()


def scoped_reads(example, master_data, root, env, uris, inventory_port, identity, warehouse_codes):
    seed_env = {
        **env, "MASTER_DATA_MONGODB_URI": uris["master_data"],
        "ERP4US_DISPOSABLE_CATALOG_SEED": "1", "ERP4US_NOVAMOTION_PROFILE": "v1",
        "ERP4US_SEED_TENANT": identity.TENANT, "ERP4US_SEED_ORGANIZATION": identity.ORGANIZATION,
        "ERP4US_SEED_ACTOR": identity.ACTOR,
    }
    for seed in ("seed-preview-catalog-v1", "seed-preview-partners"):
        run = subprocess.run([master_data, seed], env=seed_env, capture_output=True, timeout=35)
        assert run.returncode == 0, "Master Data fixture seed failed"

    source = root / "services/master-data/src"
    articles = json.loads((source / "novamotion-articles-v1.json").read_text())["articles"]
    partners = json.loads((source / "novamotion-partners.json").read_text())
    expected = {
        "article_skus": sorted(row["sku"] for row in articles)[:5],
        "partner_codes": sorted(row["code"] for row in partners)[:5],
        "warehouse_codes": warehouse_codes,
    }
    bearer = identity.token(subject="synthetic-scoped-reader")

    def run(organization, routes, status):
        headers = {"X-Erp4us-Tenant": identity.TENANT, "X-Erp4us-Organization": organization}
        with subprocess.Popen(
            [example], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
        ) as process:
            try:
                process.stdin.write(json.dumps({
                    "tenant_id": identity.TENANT, "organization_id": organization,
                }) + "\n")
                process.stdin.flush()
                for path, port in routes:
                    assert select.select([process.stdout], [], [], 17)[0], "SDK scoped reads stalled"
                    message = json.loads(process.stdout.readline())
                    assert len(message["headers"]) == 2 and dict(message["headers"]) == headers
                    outgoing = message["request"]
                    assert outgoing["method"] == "GET" and outgoing["path"] == path
                    assert "body" not in outgoing and outgoing["query"]["limit"] == 5
                    reply = exchange(port, outgoing, headers, bearer, raw_body=True)
                    assert reply["status"] == status
                    process.stdin.write(json.dumps(reply) + "\n")
                    process.stdin.flush()
                stdout, stderr = process.communicate(timeout=5)
                if status == 403:
                    assert process.returncode == 1 and not stdout
                    assert stderr == "the Article owner denied the request in the selected scope\n"
                else:
                    assert process.returncode == 0 and not stderr
                    assert json.loads(stdout) == expected
            finally:
                if process.poll() is None:
                    process.kill()

    with owner_http([master_data], seed_env) as port:
        routes = [(ARTICLES, port), (PARTNERS, port), (WAREHOUSES, inventory_port)]
        run(identity.ORGANIZATION, routes, 200)
        run(identity.OTHER_ORGANIZATION, routes[:1], 403)
    print("Shared scoped adapter read the pinned Article, Partner and Warehouse pages.")


def exercise(example, inventory, identity, inventory_http, uris, db, *, shared=None, contract=None):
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

        all_grants = READ + WRITE + JOURNAL + TRANSFER + REVERSE + RESERVE + RESERVATION_READ + SETTLE + DIRECTORY
        if contract is not None:
            from warehouse_reconciliation import COUNT_READ, COUNT_RECONCILE, COUNT_RECORD
            all_grants += COUNT_READ + COUNT_RECORD + COUNT_RECONCILE
        settler = str(uuid4())
        policy["principals"] = {
            "synthetic-writer": principal(identity.ACTOR, [scope], all_grants),
            "synthetic-reader": principal(str(uuid4()), [scope], READ),
            "synthetic-scoped-reader": principal(str(uuid4()), [scope], [
                "master-data.article.read", "master-data.partner.read", "inventory.warehouse.read",
            ]),
            "synthetic-journal-reader": principal(str(uuid4()), [scope], JOURNAL),
            "synthetic-foreign": principal(str(uuid4()), [foreign_org, foreign_tenant], all_grants),
            "synthetic-other-steward": principal(str(uuid4()), [scope], WRITE + TRANSFER + RESERVE),
            "synthetic-settler": principal(settler, [scope], SETTLE),
        }
        if contract is not None:
            policy["principals"].update({
                "synthetic-counter": principal(str(uuid4()), [scope], COUNT_RECORD),
                "synthetic-count-reader": principal(str(uuid4()), [scope], COUNT_READ),
                "synthetic-count-reconciler": principal(str(uuid4()), [scope], COUNT_RECONCILE),
            })
        policy_path.write_text(json.dumps(policy))
        env = {**os.environ, "ERP4US_IDENTITY_POLICY": str(policy_path),
               "ERP4US_ISSUER_JWKS": str(identity.DIRECTORY / "issuer-jwks.json"),
               "INVENTORY_MONGO_URI": uris["inventory"], "INVENTORY_TENANT_ID": scope[0],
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

        def reserve(command, expected=(201,), **options):
            return run("reserve", expected, warehouse_id=warehouse, command=command, **options)

        def reservation(reservation_id, expected=(200,), **options):
            return run("reservation", expected, warehouse_id=warehouse,
                       reservation_id=reservation_id, **options)

        def settle(reservation_id, command, expected=(201,), **options):
            return run("settle", expected, warehouse_id=warehouse,
                       reservation_id=reservation_id, command=command, **options)

        with inventory_http(inventory, env) as port:
            if contract is not None:
                from warehouse_reconciliation import exercise_reconciliation
                exercise_reconciliation(run, db, scope, (foreign_org, foreign_tenant), contract)
                return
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
            if shared is not None:
                scoped_reads(*shared, env, uris, port, identity, [adopted["code"], empty["code"]])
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

            first = {"reservation_id": str(uuid4()), "location_id": location, "expected_revision": 4,
                     "sku": "BOOK-1", "revision": "A", "quantity": "1", "business_reference": "PICK-10"}
            partial = dict(first, reservation_id=str(uuid4()), quantity="3", business_reference="PICK-11")
            zero = dict(first, reservation_id=str(uuid4()), business_reference="PICK-12")
            release = {"action": "release", "reason": "Pick cancelled"}
            consume = {"action": "consume", "reason": "Materials used"}
            reserve(first, (401,), actor=None)
            reserve(first, (403,), actor="synthetic-settler")
            reserve(dict(first, expected_revision=3), (409,))
            reserve(dict(first, location_id=foreign_location["id"]), (404,))
            assert stock() == reversed_stock

            allocations = {}
            for command, held, shortage in [(first, "1", "0"), (partial, "2", "1"), (zero, "0", "1")]:
                rid = command["reservation_id"]
                result = reserve(command)
                assert result["outcome"] == "committed"
                allocation = result["result"]
                datetime.fromisoformat(allocation["recorded_at"])
                assert allocation == {
                    "reservation_id": rid, "location_id": location, "sku": "BOOK-1", "revision": "A",
                    "unit": "EA", "requested": command["quantity"], "allocated": held, "shortage": shortage,
                    "business_reference": command["business_reference"], "actor": identity.ACTOR,
                    "recorded_at": allocation["recorded_at"],
                }
                allocations[rid] = allocation
            first_id, partial_id, zero_id = allocations
            reserve(dict(first, quantity="2"), (409,))
            reserve(first, (409,), actor="synthetic-other-steward")
            reservation(first_id, (403,), actor="synthetic-reader")
            settle(first_id, release, (403,), actor="synthetic-other-steward")
            for foreign in [foreign_org, foreign_tenant]:
                reserve(first, (403,), selected=foreign)
                reserve(first, (404,), selected=foreign, actor="synthetic-foreign")
                reservation(first_id, (403,), selected=foreign)
                reservation(first_id, (404,), selected=foreign, actor="synthetic-foreign")
                settle(first_id, release, (403,), selected=foreign)
                settle(first_id, release, (404,), selected=foreign, actor="synthetic-foreign")
            run("reservation", (404,), warehouse_id=empty["id"], reservation_id=first_id)
            assert stock(location_id=location)["total"] == {"physical": "3", "reserved": "3", "available": "0"}
            held_stock = stock()
            assert held_stock["total"] == {"physical": "10", "reserved": "7", "available": "3"}
            assert held_stock["buckets"][0] == reversed_stock["buckets"][0]
            returned = dict(movement, movement_id=str(uuid4()), direction="return_to_pool", quantity="1")
            placement(returned, (409,))
            transfer(dict(move, movement_id=str(uuid4()), quantity="1"), (409,))
            run("update_location", (409,), warehouse_id=warehouse, location_id=location,
                command={"expected_revision": 4, "name": "Bin", "active": False})
            assert stock() == held_stock

        with inventory_http(inventory, env) as port:
            assert stock() == held_stock
            for rid, allocation in allocations.items():
                assert reservation(rid) == {"allocation": allocation, "settlement": None}
            settlements = {}

            def close(rid, command, quantity, delta, actor, actor_id):
                result = settle(rid, command, actor=actor)
                assert result["outcome"] == "committed"
                saved = result["result"]
                datetime.fromisoformat(saved["recorded_at"])
                assert saved == {**command, "quantity": quantity, "physical_delta": delta,
                                 "actor": actor_id, "recorded_at": saved["recorded_at"]}
                settlements[rid] = saved
                assert settle(rid, command, (200,), actor=actor) == {"outcome": "replayed", "result": saved}
                assert reservation(rid) == {"allocation": allocations[rid], "settlement": saved}

            settle(zero_id, consume, (409,))
            close(zero_id, release, "0", "0", "synthetic-writer", identity.ACTOR)
            assert stock() == held_stock
            close(partial_id, consume, "2", "-2", "synthetic-writer", identity.ACTOR)
            assert stock(location_id=location)["total"] == {"physical": "1", "reserved": "1", "available": "0"}
            assert reservation(first_id)["settlement"] is None
            settle(partial_id, release, (409,))
            settle(partial_id, dict(consume, reason="Changed"), (409,))
            close(first_id, release, "1", "0", "synthetic-settler", settler)
            settle(first_id, release, (409,))  # same decision, different actor
            assert stock(location_id=location)["total"] == {"physical": "1", "reserved": "0", "available": "1"}
            placement(dict(returned, quantity="2"), (409,))
            assert placement(returned)["outcome"] == "committed"
            assert placement(returned, (200,))["outcome"] == "replayed"
            assert stock()["buckets"][0] == {"location_id": None, "physical": "8", "reserved": "4", "available": "4"}
            assert stock(location_id=location)["total"] == {"physical": "0", "reserved": "0", "available": "0"}
            edited = run("update_location", warehouse_id=warehouse, location_id=location,
                         command={"expected_revision": 4, "name": "Bin", "active": False})
            assert not edited["active"] and edited["warehouse_revision"] == 5 and edited["parent_id"] is None
            assert placement(movement, (200,))["outcome"] == "replayed"

        with inventory_http(inventory, env) as port:
            for command in [first, partial, zero]:
                rid = command["reservation_id"]
                assert reservation(rid) == {"allocation": allocations[rid], "settlement": settlements[rid]}
                assert reserve(command, (200,)) == {"outcome": "replayed", "result": allocations[rid]}
            assert settle(partial_id, consume, (200,)) == {"outcome": "replayed", "result": settlements[partial_id]}
            assert stock()["total"] == {"physical": "8", "reserved": "4", "available": "4"}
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
            exercise_stock_directory(run, db, port, scope, foreign_org, foreign_tenant, identity)

    located = dict(base, locationId=location, item=dict(catalogSku="BOOK-1", productRevision="A", unit="EA"))
    db(f'''
        const pool = dbi.balances.findOne({{_id:{json.dumps(tracked)}}});
        const bin = dbi.balances.findOne({{_id:{json.dumps(located)}}});
        if (pool.onHand !== 8 || pool.available !== 4 || pool.expected !== 2 ||
            bin.onHand !== 0 || bin.available !== 0)
            throw Error("wrong persisted pool or bin balance");
        const facts = dbi.stock_movements.find({{"_id.warehouse.warehouseId":"{warehouse}"}}).toArray();
        if (facts.length !== 6) throw Error("wrong immutable reservation fact count");
        for (const [id, quantity, delta] of {json.dumps([[first_id, 1, 0], [partial_id, 2, -2], [zero_id, 0, 0]])}) {{
            const allocation = facts.find(e => e._id.kind === "located-allocation" && e._id.reservationId === id);
            const settlement = facts.find(e => e._id.kind === "located-allocation-settlement" && e._id.reservationId === id);
            if (allocation.allocated !== quantity || settlement.quantity !== quantity || settlement.physicalDelta !== delta)
                throw Error("wrong persisted allocation or settlement");
        }}
    ''')
    assert db(f'print(dbi.stock_movements.countDocuments({{"_id.warehouseId":"{warehouse}"}}))') == "6"
    print("Pinned Inventory proof passed: scoped layout, stock, placement, journal paging across legacy rows, "
          "transfer, linked reversal, independent holds, terminal settlements, scoped denials, "
          "actor-bound replay and Inventory restart.")


def exercise_stock_directory(run, db, port, scope, foreign_org, foreign_tenant, identity):
    def create_site(code, **identity):
        warehouse = run("create_warehouse", (201,), command={"code": code, "name": code.title()}, **identity)
        layout = run("locations", warehouse_id=warehouse["id"], **identity)
        general, = layout["rows"]
        return warehouse["id"], general["id"], layout["warehouse_revision"]

    north, parent, north_revision = create_site("NORTH")
    south, dock, south_revision = create_site("SOUTH")
    foreign, foreign_bin, foreign_revision = create_site(
        "FOREIGN", selected=foreign_org, actor="synthetic-foreign",
    )
    location = run("create_location", (201,), warehouse_id=north, command={
        "code": "A-01", "name": "Aisle A", "parent_id": parent, "expected_revision": north_revision,
    })
    aisle, north_revision = location["id"], location["warehouse_revision"]
    item = {"sku": "BOLT-8", "revision": "A"}

    def balance_key(warehouse, selected):
        return dict(tenantId=selected[0], organizationId=selected[1], warehouseId=warehouse)

    def located(warehouse, location_id, selected):
        return dict(balance_key(warehouse, selected), locationId=location_id,
                    item={"catalogSku": item["sku"], "productRevision": item["revision"], "unit": "EA"})

    pool = dict(balance_key(north, scope), catalogSku="NUT-8", productRevision=None, unit="EA")
    db(f'''
        dbi.balances.insertMany([
            {{_id:{json.dumps(located(north, aisle, scope))}, schemaVersion:NumberInt(1),
              onHand:NumberInt(100), available:NumberInt(100)}},
            {{_id:{json.dumps(located(foreign, foreign_bin, foreign_org))}, schemaVersion:NumberInt(1),
              onHand:NumberInt(9), available:NumberInt(9)}},
            {{_id:{json.dumps(pool)}, schemaVersion:NumberInt(1), available:NumberInt(5)}}
        ]);
    ''')
    exchanges = []

    def observe(request, reply):
        exchanges.append((request, reply["body"]))

    def directory(query, expected=(200,), **options):
        return run("stock_directory", expected, query=query, **options)

    query = dict(item, placement="located", sort="physical", order="desc", limit=1)
    directory(query, (401,), actor=None)
    directory(query, (403,), actor="synthetic-reader")
    for selected in (foreign_org, foreign_tenant):
        directory(query, (403,), selected=selected)
        assert directory(dict(query, warehouse_id=north), selected=selected, actor="synthetic-foreign") == []
    foreign_rows = directory(query, selected=foreign_org, actor="synthetic-foreign")
    foreign_row, = foreign_rows
    assert foreign_row["warehouse_id"] == foreign and foreign_row["physical"] == "9"
    initial, = directory(query)
    assert (initial["physical"], initial["reserved"], initial["available"]) == ("100", "0", "100")

    movement_id = str(uuid4())
    command = dict(item, movement_id=movement_id, source_location_id=aisle, destination_location_id=dock,
                   expected_revision=north_revision, destination_warehouse_id=south,
                   destination_expected_revision=south_revision, quantity="30", business_reference="REBALANCE")

    def transfer(expected, *, intent=command, **options):
        return run("transfer_between_warehouses", (expected,), warehouse_id=north, command=intent, **options)

    transfer(403, actor="synthetic-reader")
    transfer(404, intent=dict(command, destination_warehouse_id=foreign, destination_location_id=foreign_bin,
                              destination_expected_revision=foreign_revision))
    transfer(404, selected=foreign_org, actor="synthetic-foreign")
    for field in ("expected_revision", "destination_expected_revision"):
        transfer(409, intent={**command, field: command[field] + 1})
    assert directory(query) == [initial]

    assert transfer(201, observe=observe, drop_commit=True) == {"movement_id": movement_id}
    assert transfer(200, observe=observe) == {"outcome": "replayed", "movement_id": movement_id}
    assert exchanges[0] == exchanges[1]
    request, raw = exchanges.pop()
    assert request == {"method": "POST", "path": f"{WAREHOUSES}/{north}/stock-transfers", "body": command}
    assert json.loads(raw) == {"movement_id": movement_id}
    transfer(409, intent=dict(command, quantity="31"))

    exchanges.clear()
    result = directory(query, (200, 200), observe=observe)
    (first_request, first_raw), (second_request, second_raw) = exchanges
    first, second = json.loads(first_raw), json.loads(second_raw)
    assert first_request == {"method": "GET", "path": STOCK_DIRECTORY, "query": query}
    assert first["next_after"] and second["next_after"] is None
    assert second_request == dict(first_request, query=dict(query, after=first["next_after"]))
    expected_north = dict(initial, physical="70", available="70")
    expected_south = dict(initial, warehouse_id=south, warehouse_code="SOUTH", warehouse_name="South",
                          location_id=dock, location_code="GENERAL", location_name="General",
                          location_path=["GENERAL"], physical="30", available="30")
    assert result == first["rows"] + second["rows"] == [expected_north, expected_south]
    assert sum(int(row["physical"]) for row in result) == 100
    assert initial["location_path"] == ["GENERAL", "A-01"]
    assert directory(dict(item, location_id=aisle)) == [expected_north]
    # The typed browse prevents callers from changing order mid-traversal.
    # Exercise the owner's mismatch error directly using the real cursor.
    mismatched_cursor = dict(first_request, query=dict(second_request["query"], order="asc"))
    headers = {"X-Erp4us-Tenant": scope[0], "X-Erp4us-Organization": scope[1]}
    rejected = exchange(port, mismatched_cursor, headers, identity.token(), raw_body=True)
    assert rejected == {"status": 400, "body": ""}

    uncounted, = directory({"sku_prefix": "NUT", "warehouse_id": north, "placement": "pool",
                            "include_empty": True})
    assert uncounted == dict(expected_north, sku="NUT-8", revision=None, location_id=None,
                             location_code=None, location_name=None, location_path=None,
                             physical=None, reserved=None, available="5")

    endpoints = {"source": {"warehouse_id": north, "location_id": aisle},
                 "destination": {"warehouse_id": south, "location_id": dock}}
    evidence = dict(endpoints, actor=identity.ACTOR, item=item, unit="EA", quantity="30",
                    references={"movement_id": movement_id, "business_reference": "REBALANCE"})
    journal = []
    for warehouse, kind, delta in ((north, "location-transfer", "-30"),
                                   (south, "location-transfer-receipt", "30")):
        exchanges.clear()
        rows = run("extended_journal", warehouse_id=warehouse, observe=observe)
        row, = rows
        assert rows == json.loads(exchanges[0][1])["rows"]
        assert row == dict(evidence, kind=kind, warehouse_delta=delta, recorded_at=row["recorded_at"])
        journal.append(row)
        run("journal", warehouse_id=warehouse,
            sdk_error="warehouse journal contains a cross-warehouse transfer")
    assert journal[0]["recorded_at"] == journal[1]["recorded_at"]
    run("reverse_transfer", (409,), warehouse_id=north, transfer_id=movement_id, command={
        "movement_id": str(uuid4()), "expected_revision": north_revision, "reason": "Wrong site",
    })

    hold = run("reserve", (201,), warehouse_id=north, command=dict(
        item, reservation_id=str(uuid4()), location_id=aisle, expected_revision=north_revision,
        quantity="60", business_reference="ORDER-1",
    ))
    assert hold["result"]["allocated"] == "60"
    transfer(409, intent=dict(command, movement_id=str(uuid4()), quantity="11"))
    assert directory(query, (200, 200)) == [dict(expected_north, reserved="60", available="10"), expected_south]
    assert directory(query, selected=foreign_org, actor="synthetic-foreign") == foreign_rows
    print("Pinned #548 stock directory and inter-warehouse proof passed: 100 -> 70/30, opaque paging, "
          "pool unknowns, signed journal pair, denied/foreign scopes, stale revisions, holds and replay.")


def exercise_admission(example, inventory, sales, identity, uris, db, *, settlement=False):
    scope = identity.TENANT, identity.ORGANIZATION
    foreign_scopes = [(identity.TENANT, identity.OTHER_ORGANIZATION),
                      (identity.OTHER_TENANT, identity.ORGANIZATION)]
    warehouse = str(uuid4())
    with TemporaryDirectory() as directory:
        identity.DIRECTORY = Path(directory) / "identity"
        identity.KEY = identity.DIRECTORY / "issuer-test.key"
        identity.initialize()
        policy_path = identity.DIRECTORY / "identity-policy.json"
        policy = json.loads(policy_path.read_text())
        grants = RESERVE + ADMISSION_READ + SALES_READ
        principals = policy["principals"]
        principals.clear()
        for subject, actor, scopes, permissions in [
            ("operator", identity.ACTOR, [scope], grants + READ + WRITE + SETTLE + ["sales.order.confirm"]),
            ("other-operator", str(uuid4()), [scope], grants + SETTLE),
            ("inventory-only", str(uuid4()), [scope], RESERVE),
            ("admission-reader", str(uuid4()), [scope], ADMISSION_READ),
            ("foreign-operator", str(uuid4()), foreign_scopes, grants + SETTLE),
        ]:
            principals[subject] = {"actor_id": actor, "grants": [
                {"tenant_id": tenant, "organization_id": organization, "permissions": permissions}
                for tenant, organization in scopes
            ]}
        policy_path.write_text(json.dumps(policy))
        env = {**os.environ, "ERP4US_IDENTITY_POLICY": str(policy_path),
               "ERP4US_ISSUER_JWKS": str(identity.DIRECTORY / "issuer-jwks.json"),
               "INVENTORY_MONGO_URI": uris["inventory"], "SALES_MONGODB_URI": uris["sales"],
               "INVENTORY_TENANT_ID": scope[0], "INVENTORY_ORGANIZATION_ID": scope[1],
               "INVENTORY_WAREHOUSE_ID": warehouse}
        provision = subprocess.run([inventory, "provision-warehouse"], env=env, capture_output=True, timeout=35)
        assert provision.returncode == 0, "Inventory warehouse provisioning failed"

        # Seed only draft snapshots (the catalog is outside this proof).
        # Sales records each confirmation and supplies the snapshot to Inventory.
        address = dict(street="Fixture 1", postal_code="00000", city="Example", country="DE")
        customer = dict(id=str(uuid4()), revision=1, code="FIXTURE", name="Synthetic customer",
                        profile=dict(contact="Fixture", address=address, delivery_address=address,
                                     payment_days=30, currency="EUR", language="de"))
        drafts = []
        for _ in range(4 if settlement else 3):
            command = dict(id=str(uuid4()), customer_id=customer["id"], sku="BOOK-1",
                           product_revision="A", pieces="10")
            line = dict(id=str(uuid4()), sku="BOOK-1", product_revision="A", pieces="10",
                        name="Fixture book", unit="EA", unit_price="1.00")
            drafts.append(dict(schema_version=1, tenant_id=scope[0], organization_id=scope[1],
                               created_by=identity.ACTOR, input=command,
                               draft=dict(id=command["id"], status="draft", revision=1, line=line,
                                          created_at="2000-01-01T00:00:00Z", customer=customer,
                                          currency="EUR", total="10.00")))
        db(f"dbi.orders.insertMany({json.dumps(drafts)});", owner="sales")

        pool = dict(tenantId=scope[0], organizationId=scope[1], warehouseId=warehouse,
                    catalogSku="BOOK-1", productRevision="A", unit="EA")
        db(f"""dbi.balances.insertOne({{_id:{json.dumps(pool)}, available:NumberInt(9),
                onHand:NumberInt(9), expected:NumberInt(0), schemaVersion:NumberInt(1)}});""")

        def run(action, expected=200, *, selected=scope, actor="operator", **options):
            bearer = identity.token(subject=actor) if actor else None
            return run_example(example, port, selected, bearer, action, expected=[expected], **options)

        def admit(order, expected=201, *, intent=None, **options):
            return run("admit_order_line", expected, line=line_key(order),
                       command=command if intent is None else intent, **options)

        def read(order, expected=200, **options):
            return run("order_admission", expected, line=line_key(order), **options)

        def line_key(order):
            return dict(order_id=order["id"], line_id=order["line"]["id"])

        def stock():
            return run("stock", warehouse_id=warehouse, selection={"sku": "BOOK-1", "revision": "A"})

        def lifecycle(order, expected=200, **options):
            return run("order_settlement", expected, line=line_key(order), **options)

        def settle(order, intent, expected=201, *, selected=scope, actor="operator", **options):
            request = {
                "scope": dict(zip(("tenant_id", "organization_id"), selected)),
                "line": line_key(order),
                "actor": principals[actor or "operator"]["actor_id"], "command": intent,
            }
            return run("settle_order_line", expected, selected=selected, actor=actor,
                       request=request, **options)

        with owner_http([sales], env) as sales_port:
            headers = dict(zip(("X-Erp4us-Tenant", "X-Erp4us-Organization"), scope))
            confirmed = []
            for record in drafts:
                reply = exchange(sales_port, {
                    "method": "POST", "path": SALES + record["draft"]["id"] + "/confirmation",
                    "body": {"command_id": str(uuid4()), "expected_revision": 1},
                }, headers, identity.token(subject="operator"))
                assert reply["status"] == 200 and reply["body"]["status"] == "confirmed"
                confirmed.append(reply["body"])
            first, second, legacy = confirmed[:3]

            # A pre-existing worker reservation owns the same scoped line key.
            legacy_key = dict(tenantId=scope[0], organizationId=scope[1],
                              orderId=legacy["id"], lineId=legacy["line"]["id"])
            db(f"""dbi.reservations.insertOne({{_id:{json.dumps(legacy_key)}, stock:{json.dumps(pool)},
                    requested:NumberInt(10), reserved:NumberInt(0), outstanding:NumberInt(10),
                    schemaVersion:NumberInt(1), createdAt:new Date("2000-01-01T00:00:01Z"),
                    actor:"inventory.sales-confirmed", sourceEventId:"{legacy['confirmation_event_id']}"}});""")
            legacy_query = f"print(EJSON.stringify(dbi.reservations.findOne({{_id:{json.dumps(legacy_key)}}})));"
            legacy_before = db(legacy_query)
            assert json.loads(legacy_before)["sourceEventId"] == legacy["confirmation_event_id"]

            env["INVENTORY_SALES_ADMISSION_PEER"] = f"127.0.0.1:{sales_port}"
            with owner_http([inventory, "serve"], env) as port:
                adopted = run("create_warehouse", 201, command={
                    "code": "ADMISSION", "name": "Admission fixture", "adopt_warehouse_id": warehouse,
                })
                revision = adopted["revision"]
                bins = {}
                for code, quantity in [("Z", "3"), ("A", "4")]:
                    location = run("create_location", 201, warehouse_id=warehouse, command={
                        "code": code, "name": code, "parent_id": None, "expected_revision": revision,
                    })
                    revision = location["warehouse_revision"]
                    bins[code] = location["id"]
                    run("place", 201, warehouse_id=warehouse, command={
                        "movement_id": str(uuid4()), "location_id": bins[code], "expected_revision": revision,
                        "sku": "BOOK-1", "revision": "A", "direction": "put_away", "quantity": quantity,
                    })
                command = dict(warehouse_id=warehouse, expected_warehouse_revision=revision,
                               expected_order_revision=first["revision"])
                before = stock()
                assert before["total"] == {"physical": "9", "reserved": "0", "available": "9"}
                read(first, 404, actor="admission-reader")
                admit(first, 401, actor=None)
                admit(first, 403, actor="admission-reader")
                admit(first, 403, actor="inventory-only")
                admit(first, 409, intent=dict(command, expected_order_revision=1))
                admit(first, 409, intent=dict(command, expected_warehouse_revision=revision - 1))
                admit(legacy, 409)
                read(legacy, 404)
                for selected in foreign_scopes:
                    admit(first, 403, selected=selected)
                    admit(first, 404, selected=selected, actor="foreign-operator")
                assert stock() == before

                barrier = Barrier(2, timeout=10)

                def compete(order, drop_commit=False):
                    barrier.wait()
                    result = admit(order, drop_commit=drop_commit)
                    if drop_commit:
                        return result
                    assert result["outcome"] == "committed"
                    return result["result"]

                with ThreadPoolExecutor(max_workers=2) as workers:
                    pending = [workers.submit(compete, first, True), workers.submit(compete, second)]
                    saved = [task.result() for task in pending]
                assert sorted(row["allocated"] for row in saved) == ["0", "7"]
                for order, result in zip([first, second], saved):
                    held = result["allocated"] == "7"
                    assert result == {
                        **line_key(order), "order_revision": order["revision"],
                        "confirmation_event_id": order["confirmation_event_id"],
                        "warehouse_id": warehouse, "warehouse_revision": revision, "sku": "BOOK-1",
                        "product_revision": "A", "unit": "EA", "requested": "10",
                        "allocated": "7" if held else "0", "shortage": "3" if held else "10",
                        "commitments": [{"location_id": bins[code], "quantity": quantity}
                                        for code, quantity in [("A", "4"), ("Z", "3")]] if held else [],
                    }
                read(first, 403, actor="inventory-only")
                for selected in foreign_scopes:
                    read(first, 403, selected=selected)
                    read(first, 404, selected=selected, actor="foreign-operator")
                admit(first, 409, actor="other-operator")
                after = stock()
                assert after["total"] == {"physical": "9", "reserved": "7", "available": "2"}
                updated = run("update_warehouse", warehouse_id=warehouse, command={
                    "expected_revision": revision, "name": "Renamed after admission", "active": True,
                })
                assert updated["revision"] == revision + 1
                if settlement:
                    lifecycle(legacy, 409)
                    for order, result in zip([first, second], saved):
                        assert lifecycle(order, actor="admission-reader") == {
                            "admission": result, "current_warehouse_revision": revision + 1,
                            "settlement": None,
                        }
                    lifecycle(first, 401, actor=None)
                    lifecycle(first, 403, actor="inventory-only")
                    for selected in foreign_scopes:
                        lifecycle(first, 403, selected=selected)
                        lifecycle(first, 404, selected=selected, actor="foreign-operator")
                    # Admit a line for positive release using the two remaining pool pieces.
                    run("place", 201, warehouse_id=warehouse, command={
                        "movement_id": str(uuid4()), "location_id": bins["Z"],
                        "expected_revision": revision + 1, "sku": "BOOK-1", "revision": "A",
                        "direction": "put_away", "quantity": "2",
                    })
                    releasable = confirmed[3]
                    release_admission = admit(releasable, intent=dict(
                        command, expected_warehouse_revision=revision + 1,
                    ))["result"]
                    assert release_admission["allocated"] == "2"
                    assert stock()["total"] == {"physical": "9", "reserved": "9", "available": "0"}

        # Restart Inventory over the same store, with Sales offline. The original
        # actor's exact replay must use the saved evidence, not current layout or stock.
        with owner_http([inventory, "serve"], env) as port:
            for order, result in zip([first, second], saved):
                assert read(order, actor="admission-reader") == result
                assert admit(order, 200) == {"outcome": "replayed", "result": result}
            admit(first, 409, intent=dict(command, expected_warehouse_revision=revision + 1))
            if not settlement:
                assert stock() == after
            else:
                pairs = sorted(zip([first, second], saved), key=lambda pair: pair[1]["allocated"])
                (zero, empty), (partial, held) = pairs

                def intent(admission, action):
                    return {
                        "action": action, "reason": "Reviewed Inventory decision",
                        "warehouse_id": warehouse, "expected_warehouse_revision": revision + 1,
                        "expected_order_revision": admission["order_revision"],
                        "confirmation_event_id": admission["confirmation_event_id"],
                        "commitments": admission["commitments"],
                    }

                consume = intent(held, "consume")
                release_zero = intent(empty, "release")
                release = intent(release_admission, "release")
                settle(partial, consume, 401, actor=None)
                settle(partial, consume, 403, actor="admission-reader")
                for selected in foreign_scopes:
                    settle(partial, consume, 403, selected=selected)
                    settle(partial, consume, 404, selected=selected, actor="foreign-operator")
                settle(legacy, consume, 409)
                for change in (
                    {"expected_warehouse_revision": revision}, {"expected_order_revision": 1},
                    {"confirmation_event_id": str(uuid4())},
                    {"commitments": list(reversed(consume["commitments"]))},
                ):
                    settle(partial, dict(consume, **change), 409)
                settle(zero, intent(empty, "consume"), 409)
                assert lifecycle(partial)["settlement"] is None
                assert stock()["total"] == {"physical": "9", "reserved": "9", "available": "0"}

                def assert_result(result, command, quantity, physical, effects):
                    assert datetime.fromisoformat(result["recorded_at"]).utcoffset() is not None
                    assert result == {
                        "intent": command, "actor": identity.ACTOR, "recorded_at": result["recorded_at"],
                        "quantity": quantity, "physical_delta": physical, "effects": effects,
                    }

                closed_zero = settle(zero, release_zero)["result"]
                assert_result(closed_zero, release_zero, "0", "0", [])
                assert stock()["total"] == {"physical": "9", "reserved": "9", "available": "0"}
                consumed = settle(partial, consume, drop_commit=True)
                assert_result(consumed, consume, "7", "-7", [
                    {"location_id": bins[code], "physical_delta": delta, "held_delta": delta, "free_delta": "0"}
                    for code, delta in [("A", "-4"), ("Z", "-3")]
                ])
                released = settle(releasable, release)["result"]
                assert_result(released, release, "2", "0", [{
                    "location_id": bins["Z"], "physical_delta": "0", "held_delta": "-2", "free_delta": "2",
                }])
                terminal = [(zero, empty, release_zero, closed_zero), (partial, held, consume, consumed),
                            (releasable, release_admission, release, released)]
                settled_stock = stock()
                assert settled_stock["total"] == {"physical": "2", "reserved": "0", "available": "2"}
                assert {row["location_id"]: (row["physical"], row["reserved"], row["available"])
                        for row in settled_stock["buckets"] if row["location_id"]} == {
                    bins["A"]: ("0", "0", "0"), bins["Z"]: ("2", "0", "2"),
                }
                updated = run("update_warehouse", warehouse_id=warehouse, command={
                    "expected_revision": revision + 1, "name": "Renamed after settlement", "active": True,
                })
                assert updated["revision"] == revision + 2

        if settlement:
            with owner_http([inventory, "serve"], env) as port:
                for order, admission, command, result in terminal:
                    assert lifecycle(order, actor="admission-reader") == {
                        "admission": admission, "current_warehouse_revision": revision + 2,
                        "settlement": result,
                    }
                    assert read(order) == admission
                    assert settle(order, command, 200) == {"outcome": "replayed", "result": result}
                settle(partial, consume, 409, actor="other-operator")
                settle(partial, dict(consume, expected_warehouse_revision=revision + 2), 409)
                settle(partial, dict(consume, action="release"), 409)
                assert stock() == settled_stock
            disabled = {key: value for key, value in env.items() if key != "INVENTORY_SALES_ADMISSION_PEER"}
            with owner_http([inventory, "serve"], disabled) as port:
                settle(partial, consume, 503)
                assert lifecycle(partial)["settlement"] == consumed
            assert db('print(dbi.stock_movements.countDocuments({"_id.kind":"located-order-settlement"}));') == "3"
            print("Pinned settlement proof passed: exact release, consume, readback, denials, conflicts, "
                  "lost response, restart, and stock reconciliation.")
        assert db(legacy_query) == legacy_before
        assert db('print(dbi.reservations.countDocuments({locatedAdmission:{$exists:true}}));') == (
            "3" if settlement else "2"
        )
    print("Pinned Sales and Inventory proof passed: scoped admission, competing orders, legacy conflict, "
          "lost committed reply and exact replay after restart.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--owner-root", type=Path, required=True)
    parser.add_argument("--inventory", type=Path, required=True)
    parser.add_argument("--sales", type=Path)
    parser.add_argument("--example", type=Path, required=True)
    parser.add_argument("--master-data", type=Path)
    parser.add_argument("--scoped-example", type=Path)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--settlement", action="store_true", help="run the joined #535 settlement proof")
    mode.add_argument("--reconciliation", action="store_true", help="run the Inventory #574/#576 proof")
    args = parser.parse_args()
    if bool(args.master_data) != bool(args.scoped_example):
        parser.error("--master-data and --scoped-example must be supplied together")
    if not args.reconciliation and args.sales is None:
        parser.error("--sales is required outside the standalone reconciliation proof")
    root = args.owner_root.resolve()
    head = subprocess.check_output(["git", "-C", root, "rev-parse", "HEAD"], text=True).strip()
    expected_owner = SETTLEMENT_OWNER if args.settlement else OWNER
    contract = None
    if args.reconciliation:
        from warehouse_reconciliation import OWNER as RECONCILIATION_OWNER, OwnerContract
        expected_owner = RECONCILIATION_OWNER
    if head != expected_owner or subprocess.run(["git", "-C", root, "diff", "--quiet", "HEAD"]).returncode:
        parser.error(f"the owner checkout must be clean at {expected_owner}")
    if args.reconciliation:
        contract = OwnerContract(root)
    sys.path.insert(0, str(root / "tests/integration"))
    import identity_fixture
    from inventory_stock_threshold import inventory_http

    with replica_set() as (port, uris, db):
        # A remote Docker daemon can publish a port in a different loopback namespace.
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=3):
                pass
        except OSError:
            parser.error("the Docker-published Mongo fixture port is unreachable on the runner's loopback")
        shared = (args.scoped_example.resolve(), args.master_data.resolve(), root) if args.master_data else None
        if not args.settlement:
            exercise(args.example.resolve(), args.inventory.resolve(), identity_fixture, inventory_http,
                     uris, db, shared=shared, contract=contract)
        if not args.reconciliation:
            exercise_admission(args.example.resolve(), args.inventory.resolve(), args.sales.resolve(),
                               identity_fixture, uris, db, settlement=args.settlement)


if __name__ == "__main__":
    main()
