"""Verify pinned owner captures against OpenAPI and test independent readers."""

import argparse
from copy import deepcopy
from datetime import datetime, timedelta
import json
from pathlib import Path
import re
import subprocess
from uuid import UUID

from jsonschema import Draft202012Validator, FormatChecker
from referencing import Registry
from referencing.jsonschema import DRAFT202012
import yaml

from pinned_owner import verified_blobs

SPECS = {
    "contracts/openapi/inventory-v1.yaml":
        "159e294705631a0733c9bd5e1d460cc3f6d5fc8d3e500c6d8eb4a6ade01b89ab",
    "contracts/openapi/procurement-v1.yaml":
        "ca4bf511ec23d1d4f282a848a44b34bfde8740ecab6b758aaf6c73f5d47abbe5",
}
CHECKPOINT = "getPreviewPurchaseReceiptCheckpoint"
LIFECYCLE = "getPreviewPurchaseLineLifecycle"
LINE = ("tenant_id", "organization_id", "order_id", "line_id", "plan_id",
        "purchase_order_id", "purchase_line_id", "sku", "revision", "unit")
IMMUTABLE = (*LINE, "batch_id", "issued_at", "ordered_pieces")


def owner_validators(backend, revision):
    validators = {}
    for path, blob in verified_blobs(backend, revision, SPECS).items():
        spec = yaml.safe_load(blob)
        uri = "https://example.invalid/" + path
        registry = Registry().with_resource(uri, DRAFT202012.create_resource(spec))
        for endpoint, methods in spec["paths"].items():
            get = methods.get("get", {})
            operation = get.get("operationId")
            if operation in (CHECKPOINT, LIFECYCLE):
                assert set(methods) == {"parameters", "get"}
                assert {"401", "403", "404", "503"} <= set(get["responses"])
                pointer = endpoint.replace("/", "~1")
                validators[operation] = Draft202012Validator(
                    {"$ref": f"{uri}#/paths/{pointer}/get/responses/200"
                     "/content/application~1json/schema"},
                    registry=registry, format_checker=FormatChecker(),
                )
    return validators


def read(case):
    """Return displayable evidence only; a complete snapshot has no current balance."""
    expected = case["expected_issuance"]
    issuance = case["issuance"]
    if (not UUID(case["inventory_actor"]).int
            or case["inventory_actor"] != case["procurement_actor"]
            or issuance is None
            or any(issuance[key] != expected[key] for key in IMMUTABLE)
            or issuance["lifecycle_status"] != "unavailable"
            or issuance["balance_status"] != "unavailable"
            or issuance["outstanding_pieces"] is not None):
        return None

    receipt = case["checkpoint"]
    accepted = None
    if receipt is not None:
        if any(receipt[key] != issuance[key] for key in LINE):
            return None
        quantity, sequence = receipt["accepted_pieces"], receipt["through_receipt_sequence"]
        if receipt["completeness"] == "complete" and sequence >= case["minimum_sequence"]:
            if (not 0 <= sequence <= 1_000_000
                    or not re.fullmatch(r"0|[1-9][0-9]{0,5}|1000000", quantity)
                    or (sequence == 0) != (quantity == "0")
                    or int(quantity) > int(issuance["ordered_pieces"])):
                return None
            accepted = quantity

    synthetic = issuance.get("lifecycle_attestation")
    if synthetic is not None:
        if (synthetic["state"] not in ("closed", "cancelled")
                or synthetic["source"] != "synthetic_procurement_fixture"
                or synthetic["revision"] != 1
                or not UUID(synthetic["source_id"]).int):
            return None
        recorded, observed, expires = map(datetime.fromisoformat, (
            synthetic["recorded_at"], issuance["issuance_observed_at"], synthetic["valid_until"],
        ))
        if recorded < datetime.fromisoformat(issuance["issued_at"]) or expires <= recorded:
            return None
        if not recorded <= observed < expires:
            synthetic = None
    return {"accepted_pieces": accepted, "synthetic_attestation": synthetic,
            "outstanding_pieces": None}


def verify(backend, revision, capture):
    def load(name):
        return json.loads((capture / f"{name}.json").read_bytes())

    validators = owner_validators(backend, revision)
    issued = load("issued")
    issuance, closed, expired = issued["body"], load("closed"), load("expired")
    for body in (issuance, closed, expired):
        validators[LIFECYCLE].validate(body)
    assert all(issuance[key] == value for key, value in issued["source"].items())
    assert issuance["ordered_pieces"] == "12"
    assert "lifecycle_attestation" not in issuance and "lifecycle_attestation" not in expired
    assert expired["purchase_line_id"] != issuance["purchase_line_id"]
    fact = closed["lifecycle_attestation"]
    assert fact["state"] == "closed"
    empty, staged, committed = map(load, ("empty", "uncommitted", "committed"))
    for body in (empty, staged, committed):
        validators[CHECKPOINT].validate(body)
    assert [body["through_receipt_sequence"] for body in (empty, staged, committed)] == [0, 0, 1]

    baseline = {
        "inventory_actor": issued["actor"], "procurement_actor": issued["actor"],
        "expected_issuance": {key: issuance[key] for key in IMMUTABLE},
        "issuance": issuance, "checkpoint": committed, "minimum_sequence": 0,
    }
    cases = []

    def check(name, *, accepted=None, synthetic=None, rejected=False, **changes):
        expected = None if rejected else {
            "accepted_pieces": accepted, "synthetic_attestation": synthetic,
            "outstanding_pieces": None,
        }
        case = {**baseline, **changes}
        assert read(case) == expected, name
        cases.append({"name": name, "input": case, "expected": expected})

    check("committed 12 issued / 8 accepted", accepted="8")
    check("empty snapshot", checkpoint=empty, accepted="0")
    check("uncommitted lot invisible", checkpoint=staged, accepted="0")
    check("missing checkpoint", checkpoint=None)
    check("stale snapshot after sequence 1", checkpoint=empty, minimum_sequence=1)
    check("unknown completeness", checkpoint={**committed, "completeness": "unknown"})
    check("zero sequence with accepted stock",
          checkpoint={**committed, "through_receipt_sequence": 0}, rejected=True)
    check("accepted exceeds issuance", checkpoint={**committed, "accepted_pieces": "13"},
          rejected=True)
    check("missing issuance", issuance=None, rejected=True)
    check("foreign actor", inventory_actor=str(UUID(int=999)), rejected=True)
    for key in LINE[:7]:
        check(f"foreign {key}", checkpoint={**committed, key: str(UUID(int=999))}, rejected=True)
    check("foreign batch", issuance={**issuance, "batch_id": str(UUID(int=999))}, rejected=True)
    check("changed issued quantity", issuance={**issuance, "ordered_pieces": "11"}, rejected=True)
    check("changed material revision", checkpoint={**committed, "revision": "B"}, rejected=True)
    check("guessed balance", issuance={**issuance, "outstanding_pieces": "4"}, rejected=True)
    check("owner omitted expired sibling attestation", issuance=expired, checkpoint=None,
          expected_issuance={key: expired[key] for key in IMMUTABLE})
    check("current synthetic closure", issuance=closed, accepted="8", synthetic=fact)
    cancelled = {**fact, "state": "cancelled"}
    cancelled_body = {**closed, "lifecycle_attestation": cancelled}
    validators[LIFECYCLE].validate(cancelled_body)
    check("synthetic cancellation shape", issuance=cancelled_body, accepted="8", synthetic=cancelled)
    check("expired at exclusive end", accepted="8",
          issuance={**closed, "issuance_observed_at": fact["valid_until"]})
    future = datetime.fromisoformat(closed["issuance_observed_at"]) + timedelta(seconds=1)
    check("future fixture", accepted="8", issuance={
        **closed, "lifecycle_attestation": {**fact, "recorded_at": future.isoformat()},
    })
    check("invalid fixture window", rejected=True, issuance={
        **closed, "lifecycle_attestation": {**fact, "valid_until": fact["recorded_at"]},
    })
    for key, value in (("revision", 2), ("source", "operational"), ("source_id", str(UUID(int=0)))):
        invalid = deepcopy(closed)
        invalid["lifecycle_attestation"][key] = value
        assert not validators[LIFECYCLE].is_valid(invalid)
        check(f"invalid attestation {key}", issuance=invalid, rejected=True)
    subprocess.run(
        ["cargo", "run", "--locked", "-p", "erp4us-messaging", "--example", "purchase_line_evidence"],
        input=json.dumps(cases), text=True, check=True, timeout=600,
    )
    print(f"Python and Rust agreed on {len(cases)} scoped purchase-line evidence cases")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("backend", type=Path)
    parser.add_argument("revision")
    parser.add_argument("capture", type=Path)
    args = parser.parse_args()
    verify(args.backend, args.revision, args.capture)
