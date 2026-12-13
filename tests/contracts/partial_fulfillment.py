"""Verify the synthetic SDK examples against the pinned Sales and Inventory OpenAPI."""

import argparse
from copy import deepcopy
from hashlib import sha256
import json
from pathlib import Path
import subprocess

from jsonschema import Draft202012Validator
from referencing import Registry, Resource
from referencing.jsonschema import DRAFT202012
import yaml

OWNER = "00cc878317a2c984f1fedaaff316ad1686b99f8f"
SDK = Path(__file__).resolve().parents[2]
FIXTURE = SDK / "contracts/examples/partial-fulfillment-v1.json"
SALES = "contracts/openapi/sales-v1.yaml"
INVENTORY = "contracts/openapi/inventory-v1.yaml"
BLOBS = {
    SALES: "244ab786df1580ca976a80c288eb2aa7a8dd2cd538f54a060d3a6472054d17a6",
    INVENTORY: "77c6e166c52623da7710abbcc6d0f46feba36dc5b65d227f489dddffb37f5968",
    "contracts/schemas/partner-profile-v1.json":
        "f66f4183291afc57c2f560e6b0942bb065906e54f6b2ffe9aa9c4e13cb99e6a8",
}


def verify(backend):
    examples = json.loads(FIXTURE.read_bytes())
    docs = {}
    registry = Registry()
    for path, digest in BLOBS.items():
        raw = subprocess.check_output(["git", "-C", backend, "show", f"{OWNER}:{path}"])
        assert sha256(raw).hexdigest() == digest, f"Unexpected owner blob: {path}"
        document = yaml.safe_load(raw)
        uri = (backend / path).as_uri()
        docs[path] = document
        registry = registry.with_resource(uri, Resource.from_contents(document, default_specification=DRAFT202012))

    def operation(doc, method, path, operation_id, direction, status=None):
        op = docs[doc]["paths"][path][method]
        assert op["operationId"] == operation_id
        suffix = "/requestBody" if direction == "request" else f"/responses/{status}"
        node = op["requestBody"] if direction == "request" else op["responses"][status]
        uri = (backend / doc).as_uri()
        if "$ref" in node:
            target = uri + node["$ref"]
        else:
            target = uri + "#/paths/" + path.replace("/", "~1") + f"/{method}" + suffix
        return Draft202012Validator(
            {"$ref": target + "/content/application~1json/schema"},
            registry=registry, format_checker=Draft202012Validator.FORMAT_CHECKER,
        )

    order = "/v1/sales/partial-orders"
    line = "/v1/inventory/order-admissions/{order_id}/{line_id}/fulfillment"
    posting = line + "/{command_id}"
    create = operation(SALES, "post", order, "createPartialSalesOrder", "request")
    confirm = operation(SALES, "post", order + "/{id}/confirmation", "confirmPartialSalesOrder", "request")
    confirmed = operation(SALES, "post", order + "/{id}/confirmation", "confirmPartialSalesOrder", "response", "200")
    create.validate(examples["draft_request"])
    confirm.validate(examples["confirmation_request"])
    confirmed.validate(examples["confirmed_order"])
    draft = {key: value for key, value in examples["confirmed_order"].items()
             if key not in {"order_number", "confirmed_at"}}
    draft.update(status="draft", revision=1)
    for status in ("200", "201"):
        operation(SALES, "post", order, "createPartialSalesOrder", "response", status).validate(draft)
    operation(SALES, "get", order + "/{id}", "getPartialSalesOrder", "response", "200").validate(examples["confirmed_order"])
    operation(SALES, "get", order + "/{id}/lines/{line_id}", "getConfirmedPartialSalesLine", "response", "200").validate(examples["confirmed_line"])
    operation(INVENTORY, "put", line, "admitPartialOrderWarehouse", "request").validate(examples["admission_request"])
    for status in ("200", "201"):
        operation(INVENTORY, "put", line, "admitPartialOrderWarehouse", "response", status).validate(examples["current_status"]["admission"])
    operation(INVENTORY, "get", line, "getPartialOrderWarehouse", "response", "200").validate(examples["current_status"])
    apply = operation(INVENTORY, "put", posting, "applyPartialOrderFulfillment", "request")
    for entry in (examples["allocation_entry"], examples["dispatch_entry"]):
        apply.validate(entry["intent"])
        for status in ("200", "201"):
            operation(INVENTORY, "put", posting, "applyPartialOrderFulfillment", "response", status).validate(entry)
        operation(INVENTORY, "get", posting, "getPartialOrderFulfillmentEntry", "response", "200").validate(entry)

    for invalid_pieces in (None, 6, "6.0", "06", "0", "1001"):
        assert not apply.is_valid(examples["dispatch_entry"]["intent"] | {"pieces": invalid_pieces})
    assert not apply.is_valid(examples["allocation_entry"]["intent"] | {"pieces": None})
    assert not confirmed.is_valid(examples["confirmed_order"] | {"revision": 1})
    assert not confirmed.is_valid(draft | {"order_number": "SO-00000001"})
    fractional = deepcopy(examples["draft_request"])
    fractional["lines"][0]["pieces"] = "0.5"
    assert not create.is_valid(fractional)
    print(f"Partial fulfillment fixtures match the pinned Backend {OWNER} operations.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("backend", type=Path)
    verify(parser.parse_args().backend.resolve())
