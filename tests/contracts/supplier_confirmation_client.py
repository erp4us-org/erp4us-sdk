"""Standalone HTTP fixture driven with a loopback address and issued-line seed."""

import hashlib
from concurrent.futures import ThreadPoolExecutor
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
OPENAPI_SHA256 = "0776b41db32665921b1212c364081f9f62e39d693426f625440c0757218e1ce5"
ROUTE = (
    "/v1/procurement/proposals/by-plan/{plan_id}/purchase-orders/{purchase_order_id}"
    "/lines/{purchase_line_id}/supplier-confirmation"
)


def owner_validators():
    source = OPENAPI.read_bytes()
    assert hashlib.sha256(source).hexdigest() == OPENAPI_SHA256, "Procurement OpenAPI byte drift"
    spec = yaml.safe_load(source)
    operation = spec["paths"][ROUTE]["post"]
    assert operation["operationId"] == "applySupplierConfirmation"

    def validator(content):
        body = content["content"]["application/json"]["schema"]
        return Draft202012Validator(
            {**body, "components": spec["components"]}, format_checker=FormatChecker(),
        )

    responses = operation["responses"]
    assert {"200", "201", "403", "404", "409", "503"} <= responses.keys()
    return (validator(operation["requestBody"]),
            {status: validator(responses[str(status)]) for status in (200, 201)})


def encode(body):
    return json.dumps(body, separators=(",", ":"), ensure_ascii=False).encode("utf-8")


def rust_codec(direction, data):
    return subprocess.check_output(
        [os.environ["SDK_RETRY_CODEC"], direction], input=data, timeout=5,
    )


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


def exercise(address, seed):
    # The runner has archived the pinned source and generated the owner's private test identity.
    sys.path.insert(0, str(Path("tests/integration").resolve()))
    from identity_fixture import EXTERNAL_ORGANIZATION, OTHER_ORGANIZATION, OTHER_TENANT, token

    request_schema, result_schemas = owner_validators()
    assert address.startswith("127.0.0.1:")
    path = ROUTE.format_map(seed)
    local = seed["tenant_id"], seed["organization_id"]
    buyer = token(subject="synthetic-confirmation-buyer")
    other_buyer = token(subject="synthetic-other-confirmation-buyer")

    def call(body=None, *, bearer=buyer, scope=local):
        connection = HTTPConnection(address, timeout=12)
        try:
            connection.request("GET" if body is None else "POST", path, body=body, headers={
                "Authorization": f"Bearer {bearer}",
                "X-Erp4us-Tenant": scope[0], "X-Erp4us-Organization": scope[1],
                "Content-Type": "application/json",
            })
            response = connection.getresponse()
            return response.status, response.read()
        finally:
            connection.close()

    def state(revision, date):
        status, body = call()
        assert status == 200 and json.loads(body) == {
            "revision": revision, "requested_delivery_date": None, "confirmed_delivery_date": date,
        }

    def checked_result(reply, expected_status, command, revision, previous):
        status, raw = reply
        assert status == expected_status, (status, expected_status)
        body = json.loads(raw)
        result_schemas[status].validate(body)
        assert raw == encode(body) == rust_codec("response", raw)
        assert body["command_id"] == command["command_id"]
        assert body["revision"] == revision
        assert body["previous_confirmed_delivery_date"] == previous
        assert body["confirmed_delivery_date"] == command["confirmed_delivery_date"]
        return raw

    date, newer_date = "2027-03-17", "2027-03-18"
    excerpt = (
        "Supplier: {supplier_code}\nPurchase order: {purchase_order_id}\n"
        "Line: {purchase_line_id}\nQuantity: {confirmed_pieces} EA\nDelivery date: "
    ).format_map(seed)
    command = {
        "command_id": str(uuid4()), "expected_revision": 0, "supplier_id": seed["supplier_id"],
        "supplier_code": seed["supplier_code"], "confirmed_pieces": seed["confirmed_pieces"],
        "confirmed_delivery_date": date, "source_excerpt": excerpt + date,
    }
    request_schema.validate(command)
    assert not request_schema.is_valid({**command, "expected_revision": -1})
    python_request = encode(command)
    rust_request = rust_codec("request", python_request)
    assert rust_request == python_request
    state(0, None)

    # The relay keeps the owner's reply solely as an oracle. The retry can
    # only use the already saved command after seeing the connection close.
    original = checked_result(drop_first_response(rust_request, call), 201, command, 1, None)
    assert checked_result(call(python_request), 200, command, 1, None) == original
    state(1, date)

    changed = {
        **command, "expected_revision": 1,
        "confirmed_delivery_date": newer_date, "source_excerpt": excerpt + newer_date,
    }
    stale = {**changed, "command_id": str(uuid4()), "expected_revision": 0}
    for rejected in (changed, stale):
        request_schema.validate(rejected)
        assert call(encode(rejected))[0] == 409
    status, rejected = call(python_request, bearer=other_buyer)
    assert status == 409 and command["command_id"].encode() not in rejected
    for outside in ((local[0], OTHER_ORGANIZATION), (OTHER_TENANT, EXTERNAL_ORGANIZATION)):
        assert call(python_request, scope=outside)[0] == 403
        status, rejected = call(python_request, bearer=other_buyer, scope=outside)
        assert status == 404 and command["command_id"].encode() not in rejected
    state(1, date)

    # Prove the second buyer really can write an independently reviewed revision.
    update = {**changed, "command_id": str(uuid4())}
    request_schema.validate(update)
    checked_result(call(encode(update), bearer=other_buyer), 201, update, 2, date)
    assert checked_result(call(python_request), 200, command, 1, None) == original
    state(2, newer_date)
    print("Procurement v1: Rust/Python bytes and owner schemas agree; exact replay, conflict, scope and stale revision verified.")


if __name__ == "__main__":
    exercise(sys.argv[1], json.load(sys.stdin))
