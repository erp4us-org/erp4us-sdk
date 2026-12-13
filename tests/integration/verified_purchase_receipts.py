"""Verify the warehouse SDK against the exact opt-in Inventory receiving proof."""

import argparse
import json
import os
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
from urllib.parse import urlsplit

from joined_receipt_timing import archive_owner, receiving_stack, verified_blobs
from warehouse_reconciliation import OwnerContract
from warehouse_workflow import RESERVATIONS, run_example

OWNER = "f704c2b1662f0747117ef987bcd5338aa795ab86"
LOCK_SHA256 = "76d43016f755f8889fe1a5126c591b8e76a18909072206ea132fe43fbe233a4b"
OPENAPI_SHA256 = "e47b0e8b0eb8f93c55a8612cc2f8d216c0a0c05bba51b14ba020b59ed8628285"
ROUTE = (RESERVATIONS + "{order_id}/{line_id}/material-plan"
         "/purchase-orders/{purchase_order_id}/lines/{purchase_line_id}/receipts")
PREPARE = "prepare_purchase_receipt"
REOPEN = "reopen_purchase_receipt"
CONFIRM = "confirm_purchase_receipt"
ALLOCATION = "purchase_receipt_allocation"
NOT_FOUND = "PurchaseReceiptNotFoundOrUnavailable"


def exercise(example, contract, command):
    # Import the pinned Backend's unmodified scenario in its disposable checkout.
    from identity_fixture import ORGANIZATION, TENANT, token
    from novamotion_scenario import (
        FOREIGN_SCOPES, SCENARIO, call, partner, seed_material_plan, seed_order, seed_purchase,
    )
    from purchase_receipt_timing import LOCATION_ADMIN, READER, RECEIVER
    from procurement_handoff import PROCUREMENT
    from sales_inventory import INVENTORY, SALES
    from smoke import base as MASTER_DATA
    from smoke import wait_until_ready

    for owner in (MASTER_DATA, SALES, INVENTORY, PROCUREMENT):
        wait_until_ready(owner)
    order = seed_order(partner("customer", SCENARIO["customer"]))
    plan, _, shortages = seed_material_plan(order)
    _, _, purchase = seed_purchase(plan, partner("supplier", SCENARIO["supplier"]))
    lines = {row["sku"]: row for row in purchase["lines"]}
    sensor, spindle = lines["NM-SENSOR"], lines["NM-SPINDLE"]
    assert sensor["pieces"] == spindle["pieces"] == "10"

    def line(item):
        return {key: plan[key] for key in ("order_id", "line_id")} | {
            "purchase_order_id": purchase["purchase_order_id"],
            "purchase_line_id": item["purchase_line_id"],
        }

    scope = (TENANT, ORGANIZATION)
    origin = urlsplit(INVENTORY)
    assert origin.scheme == "http" and origin.hostname == "127.0.0.1"

    def sdk(action, status=200, *, actor=RECEIVER, selected=scope, **options):
        bearer = None if actor is None else token(subject=actor)
        return run_example(example, origin.port, selected, bearer, action, expected=[status], **options)

    def receipt(action, status=200, *, item=sensor, payload=None, owner_error=None, **options):
        selection = line(item)
        route = ROUTE + ("/intent" if action in (PREPARE, REOPEN) else "")
        method = "POST" if action in (PREPARE, CONFIRM) else "GET"
        request = {"method": method, "path": route.format(**selection)}
        if payload is not None:
            request["body"] = payload
        operation = contract.spec["paths"][route][method.lower()]
        observed = []

        def verify(outgoing, reply):
            assert outgoing == request
            if payload is not None:
                schema = operation["requestBody"]["content"]["application/json"]["schema"]
                contract.validate(payload, schema)
            contract.validate_response(operation, reply)
            if status in (200, 201):
                observed.append(json.loads(reply["body"]))

        result = sdk(action, status, line=selection, observe=verify, owner_error=owner_error,
                     **({"command": payload} if payload is not None else {}), **options)
        if status in (200, 201):
            if options.get("drop_commit") or payload is None:
                assert result == observed[0]
            else:
                assert result == {
                    "outcome": "committed" if status == 201 else "replayed",
                    "result": observed[0],
                }
                return result["result"]
        return result

    command("docker", "compose", "exec", "-T", "inventory",
            "/usr/local/bin/inventory", "provision-warehouse")
    warehouse = plan["warehouse_id"]
    layout = f"/v1/inventory/warehouses/{warehouse}"
    call("/v1/inventory/warehouses", origin=INVENTORY, subject=LOCATION_ADMIN, statuses=(201,),
         body={"adopt_warehouse_id": warehouse, "code": "RECEIVING", "name": "Receiving"})

    def make_bin(code, revision):
        location = call(layout + "/locations", origin=INVENTORY, subject=LOCATION_ADMIN,
                        statuses=(201,), body={"expected_revision": revision, "code": code, "name": code})
        return {"warehouse_id": warehouse, "location_id": location["id"]}

    bin_a, bin_b = make_bin("BIN-A", 1), make_bin("BIN-B", 2)

    def stock(item, destination=None):
        selection = {"sku": item["sku"], "revision": item["revision"]}
        if destination is None:
            return sdk("stock", warehouse_id=warehouse, selection=selection)
        position = dict(selection, location_id=destination["location_id"])
        return sdk("stock_for_count", warehouse_id=warehouse, position=position)

    pool_before = stock(sensor)["buckets"]
    first_prepare = {"pieces": "4", "acknowledged_receipt_id": None, "destination": bin_a}
    receipt(PREPARE, 401, actor=None, payload=first_prepare)
    receipt(PREPARE, 403, actor=READER, payload=first_prepare)
    receipt(ALLOCATION, 403, actor=LOCATION_ADMIN)
    for foreign in FOREIGN_SCOPES:
        receipt(PREPARE, 403, selected=foreign, payload=first_prepare)
        receipt(ALLOCATION, 403, selected=foreign)
    for malformed in (
        {**first_prepare, "pieces": 4},
        {**first_prepare, "destination": None},
        {**first_prepare, "unit": "BOX"},
    ):
        call(ROUTE.format(**line(sensor)) + "/intent", origin=INVENTORY, subject=RECEIVER,
             statuses=(400,), body=malformed)
    call(ROUTE.format(**line(sensor)) + "/intent", origin=INVENTORY, subject=RECEIVER,
         statuses=(413,), body={**first_prepare, "pieces": "1" * 2048})
    receipt(REOPEN, 404, owner_error=NOT_FOUND)
    receipt(ALLOCATION, 404, owner_error=NOT_FOUND)

    prepared = receipt(PREPARE, 201, payload=first_prepare)
    first_id = prepared["receipt_id"]
    assert prepared == {"state": "prepared", "receipt_id": first_id, "pieces": "4", "destination": bin_a}
    assert receipt(REOPEN) == prepared
    receipt(REOPEN, 403, actor=READER)
    assert receipt(PREPARE, payload=first_prepare) == prepared
    receipt(PREPARE, 409, payload=dict(first_prepare, destination=bin_b),
            owner_error="PurchaseReceiptConflict(ReceiptIntentChanged)")
    assert stock(sensor, bin_a)["total"] is None
    receipt(ALLOCATION, 404, owner_error=NOT_FOUND)

    first = {"receipt_id": first_id, "pieces": "4", "destination": bin_a,
             "effective_accepted_at": "2026-03-20T16:00:00.123+01:00"}
    receipt(CONFIRM, 403, actor=READER, payload=first)
    without_bin = {key: value for key, value in first.items() if key != "destination"}
    receipt(CONFIRM, 409, payload=without_bin,
            owner_error="PurchaseReceiptConflict(ReceiptIntentChanged)")
    saved_first = receipt(CONFIRM, 201, payload=first, drop_commit=True)
    # The SDK did not see the acknowledgement. Reopen after restarting the
    # owner, then deliberately replay the exact command to get its saved result.
    command("docker", "compose", "restart", "inventory")
    wait_until_ready(INVENTORY)
    assert receipt(REOPEN) == {"state": "confirmed", "receipt": saved_first}
    assert receipt(CONFIRM, payload=first) == saved_first
    assert receipt(PREPARE, payload=first_prepare) == {"state": "confirmed", "receipt": saved_first}
    receipt(CONFIRM, 409, payload=dict(first, effective_accepted_at="2026-03-20T15:00:00.124Z"),
            owner_error="PurchaseReceiptConflict(ReceiptIntentChanged)")
    assert receipt(ALLOCATION, actor=READER) == saved_first["allocation_after"]

    second = receipt(PREPARE, 201, payload={"pieces": "6", "acknowledged_receipt_id": first_id,
                                          "destination": bin_b})
    last = {"receipt_id": second["receipt_id"], "pieces": "6", "destination": bin_b}
    saved_last = receipt(CONFIRM, 201, payload=last)
    assert receipt(REOPEN) == {"state": "confirmed", "receipt": saved_last}
    assert receipt(CONFIRM, payload=last) == saved_last
    receipt(CONFIRM, 409, payload=dict(last, destination=bin_a),
            owner_error="PurchaseReceiptConflict(ReceiptIntentChanged)")
    receipt(CONFIRM, 409, payload=first, owner_error="PurchaseReceiptConflict(ReceiptIntentNotCurrent)")
    receipt(PREPARE, 409, payload={"pieces": "1", "acknowledged_receipt_id": last["receipt_id"]},
            owner_error="PurchaseReceiptConflict(OverReceipt)")

    originally_held = next(int(row["reserved"]) for row in shortages["shortages"] if row["sku"] == sensor["sku"])
    for sequence, (posted, destination, amount, cumulative) in enumerate((
        (saved_first, bin_a, "4", 4), (saved_last, bin_b, "6", 10),
    ), 1):
        balance = {"physical": amount, "reserved": amount, "available": "0"}
        assert posted["destination"] == destination
        assert posted["bin_stock"] == {"before": None, "after": {**balance, "stock_revision": 1}}
        current = stock(sensor, destination)
        assert current["total"] == balance
        assert current["count_snapshot"]["stock_revision"] == 1
        assert posted["allocation_after"] == {
            "plan_id": plan["id"], "purchase_order_id": purchase["purchase_order_id"],
            "purchase_line_id": sensor["purchase_line_id"], "sku": sensor["sku"],
            "revision": sensor["revision"], "unit": "EA", "through_receipt_sequence": sequence,
            "receipt_allocated_pieces": str(cumulative), "line_open_pieces": str(10 - cumulative),
            "plan_held_pieces": str(originally_held + cumulative),
            "plan_remaining_shortage_pieces": str(10 - cumulative),
        }
    assert receipt(ALLOCATION) == saved_last["allocation_after"]
    assert [bucket for bucket in stock(sensor)["buckets"] if bucket["location_id"] is None] == pool_before

    legacy = receipt(PREPARE, 201, item=spindle, payload={"pieces": "1", "acknowledged_receipt_id": None})
    assert "destination" not in legacy
    legacy_confirm = {"receipt_id": legacy["receipt_id"], "pieces": "1"}
    saved_legacy = receipt(CONFIRM, 201, item=spindle, payload=legacy_confirm)
    assert {"destination", "bin_stock"}.isdisjoint(saved_legacy)
    assert receipt(CONFIRM, item=spindle, payload=legacy_confirm) == saved_legacy
    assert receipt(ALLOCATION, item=spindle) == saved_legacy["allocation_after"]

    # Mix legacy and located lots on one purchase line, then receive again in
    # the same exact bin to verify a recorded (non-null) before state.
    prior = legacy["receipt_id"]
    for pieces, physical, revision in (("2", "2", 1), ("3", "5", 2)):
        prepared = receipt(PREPARE, 201, item=spindle, payload={
            "pieces": pieces, "acknowledged_receipt_id": prior, "destination": bin_a,
        })
        prior = prepared["receipt_id"]
        posted = receipt(CONFIRM, 201, item=spindle,
                         payload={"receipt_id": prior, "pieces": pieces, "destination": bin_a})
        bin_stock = posted["bin_stock"]
        previous = None if revision == 1 else {
            "physical": "2", "reserved": "2", "available": "0", "stock_revision": 1,
        }
        assert bin_stock == {"before": previous, "after": {
            "physical": physical, "reserved": physical, "available": "0", "stock_revision": revision,
        }}
    assert receipt(ALLOCATION, item=spindle)["receipt_allocated_pieces"] == "6"
    receipt(PREPARE, 409, item=spindle, payload={"pieces": "5", "acknowledged_receipt_id": prior},
            owner_error="PurchaseReceiptConflict(OverReceipt)")

    journal = sdk("journal", warehouse_id=warehouse, limit=50)
    movements = [row for row in journal if row["kind"] == "purchase-receipt"]
    assert len(movements) == 5
    for posted in (saved_first, saved_last, saved_legacy):
        row, = (row for row in movements if row["references"]["receipt_id"] == posted["receipt_id"])
        assert row["references"]["plan_id"] == plan["id"]
        assert row["warehouse_delta"] == posted["pieces"] and row["source"] is None
        assert row["destination"] == {"location_id": posted.get("destination", {}).get("location_id")}
        assert row["item"] == {key: posted["allocation_after"][key] for key in ("sku", "revision")}

    # Same locked image and persisted evidence, with the route mount turned
    # off. Its 404 must not be interpreted as proof that no lot was posted.
    command("docker", "compose", "up", "--no-build", "--no-deps", "-d", "inventory",
            SDK_TEST_RECEIVING_ENABLED="0")
    wait_until_ready(INVENTORY)
    receipt(REOPEN, 404, owner_error=NOT_FOUND, allow_unmarked_404=True)
    receipt(ALLOCATION, 404, owner_error=NOT_FOUND, allow_unmarked_404=True)
    assert stock(sensor, bin_b)["total"]["physical"] == "6"
    print("Verified SDK receiving, 4+6 EA, mixed legacy lots, exact bin evidence and replay")


def run(backend, example):
    if not __debug__ or os.getenv("COMPOSE_PROJECT_NAME") in (None, "", "erp4us", "erp4us-preview"):
        raise SystemExit("Set COMPOSE_PROJECT_NAME to your assigned disposable project")
    if not example.is_file():
        raise SystemExit("Build the locked warehouse_workflow example first")
    contract = OwnerContract(backend, revision=OWNER, digest=OPENAPI_SHA256)
    lock = verified_blobs(backend, OWNER, {"Cargo.lock": LOCK_SHA256})["Cargo.lock"]
    with TemporaryDirectory(prefix="sdk-verified-receipts-") as directory:
        scratch = Path(directory)
        owner = archive_owner(backend, OWNER, scratch)
        sys.path.insert(0, str(owner / "tests" / "integration"))
        with receiving_stack(owner, scratch / "sdk-compose.yaml") as command:
            exercise(example, contract, command)
        assert (owner / "Cargo.lock").read_bytes() == lock


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("backend", type=Path, help=f"Local Backend Git repo with {OWNER}")
    parser.add_argument("--example", type=Path, required=True)
    args = parser.parse_args()
    run(args.backend.resolve(), args.example.resolve())
