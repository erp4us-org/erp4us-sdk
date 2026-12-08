"""Verify exact Procurement v2 responses with OpenAPI and an independent Rust reader."""

from datetime import datetime, timedelta, timezone
import hashlib
from http.client import HTTPConnection
import json
import os
from pathlib import Path
import subprocess
import sys
from uuid import uuid4

from jsonschema import Draft202012Validator, FormatChecker
from referencing import Registry
from referencing.jsonschema import DRAFT202012
import yaml

from supplier_confirmation_client import ROUTE as APPLY_ROUTE, encode


ROUTE = APPLY_ROUTE.replace("/v1/", "/v2/", 1).replace("supplier-confirmation", "delivery-reliability")
OPENAPI = {
    "procurement-v1.yaml": "0776b41db32665921b1212c364081f9f62e39d693426f625440c0757218e1ce5",
    "procurement-v2.yaml": "682f798fb2aba8cf9cb24db05e65bbb422d56d61b754f225e0f58004a897eb67",
}


def owner_schema():
    base = "https://example.invalid/contracts/openapi/"
    specs = {}
    for name, digest in OPENAPI.items():
        raw = (Path("contracts/openapi") / name).read_bytes()
        assert hashlib.sha256(raw).hexdigest() == digest, f"Procurement OpenAPI byte drift: {name}"
        specs[name] = yaml.safe_load(raw)
    registry = Registry().with_resources(
        (base + name, DRAFT202012.create_resource(spec)) for name, spec in specs.items()
    )
    v2 = specs["procurement-v2.yaml"]
    endpoint = v2["paths"][ROUTE]
    operation = endpoint["get"]
    assert v2["info"]["version"] == "2.1.0"
    assert operation["operationId"] == "getPurchaseLineDeliveryReliabilityV2"
    assert set(endpoint) == {"parameters", "get"} and not operation.get("parameters")
    assert set(operation["responses"]) == {"200", "400", "401", "403", "404", "503"}
    pointer = ROUTE.replace("/", "~1")
    return Draft202012Validator(
        {"$ref": f"{base}procurement-v2.yaml#/paths/{pointer}/get/responses/200"
                 "/content/application~1json/schema"},
        registry=registry, format_checker=FormatChecker(),
    )


def exercise(address, seeds):
    sys.path.insert(0, str(Path("tests/integration").resolve()))
    from identity_fixture import EXTERNAL_ORGANIZATION, OTHER_ORGANIZATION, OTHER_TENANT, token

    schema = owner_schema()
    dated, legacy = seeds["dated"], seeds["legacy"]
    local = dated["tenant_id"], dated["organization_id"]
    actors = ("ace8ab00-15d7-435e-8ee2-c136858be102", "a2c4f6e8-1357-4bdf-8ace-246813579bdf")
    buyer = token(subject="synthetic-confirmation-buyer")
    other_buyer = token(subject="synthetic-other-confirmation-buyer")
    reader = token(subject="synthetic-purchase-issuer")
    route = ROUTE.format_map(dated)
    assert address.startswith("127.0.0.1:")

    def call(path, *, bearer=reader, scope=local, body=None):
        headers = {"X-Erp4us-Tenant": scope[0], "X-Erp4us-Organization": scope[1]}
        if bearer is not None:
            headers["Authorization"] = f"Bearer {bearer}"
        if body is not None:
            headers["Content-Type"] = "application/json"
        connection = HTTPConnection(address, timeout=12)
        try:
            connection.request("GET" if body is None else "POST", path, body=body, headers=headers)
            response = connection.getresponse()
            return response.status, response.headers, response.read()
        finally:
            connection.close()

    def deny(expected, path=route, **kwargs):
        status, headers, raw = call(path, **kwargs)
        assert status == expected and not raw, (status, expected)
        if status == 401:
            assert headers["WWW-Authenticate"] == "Bearer"

    def read(target, original=None, latest=None):
        status, headers, raw = call(ROUTE.format_map(target))
        assert status == 200 and headers["Cache-Control"] == "no-store"
        assert headers.get_content_type() == "application/json"
        body = json.loads(raw)
        schema.validate(body)
        rust = subprocess.check_output([os.environ["SDK_RETRY_CODEC"]], input=raw, timeout=5)
        assert json.loads(rust) == body
        assert body == {
            "plan_id": target["plan_id"], "batch_id": target["batch_id"], "line": target["line"],
            "requested_delivery": target["requested_delivery"],
            "original_confirmation": original, "latest_confirmation": latest,
            "assessment_version": 1, "status": "unknown",
            "unavailable_sources": ["accepted_receipt_timeline_at_cutoff", "business_date_cutoff"],
        }
        return body

    def command(revision, date):
        excerpt = (
            "Supplier: {supplier_code}\nPurchase order: {purchase_order_id}\n"
            "Line: {purchase_line_id}\nQuantity: {confirmed_pieces} EA\nDelivery date: "
        ).format_map(dated)
        return {
            "command_id": str(uuid4()), "expected_revision": revision,
            **{key: dated[key] for key in ("supplier_id", "supplier_code", "confirmed_pieces")},
            "confirmed_delivery_date": date, "source_excerpt": excerpt + date,
        }

    def record(data, bearer, actor, previous=None):
        status, _, raw = call(APPLY_ROUTE.format_map(dated), bearer=bearer, body=encode(data))
        assert status == 201
        receipt = json.loads(raw)
        assert receipt["command_id"] == data["command_id"]
        assert receipt["revision"] == data["expected_revision"] + 1
        assert receipt["confirmed_delivery_date"] == data["confirmed_delivery_date"]
        assert receipt["previous_confirmed_delivery_date"] == previous
        recorded_at = datetime.fromisoformat(receipt["recorded_at"])
        assert recorded_at.utcoffset() == timedelta(0)
        assert datetime.fromisoformat(dated["issued_at"]) <= recorded_at <= datetime.now(timezone.utc)
        return {
            "revision": receipt["revision"],
            "confirmed_delivery_date": receipt["confirmed_delivery_date"],
            "command_id": receipt["command_id"],
            "recorded_at": receipt["recorded_at"],
            "actor_id": actor,
        }

    read(dated)
    read(legacy)
    deny(401, bearer=None)
    deny(403, bearer=token(subject="synthetic-procurement-observer"))
    for cutoff in ("2027-03-19T23:59:59Z", "2027-03-22T23:59:59Z"):
        deny(400, f"{route}?as_of={cutoff}")
    for key in ("plan_id", "purchase_order_id", "purchase_line_id"):
        deny(404, ROUTE.format_map({**dated, key: str(uuid4())}))
    first_command = command(0, "2027-03-19")
    deny(405, bearer=buyer, body=encode(first_command))

    original = record(first_command, buyer, actors[0])
    read(dated, original, original)
    # A later revision can choose an earlier date. A restatement of that date
    # is still separate evidence, with a different buyer and command ID.
    amended = record(command(1, "2027-03-18"), other_buyer, actors[1], "2027-03-19")
    read(dated, original, amended)
    repeated = record(command(2, "2027-03-18"), buyer, actors[0], "2027-03-18")
    assert (datetime.fromisoformat(original["recorded_at"])
            <= datetime.fromisoformat(amended["recorded_at"])
            <= datetime.fromisoformat(repeated["recorded_at"]))
    for scope in ((local[0], OTHER_ORGANIZATION), (OTHER_TENANT, EXTERNAL_ORGANIZATION)):
        deny(403, bearer=buyer, scope=scope)
        deny(404, bearer=other_buyer, scope=scope)
    result = read(dated, original, repeated)
    read(legacy)

    # The closed response shape must reject invented receipt or reliability facts.
    for extra in ({"accepted_pieces": "10"}, {"otif": True}, {"status": "on_time"}):
        invalid = {**result, **extra}
        assert not schema.is_valid(invalid)
        rejected = subprocess.run([os.environ["SDK_RETRY_CODEC"]], input=encode(invalid),
                                  capture_output=True, timeout=5, check=False)
        assert rejected.returncode != 0
    print("Procurement v2: pinned OpenAPI and Rust agreed on scoped original, amended, "
          "repeated-date and legacy evidence; receipt and cutoff sources remain unavailable.")


if __name__ == "__main__":
    exercise(sys.argv[1], json.load(sys.stdin))
