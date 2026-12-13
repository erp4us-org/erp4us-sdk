"""Verify the Warehouse SDK's 1000 EA refill against pinned Inventory #582."""

import argparse
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
from tempfile import TemporaryDirectory

from warehouse_reconciliation import OwnerContract
from warehouse_workflow import owner_http, replica_set, run_example

OWNER = "944cc33be3d5e45296bea782d0167e95354b8818"
OPENAPI_SHA256 = "bafc8ab3d574748ddaba38fd1d5910aabd48b9d22784dec19a6e7739a65dff52"
OWNER_FIXTURE = "contracts/examples/inventory/managed-kanban-v1.json"
SDK_FIXTURE = (Path(__file__).resolve().parents[2] /
               "crates/erp4us-warehouse/tests/fixtures/managed-kanban-v1.json")
POINTS = "/v1/inventory/kanban/replenishment-points"
REQUESTS = "/v1/inventory/kanban/requests"
WRITER = "synthetic-writer"


class KanbanContract(OwnerContract):
    def __init__(self, owner_root):
        super().__init__(owner_root, revision=OWNER, digest=OPENAPI_SHA256)
        original = subprocess.check_output(["git", "-C", owner_root, "show", f"{OWNER}:{OWNER_FIXTURE}"])
        assert SDK_FIXTURE.read_bytes() == original, "SDK fixture differs from owner's pinned example"
        fixture = json.loads(original)
        for field, schema in (("setup", "KanbanSetup"), ("signal", "KanbanSignal"),
                              ("fulfill", "KanbanFulfill"), ("completed", "KanbanRequest")):
            self.validate(fixture[field], {"$ref": f"#/components/schemas/{schema}"})
        self.terms = fixture["setup"]["terms"]

    def exchange(self, request, reply):
        path = request["path"]
        if path.startswith(POINTS + "/"):
            route, identifier = POINTS + "/{point_id}", path.split("/")[-1]
        elif path.startswith(REQUESTS + "/"):
            identifier, *suffix = path.removeprefix(REQUESTS + "/").split("/")
            route = "/".join([REQUESTS, "{request_id}", *suffix])
        else:
            assert path == REQUESTS
            route, identifier = path, None
        if identifier is not None:
            self.validate(identifier, {"$ref": "#/components/schemas/CanonicalId"})
        operation = self.spec["paths"][route][request["method"].lower()]
        if "requestBody" in operation:
            self.validate(request["body"], operation["requestBody"]["content"]["application/json"]["schema"])
        else:
            assert "body" not in request
        query_schemas = {p["name"]: p["schema"] for p in operation.get("parameters", []) if p.get("in") == "query"}
        for name, value in request.get("query", {}).items():
            self.validate(value, query_schemas[name])
        self.validate_response(operation, reply)
        if reply["status"] in (401, 403, 404, 409):
            assert not reply["body"], "Kanban owner failure carries no problem code"


def exercise(example, inventory, owner, contract, uris, db):
    identity = owner.identity
    scope = identity.TENANT, identity.ORGANIZATION
    foreign_scopes = [(identity.TENANT, identity.OTHER_ORGANIZATION),
                      (identity.OTHER_TENANT, identity.ORGANIZATION)]
    with TemporaryDirectory() as directory:
        env, fulfiller = owner.configure_auth(directory, {
            **os.environ, "INVENTORY_MONGO_URI": uris["inventory"],
            "INVENTORY_WAREHOUSE_ID": owner.new_id(),
        })
        subprocess.run([inventory, "provision-warehouse"], env=env, check=True, timeout=35)
        wire = []

        def observe(request, reply):
            contract.exchange(request, reply)
            wire.append(request)

        def run(action, *expected, subject=owner.OPERATOR, selected=scope, kanban=True, **options):
            bearer = identity.token(subject=subject) if subject else None
            return run_example(example, port, selected, bearer, action, expected=list(expected or (200,)),
                               observe=observe if kanban else None, **options)

        def setup(command, *expected, subject=WRITER):
            return run("setup_kanban_point", *expected, subject=subject, point_id=point, command=command)

        def signal(command, *expected, subject=WRITER, **options):
            return run("signal_kanban_empty", *expected, subject=subject, command=command, **options)

        def fulfill(command, *expected, **options):
            return run("fulfill_kanban_request", *expected, request_id=request_id, command=command, **options)

        def stock(position):
            return run("stock_for_count", warehouse_id=position["warehouse_id"], kanban=False,
                       position={"sku": terms["sku"], "revision": terms["revision"],
                                 "location_id": position["location_id"]})

        with owner_http([inventory, "serve"], env) as port:
            central = owner.warehouse(port, "KANBAN-CENTRAL")
            source = owner.bin_at(port, central, "BULK", 1)
            owner.bin_at(port, central, "SECOND", 2)  # Make source and destination layout revisions distinct.
            destination = owner.bin_at(port, owner.warehouse(port, "KANBAN-LINE"), "LINE", 1)
            owner.seed_stock(port, source, db, "")
            owner.hold(port, source, "200")
            terms = contract.terms | {"source": source, "destination": destination}
            point, request_id = owner.new_id(), owner.new_id()
            configuration = {"expected_revision": 0, "active": True, "terms": terms}
            setup(configuration, 403, subject=owner.READER)
            created = setup(configuration, 201)
            assert wire[-1] == {"method": "PUT", "path": f"{POINTS}/{point}", "body": configuration}
            assert created["revision"] == 1 and created["terms"] == terms and created["configured_by"] == identity.ACTOR
            assert run("kanban_point", point_id=point) == created
            setup(configuration, 409)

            first = {"point_id": point, "request_id": request_id, "expected_point_revision": created["revision"]}
            second = first | {"request_id": owner.new_id()}
            before = stock(source)
            signal(first, 401, subject=None)
            signal(first, 403, subject=owner.READER)
            outstanding = signal(first, 201, drop_commit=True)
            assert wire[-1] == {"method": "POST", "path": REQUESTS, "body": first}
            assert signal(first, 200) == {"outcome": "replayed", "result": outstanding}
            assert outstanding["terms"] == terms and outstanding["signaled_by"] == identity.ACTOR
            assert outstanding["status"] == "outstanding" and outstanding["completion"] is None
            assert stock(source) == before
            signal(first | {"expected_point_revision": 2}, 409)
            assert signal(second, 201)["outcome"] == "committed"
            for other_scope in foreign_scopes:
                run("kanban_request", 404, selected=other_scope, request_id=request_id)
                run("kanban_request", 403, subject=owner.READER, selected=other_scope, request_id=request_id)

            filters = {"point_id": point, "status": "outstanding", "limit": 1}
            listing = run("kanban_requests", 200, 200, **filters)
            assert listing["has_more"] is False
            assert [row["request_id"] for row in listing["rows"]] == sorted([request_id, second["request_id"]])
            assert wire[-2:] == [
                {"method": "GET", "path": REQUESTS, "query": filters},
                {"method": "GET", "path": REQUESTS, "query": filters | {"after": listing["rows"][0]["request_id"]}},
            ]

            empty = stock(destination)
            assert empty["total"] is None and "count_snapshot" not in empty
            location = run("location", kanban=False, subject="synthetic-admission-operator", **destination)
            assert location["active"]
            snapshots = {
                "source_snapshot": before["count_snapshot"],
                "destination_snapshot": {"warehouse_revision": location["warehouse_revision"], "stock_revision": 0},
            }
            fulfill(snapshots, 403, subject=WRITER)
            stale = snapshots | {"source_snapshot": snapshots["source_snapshot"] | {"stock_revision": 0}}
            fulfill(stale, 409)
            assert run("kanban_request", request_id=request_id) == outstanding
            disabled = configuration | {"expected_revision": 1, "active": False}
            assert not setup(disabled, 200)["active"]
            fulfill(snapshots, 409)
            edited = configuration | {"expected_revision": 2, "terms": terms | {"container_quantity": "700"}}
            assert setup(edited, 200)["revision"] == 3

            completed = fulfill(snapshots, 201, drop_commit=True)
            assert wire[-1] == {"method": "PUT", "path": f"{REQUESTS}/{request_id}/fulfillment", "body": snapshots}
            assert completed["terms"] == terms and completed["point_revision"] == 1
            assert completed["completion"]["fulfilled_by"] == fulfiller

        with owner_http([inventory, "serve"], env) as port:
            assert fulfill(snapshots) == {"outcome": "replayed", "result": completed}
            assert signal(first, 200) == {"outcome": "replayed", "result": completed}
            fulfill(snapshots, 409, subject=owner.OTHER_ACTOR)
            fulfill(stale, 409)
            assert run("kanban_request", request_id=request_id) == completed
            assert run("kanban_requests", point_id=point, status="completed") == {
                "rows": [completed], "has_more": False,
            }
            movement = completed["completion"]["movement_id"]
            reference = f"kanban:{request_id}"
            for position, kind, delta in (
                (source, "location-transfer", "-1000"),
                (destination, "location-transfer-receipt", "1000"),
            ):
                journal = run("extended_journal", warehouse_id=position["warehouse_id"], kanban=False)
                row, = [entry for entry in journal if entry["references"].get("business_reference") == reference]
                assert row["references"]["movement_id"] == movement and row["actor"] == fulfiller
                assert (row["kind"], row["warehouse_delta"], row["quantity"]) == (kind, delta, "1000")
                assert row["source"] == source and row["destination"] == destination
                assert row["item"] == {"sku": terms["sku"], "revision": terms["revision"]}
            assert stock(source)["total"] == owner.quantities(800, 200)
            assert stock(destination)["total"] == owner.quantities(1000)
    print("Kanban SDK refill passed: pinned wire, denied/stale/conflicting writes, scoped paging, "
          "1000 EA transfer, exact retries and linked journal pair after restart.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--owner-root", type=Path, required=True)
    parser.add_argument("--inventory", type=Path)
    parser.add_argument("--example", type=Path)
    parser.add_argument("--fixtures-only", action="store_true")
    args = parser.parse_args()
    root = args.owner_root.resolve()
    contract = KanbanContract(root)
    print(f"Verified Kanban example and OpenAPI at {OWNER}.")
    if args.fixtures_only:
        return
    if args.inventory is None or args.example is None:
        parser.error("--inventory and --example are required for the live rehearsal")
    head = subprocess.check_output(["git", "-C", root, "rev-parse", "HEAD"], text=True).strip()
    if head != OWNER or subprocess.run(["git", "-C", root, "diff", "--quiet", "HEAD"]).returncode:
        parser.error(f"the owner checkout must be clean at {OWNER}")
    sys.path.insert(0, str(root / "tests/integration"))
    import inventory_kanban as owner

    with replica_set() as (port, uris, db):
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=3):
                pass
        except OSError:
            parser.error("the Docker-published Mongo fixture port is unreachable on the runner's loopback")
        exercise(args.example.resolve(), args.inventory.resolve(), owner, contract, uris, db)


if __name__ == "__main__":
    main()
