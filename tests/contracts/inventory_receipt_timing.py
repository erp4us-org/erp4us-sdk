"""Check actual Inventory response bytes against pinned OpenAPI and timing semantics."""

import argparse
from datetime import datetime
import json
from pathlib import Path
import subprocess
from uuid import UUID

from jsonschema import Draft202012Validator, FormatChecker
from referencing import Registry
from referencing.jsonschema import DRAFT202012
import yaml

from pinned_owner import verified_blobs

OWNER_REVISION = "54223a353b719fd0934a66a3c5c0572265c4d7b4"
OPENAPI = "contracts/openapi/inventory-v1.yaml"
OPENAPI_SHA256 = "22b661e0656aab19ed058b78e6861bf9cbcda5f75f0d0e94793fdfb282c3c863"
RECEIPTS = ("/v1/inventory/reservations/{order_id}/{line_id}/material-plan"
            "/purchase-orders/{purchase_order_id}/lines/{purchase_line_id}/receipts")
FRIDAY = "2026-11-27T15:00:00Z"
MONDAY = "2026-11-30T09:00:00Z"


def verify(backend, capture):
    blob = verified_blobs(backend, OWNER_REVISION, {OPENAPI: OPENAPI_SHA256})[OPENAPI]
    spec = yaml.safe_load(blob)
    endpoint = spec["paths"][RECEIPTS + "/timing"]
    assert set(endpoint) == {"parameters", "get"}
    timing = endpoint["get"]
    assert timing["operationId"] == "getPreviewPurchaseReceiptTiming"
    assert set(timing["responses"]) == {"200", "400", "401", "403", "404", "503"}
    uri = "https://example.invalid/" + OPENAPI
    registry = Registry().with_resource(uri, DRAFT202012.create_resource(spec))

    def validator(path, method, status):
        response = spec["paths"][path][method]["responses"][str(status)]
        pointer = path.replace("/", "~1")
        reference = response.get("$ref", f"#/paths/{pointer}/{method}/responses/{status}")
        return Draft202012Validator(
            {"$ref": f"{uri}{reference}/content/application~1json/schema"},
            registry=registry, format_checker=FormatChecker(),
        )

    def load(name, status, schema=None):
        assert (capture / f"{name}.status").read_text() == str(status), name
        raw = (capture / f"{name}.body").read_bytes()
        if schema is None:
            assert raw == b"", name
            return None
        data = json.loads(raw)
        schema.validate(data)
        return data

    timing_body = validator(RECEIPTS + "/timing", "get", 200)

    def snapshot(name, accepted, sequence, effective, expected):
        value = load(name, 200, timing_body)
        head = value["checkpoint"]
        keys = ("tenant_id", "organization_id", "order_id", "line_id", "plan_id",
                "purchase_order_id", "purchase_line_id")
        assert tuple(UUID(head[key]).int for key in keys) == (1, 2, 4, 5, 6, 9, 10), name
        assert (head["sku"], head["revision"], head["unit"]) == ("NM-ENDPLATE", None, "EA"), name
        assert (head["accepted_pieces"], head["through_receipt_sequence"]) == (str(accepted), sequence), name
        assert head["completeness"] == "complete", name
        assert value["record_completeness"] == ("limit_exceeded" if sequence > 50 else "complete"), name
        assert value["effective_time_completeness"] == effective, name
        receipts = value["receipts"]
        assert [(lot["pieces"], lot["effective_accepted_at"]) for lot in receipts] == expected, name
        assert len({lot["receipt_id"] for lot in receipts}) == len(receipts), name
        for index, lot in enumerate(receipts, 1):
            posted = datetime.fromisoformat(lot["posted_at"])
            assert lot["sequence"] == index and posted <= datetime.fromisoformat(head["observed_at"]), name
            instant = lot["effective_accepted_at"]
            if instant is None:
                assert lot["effective_time_source"] == "unknown", name
            else:
                assert lot["effective_time_source"] == "receiver_attested", name
                assert datetime.fromisoformat(instant) < posted, name
        return receipts

    snapshot("empty", 0, 0, "no_receipts", [])
    snapshot("uncommitted", 0, 0, "no_receipts", [])
    friday, = snapshot("friday", 6, 1, "complete", [("6", FRIDAY)])
    first, monday = snapshot("friday_monday", 10, 2, "complete", [("6", FRIDAY), ("4", MONDAY)])
    assert first == friday
    legacy, = snapshot("legacy", 8, 1, "incomplete", [("8", None)])
    before, omitted = snapshot("omitted", 12, 2, "incomplete", [("8", None), ("4", None)])
    assert before == legacy
    snapshot("at_limit", 50, 50, "incomplete", [("1", None)] * 50)
    snapshot("over_limit", 51, 51, "unavailable", [])

    original = load("original", 200, validator(RECEIPTS + "/intent", "get", 200))
    for name, status, lot in (("normalized_retry", 200, friday), ("monday_post", 201, monday),
                              ("omitted_post", 201, omitted)):
        posted = load(name, status, validator(RECEIPTS, "post", status))
        assert all(posted[key] == lot[key] for key in ("receipt_id", "pieces", "posted_at")), name
        if name == "normalized_retry":
            assert posted == original["receipt"]

    for name, status in (("wrong_tenant", 403), ("wrong_organization", 403), ("wrong_line", 404),
                         ("cutoff", 400), ("incomplete_restore", 503)):
        load(name, status)
    subprocess.run(
        ["cargo", "run", "--locked", "-p", "erp4us-messaging", "--example",
         "inventory_receipt_timing", "--", capture],
        check=True, timeout=600,
    )
    print("Python and Rust verified the pinned Inventory receipt timing HTTP captures")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("backend", type=Path)
    parser.add_argument("capture", type=Path)
    args = parser.parse_args()
    verify(args.backend, args.capture)
