"""Standalone HTTP fixture driven with a loopback address and issued-line seed."""

import hashlib
from concurrent.futures import ThreadPoolExecutor
from datetime import date
from http.client import HTTPConnection, RemoteDisconnected
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
import subprocess
import sys
from uuid import uuid4

from jsonschema import Draft202012Validator, FormatChecker
import yaml


OPENAPI = Path("contracts/openapi/procurement-v1.yaml")
OPENAPI_SHA256 = "1caf09e2ede1e5fb1639ec280a608620bc99c58a6ffac07ed067bdf1b2bea739"
LEGACY_OPENAPI_SHA256 = "0776b41db32665921b1212c364081f9f62e39d693426f625440c0757218e1ce5"
ROUTE = (
    "/v1/procurement/proposals/by-plan/{plan_id}/purchase-orders/{purchase_order_id}"
    "/lines/{purchase_line_id}/supplier-confirmation"
)


def owner_validators(path, digest):
    source = path.read_bytes()
    assert hashlib.sha256(source).hexdigest() == digest, f"Procurement OpenAPI byte drift: {path.name}"
    spec = yaml.safe_load(source)
    assert spec["info"]["version"] == "1.4.0"
    read = spec["paths"][ROUTE]["get"]
    operation = spec["paths"][ROUTE]["post"]
    assert read["operationId"] == "getSupplierConfirmation"
    assert operation["operationId"] == "applySupplierConfirmation"

    def validator(content):
        body = content["content"]["application/json"]["schema"]
        return Draft202012Validator(
            {**body, "components": spec["components"]}, format_checker=FormatChecker(),
        )

    responses = operation["responses"]
    assert {"200", "201", "403", "404", "409", "503"} <= responses.keys()
    return {
        "state": validator(read["responses"]["200"]),
        "request": validator(operation["requestBody"]),
        **{status: validator(responses[str(status)]) for status in (200, 201)},
    }


def encode(body):
    return json.dumps(body, separators=(",", ":"), ensure_ascii=False).encode("utf-8")


def rust_codec(direction, data, timezone):
    return subprocess.check_output(
        [os.environ["SDK_RETRY_CODEC"], direction], input=data, timeout=5,
        env={**os.environ, "TZ": timezone},
    )


def check_wire(direction, raw, body):
    rust_bytes = rust_codec(direction, raw, "Pacific/Honolulu")
    assert raw == encode(body) == rust_bytes == rust_codec(direction, raw, "Pacific/Kiritimati")
    for field in ("confirmed_delivery_date", "previous_confirmed_delivery_date"):
        value = body.get(field)
        if value is not None:
            assert date.fromisoformat(value).isoformat() == value
    return rust_bytes


def drop_first_response(body, forward):
    observed = []

    class DropReply(BaseHTTPRequestHandler):
        def do_POST(self):
            payload = self.rfile.read(int(self.headers["Content-Length"]))
            observed.append(forward(payload))
            # Close the client leg without sending a status line or body.

    with HTTPServer(("127.0.0.1", 0), DropReply) as relay, ThreadPoolExecutor(1) as pool:
        relay.timeout = 3
        served = pool.submit(relay.handle_request)
        client = HTTPConnection("127.0.0.1", relay.server_port, timeout=15)
        try:
            client.request("POST", "/", body)
            try:
                client.getresponse()
            except RemoteDisconnected:
                pass
            else:
                raise AssertionError("first client received a reply")
        finally:
            client.close()
        served.result(timeout=15)
    assert len(observed) == 1, "loss relay did not observe the owner reply"
    return observed[0]


def exercise(address, seeds):
    # The runner has archived the pinned source and generated the owner's private test identity.
    sys.path.insert(0, str(Path("tests/integration").resolve()))
    from identity_fixture import EXTERNAL_ORGANIZATION, OTHER_ORGANIZATION, OTHER_TENANT, token

    contracts = (
        owner_validators(OPENAPI, OPENAPI_SHA256),
        owner_validators(Path(os.environ["SDK_RETRY_LEGACY_OPENAPI"]), LEGACY_OPENAPI_SHA256),
    )

    def validate(kind, body):
        for contract in contracts:
            contract[kind].validate(body)

    assert address.startswith("127.0.0.1:")
    seed = seeds["dated"]
    legacy = seeds["legacy"]
    local = seed["tenant_id"], seed["organization_id"]
    buyer = token(subject="synthetic-confirmation-buyer")
    other_buyer = token(subject="synthetic-other-confirmation-buyer")

    def call(body=None, *, bearer=buyer, scope=local, target=seed):
        connection = HTTPConnection(address, timeout=12)
        try:
            connection.request("GET" if body is None else "POST", ROUTE.format_map(target), body=body, headers={
                "Authorization": f"Bearer {bearer}",
                "X-Erp4us-Tenant": scope[0], "X-Erp4us-Organization": scope[1],
                "Content-Type": "application/json",
            })
            response = connection.getresponse()
            return response.status, response.read()
        finally:
            connection.close()

    def state(revision, confirmed, target=seed):
        status, raw = call(target=target)
        assert status == 200
        body = json.loads(raw)
        validate("state", body)
        check_wire("state", raw, body)
        assert body == {
            "revision": revision, "requested_delivery_date": None, "confirmed_delivery_date": confirmed,
        }

    def checked_result(reply, expected_status, command, revision, previous):
        status, raw = reply
        assert status == expected_status, (status, expected_status)
        body = json.loads(raw)
        validate(status, body)
        check_wire("response", raw, body)
        assert body["command_id"] == command["command_id"]
        assert body["revision"] == revision
        assert body["previous_confirmed_delivery_date"] == previous
        assert body["confirmed_delivery_date"] == command["confirmed_delivery_date"]
        return raw

    first_date, newer_date = "2027-03-17", "2027-03-18"
    excerpt_template = (
        "Supplier: {supplier_code}\nPurchase order: {purchase_order_id}\n"
        "Line: {purchase_line_id}\nQuantity: {confirmed_pieces} EA\nDelivery date: "
    )
    excerpt = excerpt_template.format_map(seed)
    command = {
        "command_id": str(uuid4()), "expected_revision": 0, "supplier_id": seed["supplier_id"],
        "supplier_code": seed["supplier_code"], "confirmed_pieces": seed["confirmed_pieces"],
        "confirmed_delivery_date": first_date, "source_excerpt": excerpt + first_date,
    }
    validate("request", command)
    for contract in contracts:
        assert not contract["request"].is_valid({**command, "expected_revision": -1})
        for invalid_date in (first_date + "T00:00:00Z", "2027-02-29"):
            assert not contract["request"].is_valid({**command, "confirmed_delivery_date": invalid_date})
        assert not contract["state"].is_valid({
            "revision": 0, "requested_delivery_date": "2027-03-14", "confirmed_delivery_date": None,
        })
    python_request = encode(command)
    rust_request = check_wire("request", python_request, command)
    state(0, None)
    state(0, None, legacy)

    # The relay keeps the owner's reply solely as an oracle. The retry can
    # only use the already saved command after seeing the connection close.
    original = checked_result(drop_first_response(rust_request, call), 201, command, 1, None)
    assert checked_result(call(python_request), 200, command, 1, None) == original
    state(1, first_date)

    changed = {
        **command, "expected_revision": 1,
        "confirmed_delivery_date": newer_date, "source_excerpt": excerpt + newer_date,
    }
    stale = {**changed, "command_id": str(uuid4()), "expected_revision": 0}
    for rejected in (changed, stale):
        validate("request", rejected)
        assert call(encode(rejected))[0] == 409
    status, rejected = call(python_request, bearer=other_buyer)
    assert status == 409 and command["command_id"].encode() not in rejected
    for outside in ((local[0], OTHER_ORGANIZATION), (OTHER_TENANT, EXTERNAL_ORGANIZATION)):
        assert call(python_request, scope=outside)[0] == 403
        status, rejected = call(python_request, bearer=other_buyer, scope=outside)
        assert status == 404 and command["command_id"].encode() not in rejected
    state(1, first_date)

    # Prove the second buyer really can write an independently reviewed revision.
    update = {**changed, "command_id": str(uuid4())}
    validate("request", update)
    checked_result(call(encode(update), bearer=other_buyer), 201, update, 2, first_date)
    assert checked_result(call(python_request), 200, command, 1, None) == original
    state(2, newer_date)

    # The same SKU at another material revision must not inherit the request
    # or the confirmation, nor accept replay of the first line's command ID.
    state(0, None, legacy)
    legacy_date = "2028-02-29"
    legacy_command = {
        **command, "supplier_id": legacy["supplier_id"], "supplier_code": legacy["supplier_code"],
        "confirmed_pieces": legacy["confirmed_pieces"], "confirmed_delivery_date": legacy_date,
        "source_excerpt": excerpt_template.format_map(legacy) + legacy_date,
    }
    validate("request", legacy_command)
    assert call(encode(legacy_command), target=legacy)[0] == 409
    legacy_command["command_id"] = str(uuid4())
    legacy_request = check_wire("request", encode(legacy_command), legacy_command)
    checked_result(call(legacy_request, target=legacy), 201, legacy_command, 1, None)
    state(1, legacy_date, legacy)
    state(2, newer_date)
    print("Procurement v1: date-only parity, null requests on dated and legacy lines, "
          "exact replay, conflict, scope and stale revision verified.")


if __name__ == "__main__":
    exercise(sys.argv[1], json.load(sys.stdin))
