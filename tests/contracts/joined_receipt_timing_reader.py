"""Verify unmodified HTTP bodies from both owners against their pinned schemas."""

from datetime import datetime
import json
import subprocess
from uuid import UUID

from jsonschema import Draft202012Validator, FormatChecker
from referencing import Registry
from referencing.jsonschema import DRAFT202012
import yaml

from delivery_reliability_client import OPENAPI as V21_OPENAPI, ROUTE
from inventory_receipt_timing import OPENAPI as INVENTORY, OPENAPI_SHA256, RECEIPTS
from pinned_owner import verified_blobs

OWNER = "6b364046920b13f52d7942573598829b6bd9b4dc"
V21_OWNER = "7c48232ff91c481938a4bb060e7405a3a1769ad5"
V1 = "contracts/openapi/procurement-v1.yaml"
V2 = "contracts/openapi/procurement-v2.yaml"
JOINED = ROUTE + "/receipt-timing"
TIMING = RECEIPTS + "/timing"
BASE = "https://example.invalid/"
API = {
    V1: V21_OPENAPI["procurement-v1.yaml"],
    V2: "d5185458378c87fb8657c8c9e4704f7cc8076eb5e42a6aba4590e06d5362dacf",
    INVENTORY: OPENAPI_SHA256,
}
FRIDAY = "2026-03-20T15:00:00Z"
MONDAY = "2026-03-23T09:00:00Z"
TENANT = "ddcae139-c1e8-47d2-8b48-349cb6f30ce5"
ORGANIZATION = "3e793fb5-75a7-45f6-8f66-45a58fcec674"
CASES = (
    ("v21_before", ROUTE, 200),
    ("writer", JOINED, 200), ("writer_inventory", TIMING, 403),
    ("no_source", JOINED, 200), ("no_source_inventory", TIMING, 403),
    ("no_purchase_read", JOINED, 403), ("cutoff", JOINED, 400), ("wrong_line", JOINED, 404),
    ("wrong_org", JOINED, 403), ("wrong_org_inventory", TIMING, 403),
    ("wrong_tenant", JOINED, 403), ("wrong_tenant_inventory", TIMING, 403),
    ("empty", JOINED, 200), ("empty_inventory", TIMING, 200),
    ("prepared", JOINED, 200), ("prepared_inventory", TIMING, 200),
    ("posted", JOINED, 200), ("posted_inventory", TIMING, 200),
    ("v21_after", ROUTE, 200),
    ("legacy", JOINED, 200), ("legacy_inventory", TIMING, 200),
    ("posted_again", JOINED, 200), ("posted_again_inventory", TIMING, 200),
    ("wrong_plan", JOINED, 404), ("wrong_order", JOINED, 404),
    ("invalid_inventory", TIMING, 503), ("invalid", JOINED, 200),
    ("restored", JOINED, 200),
    ("at_limit", JOINED, 200), ("at_limit_inventory", TIMING, 200),
    ("over_limit_inventory", TIMING, 200), ("over_limit", JOINED, 200),
)


def contracts(backend):
    specs = {path: yaml.safe_load(blob) for path, blob in verified_blobs(backend, OWNER, API).items()}
    old_v2 = yaml.safe_load(verified_blobs(backend, V21_OWNER,
                            {V2: V21_OPENAPI["procurement-v2.yaml"]})[V2])
    assert specs[V2]["info"]["version"] == "2.2.0"
    assert old_v2["info"]["version"] == "2.1.0"
    assert specs[V2]["paths"][ROUTE] == old_v2["paths"][ROUTE]
    for name in ("PurchaseLineDeliveryReliability", "RecordedSupplierCommitment", "RequestedDelivery"):
        assert specs[V2]["components"]["schemas"][name] == old_v2["components"]["schemas"][name]
    assert specs[V2]["paths"][JOINED]["get"]["operationId"] == (
        "getPurchaseLineDeliveryReliabilityReceiptTimingV2")
    registry = Registry().with_resources(
        (BASE + path, DRAFT202012.create_resource(spec)) for path, spec in specs.items()
    )
    return specs, registry


def read_responses(backend, capture, codec):
    specs, registry = contracts(backend)
    exchanges = json.loads((capture / "exchanges.json").read_bytes())
    values = {}
    for index, (exchange, (name, route, status)) in enumerate(zip(exchanges, CASES, strict=True)):
        # Parse fixture IDs independently of the payload and compare against the
        # operation being exercised, including negative requests.
        parts = exchange["path"].split("?", 1)[0].split("/")
        ids = {}
        for expected, sent in zip(route.split("/"), parts, strict=True):
            if expected.startswith("{"):
                assert str(UUID(sent)) == sent, name
                ids[expected[1:-1]] = sent
            else:
                assert sent == expected, name
        api = INVENTORY if route == TIMING else V2
        assert str(status) in specs[api]["paths"][route]["get"]["responses"], name
        raw = (capture / f"{index}.body").read_bytes()
        assert exchange["status"] == status, name
        if status != 200:
            assert raw == b"", name
            continue
        assert (exchange["cache_control"], exchange["content_type"]) == ("no-store", "application/json"), name
        pointer = route.replace("/", "~1")
        validator = Draft202012Validator(
            {"$ref": f"{BASE}{api}#/paths/{pointer}/get/responses/200/content/application~1json/schema"},
            registry=registry, format_checker=FormatChecker(),
        )
        body = json.loads(raw)
        validator.validate(body)
        mode = {ROUTE: [], JOINED: ["joined"], TIMING: ["inventory"]}[route]
        decoded = subprocess.check_output([codec, *mode], input=raw, timeout=5)
        assert json.loads(decoded) == body, name
        if route != TIMING:
            commitment = body["commitment_evidence"] if route == JOINED else body
            assert commitment["plan_id"] == ids["plan_id"], name
            line = commitment["line"]
            for key in ("purchase_order_id", "purchase_line_id"):
                assert line[key] == ids[key], name
        else:
            checkpoint = body["checkpoint"]
            assert all(checkpoint[key] == value for key, value in ids.items()), name
            assert (checkpoint["tenant_id"], checkpoint["organization_id"]) == (TENANT, ORGANIZATION), name
        values[name] = body
    return values


def check_evidence(values):
    v21 = values["v21_before"]
    assert values["v21_after"] == v21
    original, latest = v21["original_confirmation"], v21["latest_confirmation"]
    assert (original["revision"], original["confirmed_delivery_date"]) == (1, FRIDAY[:10])
    assert (latest["revision"], latest["confirmed_delivery_date"]) == (2, MONDAY[:10])
    assert original["command_id"] != latest["command_id"]
    assert (v21["line"]["sku"], v21["line"]["ordered_pieces"]) == ("NM-SENSOR", "10")

    legacy = values["legacy"]["commitment_evidence"]
    assert (legacy["line"]["sku"], legacy["line"]["ordered_pieces"]) == ("NM-SPINDLE", "60")
    assert legacy["original_confirmation"] is legacy["latest_confirmation"] is None
    for commitment in (v21, legacy):
        assert commitment["status"] == "unknown"
        assert commitment["unavailable_sources"] == [
            "accepted_receipt_timeline_at_cutoff", "business_date_cutoff",
        ]
    for name, commitment in (("writer", v21), ("no_source", v21),
                             ("invalid", legacy), ("over_limit", legacy)):
        assert values[name] == {"commitment_evidence": commitment, "receipt_timing": None}, name
    for name, amount, sequence, completeness in (
        ("empty", "0", 0, "no_receipts"), ("prepared", "0", 0, "no_receipts"),
        ("posted", "10", 2, "complete"), ("posted_again", "10", 2, "complete"),
        ("legacy", "1", 1, "incomplete"), ("at_limit", "50", 50, "incomplete"),
    ):
        joined = values[name]
        commitment = joined["commitment_evidence"]
        assert commitment == (legacy if name in {"legacy", "at_limit"} else v21), name
        timing = joined["receipt_timing"]
        owner = values[f"{name}_inventory"]
        checkpoint = timing["checkpoint"]
        # The two observations need not have identical wall-clock timestamps.
        assert timing == {**owner, "checkpoint": {**owner["checkpoint"],
                          "observed_at": checkpoint["observed_at"]}}, name
        keys = ("purchase_order_id", "purchase_line_id", "sku", "revision", "unit")
        assert all(checkpoint[key] == commitment["line"][key] for key in keys), name
        assert checkpoint["plan_id"] == commitment["plan_id"], name
        assert (checkpoint["accepted_pieces"], checkpoint["through_receipt_sequence"]) == (amount, sequence), name
        assert timing["effective_time_completeness"] == completeness, name
        assert len(timing["receipts"]) == sequence, name

    posted = values["posted"]["receipt_timing"]["receipts"]
    assert posted == values["posted_again"]["receipt_timing"]["receipts"]
    assert [(lot["sequence"], lot["pieces"], lot["effective_accepted_at"]) for lot in posted] == [
        (1, "4", MONDAY), (2, "6", FRIDAY),
    ]
    for lot in posted:
        assert lot["effective_time_source"] == "receiver_attested"
        assert datetime.fromisoformat(lot["posted_at"]) > datetime.fromisoformat(MONDAY)
    earlier = values["legacy"]["receipt_timing"]["receipts"]
    assert earlier == values["restored"]["receipt_timing"]["receipts"]
    assert earlier[0]["effective_accepted_at"] is None
    assert earlier[0]["effective_time_source"] == "unknown"
    assert values["restored"]["commitment_evidence"] == legacy
    assert all(lot["effective_accepted_at"] is None and lot["effective_time_source"] == "unknown"
               for lot in values["at_limit"]["receipt_timing"]["receipts"])
    assert values["at_limit"]["receipt_timing"]["receipts"][:1] == earlier
    excess = values["over_limit_inventory"]
    assert (excess["record_completeness"], excess["effective_time_completeness"],
            excess["receipts"]) == ("limit_exceeded", "unavailable", [])
    assert (excess["checkpoint"]["accepted_pieces"], excess["checkpoint"]["through_receipt_sequence"]) == ("51", 51)


def verify(backend, capture):
    output = subprocess.check_output(
        ["cargo", "build", "--locked", "-p", "erp4us-messaging", "--example",
         "delivery_reliability_codec", "--message-format=json"], text=True, timeout=600,
    )
    codec, = [event["executable"] for event in map(json.loads, output.splitlines())
              if event.get("executable") and event["target"]["name"] == "delivery_reliability_codec"]
    check_evidence(read_responses(backend, capture, codec))
    print("Both SDK readers verified the joined and direct HTTP responses; historical assessment remains unknown")
