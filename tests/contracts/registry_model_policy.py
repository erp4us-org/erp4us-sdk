"""Verify the policy and legacy status fixtures against pinned Registry v1.1."""

import argparse
from copy import deepcopy
import json
from pathlib import Path

from jsonschema import Draft202012Validator
from openapi_spec_validator import validate
from referencing import Registry
from referencing.jsonschema import DRAFT202012
import yaml

from pinned_owner import verified_blobs
from registry_model_status import BASE, FIXTURE as STATUS_FIXTURE, SPEC, STATUS_PATH


OWNER = "2f374404ce21b405cd0099e9145c2f76b3d0694e"
EXAMPLE = "contracts/examples/registry/workspace-model-policy-v1.json"
DIGESTS = {
    SPEC: "581c19ce9dfefe150fe824ad8cb6bf45c19ea442e0028ae651e842b77938f86d",
    EXAMPLE: "cce6e842d8e4a63c0f275ac3422e8179c3115a827722a3832d6f1e883c9cf907",
}
POLICY_FIXTURE = STATUS_FIXTURE.with_name("policy-v1.json")


def main(owner_root):
    blobs = verified_blobs(owner_root, OWNER, DIGESTS)
    spec = yaml.safe_load(blobs[SPEC])
    validate(spec)
    assert spec["info"]["version"] == "1.1.0"
    assert spec["security"] == [{"bearer": []}]
    assert "`registry.workspace-model.admin`" in spec["info"]["description"]

    path = STATUS_PATH + "/policy"
    policy = spec["paths"][path]
    headers = [
        spec["components"]["parameters"][parameter["$ref"].split("/")[-1]]
        for parameter in policy["parameters"]
    ]
    assert [(p["name"], p["in"], p["required"], p["schema"]["format"]) for p in headers] == [
        ("x-erp4us-tenant", "header", True, "uuid"),
        ("x-erp4us-organization", "header", True, "uuid"),
    ]
    get, put = policy["get"], policy["put"]
    assert get["operationId"] == "getWorkspaceModelPolicy"
    assert put["operationId"] == "replaceWorkspaceModelPolicy"
    assert "`registry.workspace-model.policy.write`" in put["description"]
    assert put["requestBody"]["required"]
    assert set(get["responses"]) == {"200", "400", "401", "403", "409", "503"}
    assert set(put["responses"]) == {"200", "400", "401", "403", "408", "409", "413", "415", "422", "503"}
    for operation in (get, put):
        assert "Cache-Control is no-store" in operation["responses"]["200"]["description"]
        assert all("content" not in response for status, response in operation["responses"].items()
                   if status != "200")

    registry = Registry().with_resource(BASE, DRAFT202012.create_resource(spec))

    def schema(route, suffix):
        pointer = route.replace("/", "~1")
        return Draft202012Validator(
            {"$ref": f"{BASE}#/paths/{pointer}/{suffix}/content/application~1json/schema"},
            registry=registry,
        )

    assert POLICY_FIXTURE.read_bytes() == blobs[EXAMPLE]
    data = json.loads(blobs[EXAMPLE])
    read = schema(path, "get/responses/200")
    read.validate(data["read_before_edit"])
    read.validate(data["read_after_edit"])
    schema(path, "put/responses/200").validate(data["read_after_edit"])
    review = deepcopy(data["read_after_edit"])
    review.update(state="review_required", active={}, available_profiles=[])
    read.validate(review)
    del review["saved"]
    assert not read.is_valid(review)

    replace = schema(path, "put/requestBody")
    command = data["replace"]
    replace.validate(command)
    replace.validate(command | {"enabled": False, "routes": {"reasoning": "local-reasoning"}})
    for invalid in (
        {"expected_revision": "a" * 63}, {"routes": {"reasoning": "local-reasoning"}},
        {"routes": {"assistant": "local-assistant", "fast": "local-fast"}},
        {"routes": {"assistant": None}}, {"routes": {"assistant": "https://example.invalid"}},
        {"budget": {"limit": "20.000000"}},
    ):
        assert not replace.is_valid(command | invalid)

    # The additive owner revision still accepts the historic status fixtures.
    old = json.loads(STATUS_FIXTURE.read_bytes())
    status = schema(STATUS_PATH, "get/responses/200")
    status.validate(old["no_model"])
    for budget in (old["known"]["effective"]["budget"], old["unknown_budget"], old["not_configured_budget"]):
        old["known"]["effective"]["budget"] = budget
        status.validate(old["known"])
    probe = spec["paths"][STATUS_PATH + "/{role}/connection-test"]["post"]
    assert probe["operationId"] == "testWorkspaceModelConnection"
    assert "requestBody" not in probe
    print(f"Policy exchanges and legacy status fixtures match Registry v1.1 at {OWNER}.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--owner-root", type=Path, required=True)
    main(parser.parse_args().owner_root)
