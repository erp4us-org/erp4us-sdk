"""Verify the inbox exchanges shared with the Rust tests against Backend #560."""

import argparse
import json
from pathlib import Path

from jsonschema import Draft202012Validator, FormatChecker
from openapi_spec_validator import validate
from referencing import Registry
from referencing.jsonschema import DRAFT202012
import yaml

from pinned_owner import verified_blobs

ROOT = Path(__file__).resolve().parents[2]
FIXTURE = ROOT / "crates/nabs-notifications/tests/fixtures/registry-inbox-v1.json"
REVISION = "a5beaa630b656d23d36c3baea9237df8eb84c353"
SPEC = "contracts/openapi/registry-workspace-notifications-v1.yaml"
DIGEST = "24ebb12a0aeaf40fed12db831030344a46b2885995869201680dde31fdf9496f"
BASE = "https://fixture.invalid/" + SPEC
INBOX = "/v1/workspace/notifications"


def verify(owner_root):
    spec = yaml.safe_load(verified_blobs(owner_root, REVISION, {SPEC: DIGEST})[SPEC])
    validate(spec)
    assert spec["info"]["version"] == "1.1.0"
    assert spec["security"] == [{"bearer": []}]
    scopes = spec["components"]["parameters"]
    assert [(p["name"], p["in"], p.get("required", False)) for p in scopes.values()] == [
        ("X-Nabs-Tenant", "header", True),
        ("X-Nabs-Organization", "header", True),
        ("include", "query", False),  # 1.1: optional, without it the 1.0 exchange is unchanged.
    ]
    registry = Registry().with_resource(BASE, DRAFT202012.create_resource(spec))

    def schema(pointer):
        return Draft202012Validator(
            {"$ref": f"{BASE}#{pointer}"}, registry=registry, format_checker=FormatChecker(),
        )

    data = json.loads(FIXTURE.read_bytes())
    common = {"400", "401", "403", "429", "503"}
    for suffix, operation_id, cases in (
        ("", "listWorkspaceNotifications", ("page", "emptyPage")),
        ("/count", "countWorkspaceNotifications", ("emptyCount", "truncatedCount")),
    ):
        path = INBOX + suffix
        route = spec["paths"][path]
        assert route["parameters"] == [
            {"$ref": "#/components/parameters/Tenant"},
            {"$ref": "#/components/parameters/Organization"},
        ]
        get = route["get"]
        assert get["operationId"] == operation_id
        assert set(get["responses"]) == common | {"200"}
        response = schema(
            f"/paths/{path.replace('/', '~1')}/get/responses/200/content/application~1json/schema"
        )
        for case in cases:
            response.validate(data[case])

    page = schema("/components/schemas/Page")
    assert not page.is_valid({"items": []})  # nextCursor is required, even on an empty page.
    assert not page.is_valid({"items": [], "nextCursor": "x" * 65})
    route = spec["paths"][INBOX + "/{notificationId}/state"]
    assert route["parameters"][:2] == spec["paths"][INBOX]["parameters"]
    assert route["parameters"][2]["name"] == "notificationId"
    schema("/components/schemas/Id").validate(data["page"]["items"][0]["id"])
    put = route["put"]
    assert put["operationId"] == "advanceWorkspaceNotificationState"
    assert set(put["responses"]) == common | {"204", "404", "408", "413", "415", "422"}
    assert "content" not in put["responses"]["204"]
    assert put["requestBody"]["required"]
    pointer = (INBOX + "/{notificationId}/state").replace("/", "~1")
    update = schema(f"/paths/{pointer}/put/requestBody/content/application~1json/schema")
    for case in ("read", "acknowledge"):
        update.validate(data[case])
    for invalid in ({}, {"state": "unread"}, {"state": "read", "actorId": "synthetic-override"}):
        assert not update.is_valid(invalid)
    print(f"Registry notification inbox v1 exchanges match {REVISION}:{SPEC}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--owner-root", type=Path, required=True)
    verify(parser.parse_args().owner_root)
