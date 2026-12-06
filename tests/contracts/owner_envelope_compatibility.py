"""Prepare and check the additive envelope probe in the disposable backend."""

import copy
import json
from pathlib import Path
import sys

from jsonschema import Draft202012Validator, FormatChecker
from referencing import Registry, Resource

from article_reader import HEADER_FIELDS, RejectedMessage, read_envelope

EXAMPLES = Path("contracts/examples/nats")
MATERIAL_PLAN_EXAMPLE = "inventory-material-plan-netted-v1.json"
ROUTES = (
    (
        "sales-order-confirmed-v1.json",
        ("business", "sales", "event", "order", "confirmed"),
        "services/inventory/src/consumer.rs",
        "super::Envelope::<super::ConfirmedOrder>::decode",
    ),
    (
        "inventory-dispatch-stock-posted-v1.json",
        ("business", "inventory", "event", "dispatch", "stock-posted"),
        "services/sales/src/store/dispatch/wire.rs",
        "super::StockPosted::decode",
    ),
    (
        MATERIAL_PLAN_EXAMPLE,
        ("business", "inventory", "event", "material-plan", "netted"),
        "services/procurement/src/material_plan.rs",
        "decode_procurement",
    ),
)


def cases(example):
    baseline = example.get("envelope", example)
    subject = example.get("subject", baseline["messageType"])
    # For envelope-only examples, supply the standard wire headers independently
    # of the Rust decoder. Use the owner headers where the example provides them.
    headers = example.get("headers")
    if headers is None:
        headers = {
            "Content-Type": "application/json",
            "Nats-Msg-Id": baseline["messageId"],
            **{name: baseline[field] for name, field in HEADER_FIELDS.items() if field in baseline},
        }
    for name, additive, versions, outcome in (
        ("original writer", False, {}, "accepted"),
        ("additive writer", True, {}, "accepted"),
        ("unsupported protocol minor", True, {"protocolVersion": "1.1.0"}, "unsupportedProtocol"),
        ("unsupported schema minor", True, {"schemaVersion": "1.1.0"}, "unsupportedSchema"),
    ):
        envelope = copy.deepcopy(baseline)
        envelope.update(versions)
        wire_headers = headers.copy()
        if additive:
            envelope["serviceVersion"] = "0.2.0"
            for header, field in HEADER_FIELDS.items():
                if field in versions or field == "serviceVersion":
                    wire_headers[header] = envelope[field]
        known = envelope.copy()
        if additive:
            envelope["compatibilityProbe"] = {"label": "synthetic optional metadata"}
        yield {
            "name": name, "subject": subject, "headers": wire_headers,
            "body": json.dumps(envelope), "outcome": outcome, "knownEnvelope": known,
        }


def material_plan_validator(workspace):
    schemas = (workspace / "contracts/schemas").resolve()
    owner_schema = schemas / "nats-inventory-material-plan-netted-v1.json"
    registry = Registry()
    for path in (owner_schema, schemas / "nats-envelope-v1.json"):
        schema = json.loads(path.read_text(encoding="utf-8"))
        Draft202012Validator.check_schema(schema)
        registry = registry.with_resource(path.as_uri(), Resource.from_contents(schema))
    return Draft202012Validator(
        {"$ref": owner_schema.as_uri()}, registry=registry, format_checker=FormatChecker(),
    )


def prepare(workspace):
    rust_path = Path(__file__).with_suffix(".rs")
    rust_test = rust_path.read_text(encoding="utf-8")
    for example, route, owner_module, decode in ROUTES:
        original = json.loads((workspace / EXAMPLES / example).read_text(encoding="utf-8"))
        wire_cases = list(cases(original))
        adapter = ""
        if example == MATERIAL_PLAN_EXAMPLE:
            validator = material_plan_validator(workspace)
            for case in wire_cases:
                body = json.loads(case["body"])
                if validator.is_valid(body) != (case["outcome"] == "accepted"):
                    raise AssertionError(f"{example}, {case['name']}: unexpected owner schema result")
            print(f"{example}: pinned Inventory schema passed all {len(wire_cases)} cases", flush=True)
            adapter = rust_path.with_name("procurement_envelope_adapter.rs").read_text(encoding="utf-8")
        for case in wire_cases:
            try:
                decoded = read_envelope(
                    case["subject"], list(case["headers"].items()), case["body"].encode("utf-8"),
                    route=route, protocol_support="1.0.0", schema_support="1.0.0",
                )
            except RejectedMessage as error:
                actual = error.outcome
            else:
                actual = "accepted"
                if decoded != json.loads(case["body"]):
                    raise AssertionError(f"{example}: reader changed the accepted envelope")
            if actual != case["outcome"]:
                raise AssertionError(f"{example}, {case['name']}: got {actual}, expected {case['outcome']}")
        print(f"{example}: Python reader passed all {len(wire_cases)} envelope cases", flush=True)

        # Add a test-only child module to the disposable owner source. Private
        # decoders remain private, and owner payloads are read from the archive.
        module = workspace / owner_module
        fixture = module.with_name("sdk_owner_envelope_cases.json")
        with fixture.open("x", encoding="utf-8") as file:
            json.dump(wire_cases, file)
        with module.with_name("sdk_owner_envelope_compatibility.rs").open("x", encoding="utf-8") as file:
            file.write(f"""{rust_test}
{adapter}
#[test]
fn additive_envelope_and_version_bounds() {{
    check({decode});
}}
""")
        with module.open("a", encoding="utf-8") as file:
            file.write(
                '\n#[cfg(test)]\n#[path = "sdk_owner_envelope_compatibility.rs"]\n'
                "mod sdk_owner_envelope_compatibility;\n"
            )


if __name__ == "__main__":
    prepare(Path(sys.argv[1]))
