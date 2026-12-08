"""Test-only hooks installed in the disposable Backend #338 archive."""

import json
import os
from pathlib import Path
import subprocess

from identity_fixture import ORGANIZATION, TENANT
from smoke import mongo_tool

captures = []


def save(path, status, headers, body):
    endpoint = path.split("?", 1)[0]
    if not endpoint.endswith(("/delivery-reliability", "/delivery-reliability/receipt-timing",
                              "/receipts/timing")):
        return
    directory = Path(os.environ["SDK_JOINED_CAPTURE"])
    (directory / f"{len(captures)}.body").write_bytes(body)
    captures.append({
        "path": path, "status": status, "cache_control": headers.get("Cache-Control"),
        "content_type": headers.get_content_type(),
    })
    (directory / "exchanges.json").write_text(json.dumps(captures))


def update(database, collection, selector, change, **options):
    # This is fixture setup/fault injection in the disposable replica set.
    # Owners themselves still use their original scoped service accounts.
    command = mongo_tool(
        ["docker", "compose"], "mongosh", "--quiet", "--norc",
        f"mongodb://mongo:27017/{database}?replicaSet=erp4us&w=majority",
        "--eval", f"""
        const result = db.{collection}.updateOne(
            {json.dumps(selector)}, {json.dumps(change)}, {json.dumps(options)}
        );
        if (result.matchedCount !== 1 || result.modifiedCount !== 1) quit(1);
        """,
    )
    subprocess.run(command, check=True, timeout=30)


def expand_spindle_fixture():
    from novamotion_scenario import LINES

    update("manufacturing", "catalogs",
           {"_id": {"tenant": TENANT, "organization": ORGANIZATION}},
           {"$set": {"catalog.recipes.$[recipe].components.$[component].pieces": 6}},
           arrayFilters=[{"recipe.sku": "NM-1200", "recipe.revision": "A"},
                         {"component.sku": "NM-SPINDLE", "component.pieces": 1}])
    LINES["NM-SPINDLE"]["shortage"] = "60"


def verify_unavailable(reader, line, receipts, plan, order, purchase_line, previous, prepare, confirm):
    from novamotion_scenario import call, fixture_id
    from procurement_handoff import PROCUREMENT
    from sales_inventory import INVENTORY

    path = line + "/delivery-reliability/receipt-timing"
    for foreign in (plan, order):
        call(path.replace(foreign, fixture_id("unknown-" + foreign)),
             origin=PROCUREMENT, subject=reader, statuses=(404,))

    def inventory(*statuses):
        return call(receipts + "/timing", origin=INVENTORY, subject=reader, statuses=statuses)

    def joined():
        return call(path, origin=PROCUREMENT, subject=reader)

    head = {"purchaseKey": {"tenantId": TENANT, "organizationId": ORGANIZATION,
                            "planId": plan, "purchaseOrderId": order,
                            "purchaseLineId": purchase_line}}
    # Simulate an invalid Inventory restore: one accepted piece cannot have
    # two posting sequences. Restore the exact head before further postings.
    sequence = "allocation.sequence"
    update("inventory", "purchase_receipt_lines", {**head, sequence: 1}, {"$inc": {sequence: 1}})
    try:
        inventory(503)
        assert joined()["receipt_timing"] is None
    finally:
        update("inventory", "purchase_receipt_lines", {**head, sequence: 2}, {"$inc": {sequence: -1}})
    assert joined()["receipt_timing"]["checkpoint"]["through_receipt_sequence"] == 1

    for sequence in range(2, 52):
        previous = prepare(receipts, "1", previous)
        confirm(receipts, {"receipt_id": previous, "pieces": "1"})
        if sequence == 50:
            assert len(joined()["receipt_timing"]["receipts"]) == 50
            assert len(inventory(200)["receipts"]) == 50
    assert inventory(200)["record_completeness"] == "limit_exceeded"
    assert joined()["receipt_timing"] is None
