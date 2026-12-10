"""Offline compatibility probe for Backend #428's isolated receipt observation."""

import argparse
from copy import deepcopy
from fractions import Fraction
import json
from pathlib import Path

from jsonschema import Draft202012Validator, FormatChecker
from referencing import Registry, Resource

from article_reader import HEADER_FIELDS, RejectedMessage, read_envelope
from pinned_owner import verified_blobs

REVISION = "cb37bca6e496dcd85f43e0b4ed5db6528a5f8cb5"
INVENTORY = "contracts/proposals/inventory-exact-planned-draft-v2.json"
PROCUREMENT = "contracts/proposals/procurement-exact-planned-draft-v3.json"
EXAMPLES = "contracts/proposals/examples/exact-planned-purchasing.json"
LEGACY_SCHEMA = "contracts/schemas/nats-inventory-purchase-receipt-posted-v1.json"
LEGACY_EXAMPLE = "contracts/examples/nats/inventory-purchase-receipt-posted-v1.json"
SHARED_SCHEMAS = (
    "contracts/schemas/nats-envelope-v1.json",
    "contracts/schemas/business-values-v1.json",
)
OWNER_BLOBS = {
    INVENTORY: "bab14144365b05c5bab79f309a384cc3865a9e9d2f7db33ea5e77995de26ea6e",
    PROCUREMENT: "1ec6c36c7db7e2086c89e353d07cc358afc285419d69eee11e879480601189bc",
    EXAMPLES: "53055ccee86e00f0442fb4947e9108b6e99322b37bddcd763023b6c09791d087",
    LEGACY_SCHEMA: "73472a48503f25099a2121997578628458522ee7086d025196bc1ff9619e91c9",
    LEGACY_EXAMPLE: "77d7f61186dfb1009b026c89b0d3870216d361291e81e88cd938fbd0a01b2e3c",
    "contracts/schemas/nats-inventory-material-plan-netted-v1.json":
        "a9014d9aca1a7d02101ab6807be97bf6d2d8c7d203307dd5481ffaf8bfd03557",
    SHARED_SCHEMAS[0]: "ec56ac2f3e14bb92d4e36d38f46c8afd8ac7c43942a8bdda38c817634d25eeb3",
    SHARED_SCHEMAS[1]: "5024748f217f4572fa5620242bf264a3803895d46bc60a095b8ca49c6757b095",
}
ROUTE = ("business", "inventory", "event", "purchase-receipt", "posted")
TENANT = "00000000-0000-0000-0000-000000000101"
ORGANIZATION = "00000000-0000-0000-0000-000000000102"
OTHER_ID = "00000000-0000-0000-0000-000000000103"
ORDER = "00000000-0000-0000-0000-000000000104"
LINE_FIELDS = {
    "demandId": "demand_id",
    "allocationId": "allocation_id",
    "sku": "sku",
    "revision": "revision",
}


def schema_registry(blobs):
    root = Path(__file__).resolve().parents[2]
    registry = Registry()
    for path, raw in blobs.items():
        if path in (EXAMPLES, LEGACY_EXAMPLE):
            continue
        if path in SHARED_SCHEMAS:
            sdk_bytes = (root / path).read_bytes()
            assert sdk_bytes == raw, f"SDK/Backend #428 schema byte drift: {path}"
            raw = sdk_bytes
        schema = json.loads(raw)
        Draft202012Validator.check_schema(schema)
        registry = registry.with_resource(f"https://fixture.invalid/{path}", Resource.from_contents(schema))
    return registry


def validator(registry, reference):
    return Draft202012Validator(
        {"$ref": f"https://fixture.invalid/{reference}"},
        registry=registry, format_checker=FormatChecker(),
    )


def wire(body):
    headers = {
        "Content-Type": "application/json",
        "Nats-Msg-Id": body["messageId"],
        **{name: body[field] for name, field in HEADER_FIELDS.items() if field in body},
    }
    return body["messageType"], headers, json.dumps(body, separators=(",", ":")).encode("utf-8")


def read(frame, version):
    subject, headers, raw = frame
    return read_envelope(
        subject, list(headers.items()), raw, route=ROUTE,
        protocol_support="1.0.0", schema_support=version,
    )


def expect_wire_rejection(frame, version, outcome):
    try:
        read(frame, version)
    except RejectedMessage as error:
        assert error.outcome == outcome, (error.outcome, outcome)
    else:
        raise AssertionError(f"Expected {outcome} with reader schema {version}")


def matches_binding(event, binding):
    scope, line = binding
    return all(event[key] == value for key, value in scope.items()) and all(
        event["payload"][key] == value for key, value in line.items()
    )


def preserves_replay(original, replay):
    # A relay retry is identical. Explicit broker replay changes only the
    # deduplication header; the technical reader checks that it names the original ID.
    subject, headers, raw = replay
    original_subject, original_headers, original_raw = original
    return (
        (subject, raw) == (original_subject, original_raw)
        and {**headers, "Nats-Msg-Id": original_headers["Nats-Msg-Id"]} == original_headers
    )


def check_quantity(decoded, line, lot, expected):
    # The lot and conversion are verbatim owner fixtures. Evaluate only this
    # posted stock fact, without simulating accumulation or observation state.
    quantity = decoded["payload"]["acceptedStock"]
    purchase, conversion = lot["accepted_purchase"], line["conversion"]
    assert (purchase["unit"], quantity["unit"], quantity["value"]) == expected
    assert purchase["unit"] == conversion["from"]["unit"]
    assert quantity["unit"] == conversion["to"]["unit"] == line["ordered_stock"]["unit"]
    ratio = Fraction(conversion["to"]["value"]) / Fraction(conversion["from"]["value"])
    assert Fraction(quantity["value"]) == Fraction(purchase["value"]) * ratio


def check_binding(event, exact, binding):
    assert matches_binding(read(wire(event), "2.0.0"), binding)
    wrong_tenant = {
        **event, "tenantId": OTHER_ID,
        "messageType": event["messageType"].replace(TENANT, OTHER_ID),
    }
    for name, mismatch in (
        ("tenant", wrong_tenant),
        ("organization", {**event, "organizationId": OTHER_ID}),
        ("order", {**event, "payload": {**event["payload"], "purchaseOrderId": OTHER_ID}}),
        ("issued line", {**event, "payload": {**event["payload"], "purchaseLineId": OTHER_ID}}),
        ("allocation", {**event, "payload": {**event["payload"], "allocationId": OTHER_ID}}),
    ):
        exact.validate(mismatch)
        assert not matches_binding(read(wire(mismatch), "2.0.0"), binding), name
    subject, headers, raw = wire(event)
    expect_wire_rejection(
        (subject, {**headers, "Erp4us-Organization-Id": OTHER_ID}, raw), "2.0.0", "invalidHeader",
    )


def check_replay(event, exact):
    frame = wire(event)
    retry = wire(deepcopy(event))
    assert retry == frame and read(retry, "2.0.0") == event
    subject, headers, raw = frame
    replay = (subject, {**headers, "Nats-Msg-Id": f"replay-10-{event['messageId']}"}, raw)
    assert read(replay, "2.0.0") == event and preserves_replay(frame, replay)
    expect_wire_rejection(
        (subject, {**headers, "Nats-Msg-Id": f"replay-10-{OTHER_ID}"}, raw),
        "2.0.0", "invalidHeader",
    )
    changed = {**event, "payload": {**event["payload"], "receiptSequence": 2}}
    exact.validate(changed)
    changed_replay = (subject, replay[1], wire(changed)[2])
    assert read(changed_replay, "2.0.0") == changed
    assert not preserves_replay(frame, changed_replay)
    rekeyed = {**event, "messageId": OTHER_ID, "correlationId": OTHER_ID}
    exact.validate(rekeyed)
    assert not preserves_replay(frame, wire(rekeyed))


def check_schema_separation(event, exact, legacy, legacy_body):
    assert not exact.is_valid({**event, "causationId": OTHER_ID})
    for invalid in (0, 0.05, "0", "1e-2"):
        malformed = deepcopy(event)
        malformed["payload"]["acceptedStock"]["value"] = invalid
        assert not exact.is_valid(malformed), invalid

    expect_wire_rejection(wire(event), "1.0.0", "unsupportedSchema")
    expect_wire_rejection(wire({**event, "protocolVersion": "1.1.0"}), "2.0.0", "unsupportedProtocol")
    expect_wire_rejection(wire({**event, "schemaVersion": "2.1.0"}), "2.0.0", "unsupportedSchema")
    assert not legacy.is_valid(event)
    # Relabeling the envelope alone does not turn either body into the other.
    v1_subject = event["messageType"].removesuffix(".v2") + ".v1"
    relabeled = {**event, "messageType": v1_subject, "schemaVersion": "1.0.0"}
    legacy.validate({**relabeled, "payload": legacy_body["payload"]})
    assert not legacy.is_valid(relabeled)
    assert not exact.is_valid({**event, "payload": legacy_body["payload"]})


def check(owner_root):
    blobs = verified_blobs(owner_root, REVISION, OWNER_BLOBS)
    registry = schema_registry(blobs)
    legacy_schema = validator(registry, LEGACY_SCHEMA)
    exact = validator(registry, INVENTORY + "#/$defs/receiptPosted")
    legacy = json.loads(blobs[LEGACY_EXAMPLE])
    legacy_body = legacy["envelope"]
    legacy_schema.validate(legacy_body)
    legacy_frame = (legacy["subject"], legacy["headers"], json.dumps(legacy_body).encode("utf-8"))
    assert read(legacy_frame, "1.0.0") == legacy_body
    expect_wire_rejection(legacy_frame, "2.0.0", "unsupportedSchema")
    assert not exact.is_valid(legacy_body)

    examples = json.loads(blobs[EXAMPLES])
    terms = examples["documents"][0]
    validator(registry, PROCUREMENT + "#/$defs/terms").validate(terms)
    lines = {line["sku"]: line for line in terms["lines"]}
    # The proposal contains lot and terms examples, but no complete v2
    # receipt envelope. Supply synthetic wire identities around those exact values.
    for index, (sku, expected) in enumerate((
        ("PACK-LEAF", ("CASE", "EA", "12")),
        ("WEIGHT-LEAF", ("KG", "KG", "0.05")),
    ), start=1):
        line, lot = lines[sku], examples["lots"][sku]
        event_id = f"00000000-0000-0000-0000-{index:012d}"
        scope = {"tenantId": TENANT, "organizationId": ORGANIZATION}
        issued_line = {
            "purchaseLineId": f"00000000-0000-0000-0002-{index:012d}",
            "planId": terms["plan_id"],
            "purchaseOrderId": ORDER,
            **{key: line[field] for key, field in LINE_FIELDS.items()},
        }
        event = {
            **scope,
            "messageType": f"v1.business.{TENANT}.inventory.event.purchase-receipt.posted.v2",
            "messageId": event_id,
            "correlationId": event_id,
            "protocolVersion": "1.0.0",
            "schemaVersion": "2.0.0",
            "serviceVersion": "0.1.0",
            "timestamp": "2026-11-28T09:00:00Z",
            "sourceService": "erp4us.inventory",
            "actor": {"id": "00000000-0000-0000-0000-000000000105", "kind": "user"},
            "payload": {
                **issued_line,
                "receiptId": f"00000000-0000-0000-0001-{index:012d}",
                "acceptedStock": lot["accepted_stock"],
                "receiptSequence": 1,
            },
        }
        exact.validate(event)
        decoded = read(wire(event), "2.0.0")
        assert decoded == event
        assert decoded["messageId"] == decoded["correlationId"] != decoded["payload"]["receiptId"]
        check_quantity(decoded, line, lot, expected)
        check_binding(event, exact, (scope, issued_line))
        check_replay(event, exact)
        check_schema_separation(event, exact, legacy_schema, legacy_body)
        print(f"{sku}: exact v2 envelope, quantity, binding and replay passed")
    print("Pinned legacy v1 remains readable on v1 and separate from exact v2")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--owner-root", type=Path, required=True, help="Local Git repository containing Backend #428")
    check(parser.parse_args().owner_root)
