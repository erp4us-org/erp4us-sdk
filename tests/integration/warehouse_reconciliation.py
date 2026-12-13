"""Rehearse the SDK against pinned Inventory count and transfer HTTP fixtures."""

import hashlib
import json
import subprocess
from uuid import uuid4

from jsonschema import Draft202012Validator
import yaml

OWNER = "5c822ff9b34748ad27a2823002bb34a3c0903809"
OPENAPI = "contracts/openapi/inventory-v1.yaml"
OPENAPI_SHA256 = "a937529ee5f63f302dd61cd1736f339bd3807813f35a611e9263856a990af0cd"
COUNT_READ = ["inventory.warehouse-stock.count.read"]
COUNT_RECORD = ["inventory.warehouse-stock.count.record"]
COUNT_RECONCILE = ["inventory.warehouse-stock.count.reconcile"]
WAREHOUSES = "/v1/inventory/warehouses"


class OwnerContract:
    def __init__(self, owner_root, *, revision=OWNER, digest=OPENAPI_SHA256):
        blob = subprocess.check_output(["git", "-C", owner_root, "show", f"{revision}:{OPENAPI}"])
        assert hashlib.sha256(blob).hexdigest() == digest, "unexpected Inventory OpenAPI"
        self.spec = yaml.safe_load(blob)

    def validate(self, value, schema):
        Draft202012Validator(
            {**schema, "components": self.spec["components"]},
            format_checker=Draft202012Validator.FORMAT_CHECKER,
        ).validate(value)

    def exchange(self, request, reply):
        assert request["path"].startswith(f"{WAREHOUSES}/")
        route_parts = request["path"].split("/")
        warehouse = route_parts[4]
        route_parts[4] = "{warehouse_id}"
        if len(route_parts) >= 7:
            route_parts[6] = "{count_id}" if route_parts[5] == "stock-counts" else "{transfer_id}"
        route = self.spec["paths"]["/".join(route_parts)]
        operation = route[request["method"].lower()]
        self.validate(warehouse, {"$ref": "#/components/schemas/CanonicalId"})
        if "query" in request:
            parameters = {param["name"]: param["schema"] for param in operation.get("parameters", [])
                          if param.get("in") == "query"}
            for name, value in request["query"].items():
                self.validate(value, parameters[name])
        if "body" in request:
            self.validate(request["body"], operation["requestBody"]["content"]["application/json"]["schema"])
        self.validate_response(operation, reply)

    def validate_response(self, operation, reply):
        response = operation["responses"][str(reply["status"])]
        if "$ref" in response:
            response = self.spec["components"]["responses"][response["$ref"].rsplit("/", 1)[1]]
        if "content" in response:
            self.validate(json.loads(reply["body"]), response["content"]["application/json"]["schema"])


def exercise_reconciliation(run, db, scope, foreign_scopes, contract):
    def site(code, physical, reserved):
        warehouse = run("create_warehouse", (201,), command={"code": code, "name": code})["id"]
        layout = run("locations", warehouse_id=warehouse)
        bin_id = layout["rows"][0]["id"]
        key = dict(tenantId=scope[0], organizationId=scope[1], warehouseId=warehouse, locationId=bin_id,
                   item=dict(catalogSku="BOLT-9", productRevision="B.2", unit="EA"))
        db(f'dbi.balances.insertOne({{_id:{json.dumps(key)}, schemaVersion:NumberInt(1),'
           f'onHand:NumberInt({physical}), available:NumberInt({physical - reserved})}});')
        return warehouse, bin_id, layout["warehouse_revision"]

    north, source, north_revision = site("COUNT-NORTH", 20, 5)
    south, destination, south_revision = site("COUNT-SOUTH", 3, 0)
    item = dict(sku="BOLT-9", revision="B.2")
    source_position = dict(item, location_id=source)
    destination_position = dict(item, location_id=destination)
    exchanges = []

    def observe(request, reply):
        contract.exchange(request, reply)
        exchanges.append((request, json.loads(reply["body"]) if reply["body"] else None))

    def at(action, status=200, *, warehouse=north, actor="synthetic-writer",
           selected=scope, conflict=None, **options):
        return run(action, (status,), warehouse_id=warehouse, actor=actor, selected=selected,
                   observe=observe, count_conflict=conflict, **options)

    def stock(warehouse, position):
        return at("stock_for_count", warehouse=warehouse, position=position)

    def count(position, snapshot, observed):
        return dict(position, count_id=str(uuid4()), unit="EA", snapshot=snapshot,
                    observed_physical=observed, reason="Physical bin count")

    def record(command, status=201, **options):
        return at("record_stock_count", status, command=command, **options)

    def reconcile(command, status, *, count_id, **options):
        return at("reconcile_stock_count", status, count_id=count_id, command=command, **options)

    def approval():
        return {"movement_id": str(uuid4()), "reason": "Verified discrepancy"}

    initial = stock(north, source_position)
    snapshot = initial["count_snapshot"]
    assert snapshot == {"warehouse_revision": north_revision, "stock_revision": 0}
    assert initial["total"] == {"physical": "20", "reserved": "5", "available": "15"}
    legacy_stock = run("stock", warehouse_id=north, selection=source_position)
    assert legacy_stock == {key: value for key, value in initial.items() if key != "count_snapshot"}
    intent = count(source_position, snapshot, "18")
    count_id = intent["count_id"]
    record(intent, 401, actor=None)
    record(intent, 403, actor="synthetic-count-reader")
    record(intent, 403, actor="synthetic-count-reconciler")
    recorded = record(intent, actor="synthetic-counter")
    post_request, post_response = exchanges[-1]
    assert post_request == {"method": "POST", "path": f"{WAREHOUSES}/{north}/stock-counts", "body": intent}
    observation = recorded["result"]
    assert observation == post_response
    assert recorded["outcome"] == "committed" and observation["variance"] == "-2"
    assert observation["status"] == "discrepancy" and observation["movement_id"] is None
    assert (observation["expected_physical"], observation["expected_reserved"]) == ("20", "5")
    assert stock(north, source_position) == initial
    assert record(intent, 200, actor="synthetic-counter") == {"outcome": "replayed", "result": observation}
    record(dict(intent, reason="Changed observation"), 409, actor="synthetic-counter",
           conflict="ReplayConflict")
    at("stock_count", 403, count_id=count_id, actor="synthetic-counter")
    at("stock_count_reconciliation", 404, count_id=count_id, actor="synthetic-count-reader")
    for selected in foreign_scopes:
        at("stock_count", 403, count_id=count_id, selected=selected)
        at("stock_count", 404, count_id=count_id, actor="synthetic-foreign", selected=selected)
    assert at("stock_count", count_id=count_id, actor="synthetic-count-reader") == observation

    blocked = count(source_position, snapshot, "0")
    assert record(blocked)["result"]["observed_physical"] == "0"
    reconcile(approval(), 409, count_id=blocked["count_id"], conflict="ReservationConflict")
    command = approval()
    reconcile(command, 403, count_id=count_id, actor="synthetic-counter")
    reconcile(command, 403, count_id=count_id, actor="synthetic-count-reader")
    committed = reconcile(command, 201, count_id=count_id, actor="synthetic-count-reconciler")
    put_request, put_response = exchanges[-1]
    assert put_request == {"method": "PUT", "path": f"{WAREHOUSES}/{north}/stock-counts/{count_id}/reconciliation",
                           "body": command}
    adjustment = committed["result"]
    assert committed["outcome"] == "committed" and adjustment == put_response
    assert adjustment["before"] == initial["total"] and adjustment["warehouse_delta"] == "-2"
    assert adjustment["after"] == {"physical": "18", "reserved": "5", "available": "13"}
    assert reconcile(command, 200, count_id=count_id, actor="synthetic-count-reconciler") == {
        "outcome": "replayed", "result": adjustment,
    }
    assert at("stock_count_reconciliation", count_id=count_id, actor="synthetic-count-reader") == adjustment
    rerecorded = record(intent, 200, actor="synthetic-counter")["result"]
    assert rerecorded == dict(observation, status="reconciled", movement_id=command["movement_id"])
    listed = run("stock_counts", (200, 200), warehouse_id=north, position=source_position, limit=1,
                 actor="synthetic-count-reader", observe=observe)
    (first_request, first), (second_request, second) = exchanges[-2:]
    assert first_request == {"method": "GET", "path": f"{WAREHOUSES}/{north}/stock-counts",
                             "query": dict(source_position, limit=1)}
    assert second_request == dict(first_request, query=dict(first_request["query"], after=first["next_after"]))
    assert listed == first["rows"] + second["rows"] and second["next_after"] is None
    assert [row["count_id"] for row in listed] == sorted([count_id, blocked["count_id"]])

    before_source = stock(north, source_position)
    before_destination = stock(south, destination_position)
    pending = []
    for warehouse, position, before, observed in (
        (north, source_position, before_source, "17"), (south, destination_position, before_destination, "4"),
    ):
        intent = count(position, before["count_snapshot"], observed)
        pending.append((warehouse, record(intent, warehouse=warehouse)["result"]["count_id"]))

    movement_id = str(uuid4())
    posting = dict(item, movement_id=movement_id, source_location_id=source, destination_location_id=destination,
                   expected_revision=north_revision, destination_warehouse_id=south,
                   destination_expected_revision=south_revision, quantity="7", business_reference="INTERNAL-7")

    def transfer(status=201, *, command=posting, actor="synthetic-writer"):
        return at("post_inter_warehouse_transfer", status, command=command, reason="Supply the south bin",
                  actor=actor)

    transfer(403, actor="synthetic-journal-reader")
    transfer(409, command=dict(posting, expected_revision=north_revision + 1))
    assert transfer() == {"outcome": "committed", "movement_id": movement_id}
    assert exchanges[-1][0] == {
        "method": "POST", "path": f"{WAREHOUSES}/{north}/stock-transfers",
        "body": dict(posting, unit="EA", reason="Supply the south bin"),
    }
    assert transfer(200) == {"outcome": "replayed", "movement_id": movement_id}
    transfer(409, command=dict(posting, quantity="8"))

    def detail(status=200, **options):
        return at("inter_warehouse_transfer", status, transfer_id=movement_id, **options)

    detail(403, actor="synthetic-count-reader")
    for selected in foreign_scopes:
        detail(404, actor="synthetic-foreign", selected=selected)
    posted = detail(actor="synthetic-journal-reader")
    assert posted == detail(warehouse=south, actor="synthetic-journal-reader")
    assert posted["quantity"] == "7" and posted["reason"] == "Supply the south bin"
    assert posted["source"]["warehouse_revision"] == north_revision
    assert posted["destination"]["warehouse_revision"] == south_revision
    for evidence, warehouse, position, before, physical, reserved, available in (
        ("source", north, source_position, before_source, "11", "5", "6"),
        ("destination", south, destination_position, before_destination, "10", "0", "10"),
    ):
        after = stock(warehouse, position)
        old_revision = before["count_snapshot"]["stock_revision"]
        assert after["count_snapshot"]["stock_revision"] == old_revision + 1
        assert after["total"] == {"physical": physical, "reserved": reserved, "available": available}
        assert posted["reconciliation"][evidence] == {
            "before": dict(before["total"], stock_revision=old_revision),
            "after": dict(after["total"], stock_revision=old_revision + 1),
        }
    for warehouse, pending_id in pending:
        reconcile(approval(), 409, warehouse=warehouse, count_id=pending_id, conflict="StaleSnapshot")

    for warehouse, kind, delta in ((north, "location-transfer", "-7"), (south, "location-transfer-receipt", "7")):
        rows = run("extended_journal", warehouse_id=warehouse)
        row, = [row for row in rows if row["references"].get("movement_id") == movement_id]
        assert row["kind"] == kind and row["warehouse_delta"] == delta
    transfer(command=dict(posting, movement_id=str(uuid4()), quantity="1"))
    assert stock(north, source_position)["total"]["physical"] == "10"
    assert detail() == detail(warehouse=south) == posted
    assert at("stock_count_reconciliation", count_id=count_id) == adjustment

    # Seed the exact pre-#576 pair shape used by the pinned owner's historical fixture.
    historical_id = str(uuid4())
    prefix = dict(tenantId=scope[0], organizationId=scope[1])
    keys = [dict(prefix, warehouseId=warehouse, kind=kind, movementId=historical_id)
            for warehouse, kind in ((north, "location-transfer"), (south, "location-transfer-receipt"))]
    endpoints = [dict(prefix, warehouseId=warehouse, locationId=bin_id,
                      item=dict(catalogSku=item["sku"], productRevision=item["revision"], unit="EA"))
                 for warehouse, bin_id in ((north, source), (south, destination))]
    db(f'''
        const [source, destination] = {json.dumps(endpoints)};
        const intent = {{source, destination, quantity:NumberInt(1), businessReference:"EARLIER",
                         warehouseRevision:NumberInt({north_revision}),
                         destinationWarehouseRevision:NumberInt({south_revision}), actor:"{posted["actor"]}"}};
        dbi.stock_movements.insertMany({json.dumps(keys)}.map(_id => ({{
            _id, intent, schemaVersion:NumberInt(1), createdAt:ISODate("2026-12-01T10:00:00Z")
        }})));
    ''')
    historical = dict(posted, movement_id=historical_id, quantity="1", business_reference="EARLIER",
                      reason=None, recorded_at="2026-12-01T10:00:00Z", reconciliation=None)
    for warehouse in (north, south):
        actual = at("inter_warehouse_transfer", warehouse=warehouse, transfer_id=historical_id)
        assert actual == historical
    print("Pinned Inventory reconciliation passed: exact OpenAPI, scoped count/transfer commands, "
          "replay, held stock, stale positions and legacy transfer evidence.")
