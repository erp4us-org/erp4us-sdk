"""Verify the SDK status fixtures against the exact Registry owner OpenAPI."""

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

ROOT = Path(__file__).resolve().parents[2]
FIXTURE = ROOT / "crates/erp4us-registry-models/tests/fixtures/status-v1.json"
OWNER_REVISION = "1bbfa3b51f650940fdb31ddf307943171c64f6a9"
SPEC = "contracts/openapi/registry-workspace-models-v1.yaml"
OWNER_SHA256 = "46769b47b503453756fb16d94b94520bb0b3db657704f19d8fdf3ae960e18512"
STATUS_PATH = "/v1/admin/workspace-models"
BASE = "https://example.invalid/" + SPEC


def main(owner_root):
    blob = verified_blobs(owner_root, OWNER_REVISION, {SPEC: OWNER_SHA256})[SPEC]
    spec = yaml.safe_load(blob)
    validate(spec)
    assert spec["info"]["version"] == "1.0.0"
    assert "`registry.workspace-model.admin`" in spec["info"]["description"]
    assert spec["security"] == [{"bearer": []}]

    read = spec["paths"][STATUS_PATH]["get"]
    assert read["operationId"] == "getWorkspaceModelStatus"
    scopes = [
        spec["components"]["parameters"][parameter["$ref"].split("/")[-1]]
        for parameter in read["parameters"]
    ]
    assert [(p["name"], p["in"], p["required"], p["schema"]["format"]) for p in scopes] == [
        ("x-erp4us-tenant", "header", True, "uuid"),
        ("x-erp4us-organization", "header", True, "uuid"),
    ]
    assert set(read["responses"]) == {"200", "400", "401", "403", "503"}
    for status in ("400", "401", "403", "503"):
        assert "content" not in read["responses"][status]
    assert "Cache-Control is no-store" in read["responses"]["200"]["description"]
    assert set(read["responses"]["200"]["content"]) == {"application/json"}
    connection_test = spec["paths"][STATUS_PATH + "/{role}/connection-test"]["post"]
    assert "requestBody" not in connection_test
    assert "Send an empty body." in " ".join(connection_test["description"].split())

    pointer = STATUS_PATH.replace("/", "~1")
    validator = Draft202012Validator(
        {"$ref": f"{BASE}#/paths/{pointer}/get/responses/200/content/application~1json/schema"},
        registry=Registry().with_resource(BASE, DRAFT202012.create_resource(spec)),
    )
    data = json.loads(FIXTURE.read_bytes())
    validator.validate(data["no_model"])
    validator.validate(data["known"])
    for variant in ("unknown_budget", "not_configured_budget"):
        status = deepcopy(data["known"])
        status["effective"]["budget"] = data[variant]
        validator.validate(status)
        status["effective"]["budget"]["available"] = None
        assert not validator.is_valid(status)

    missing_effective = deepcopy(data["no_model"])
    del missing_effective["effective"]
    assert not validator.is_valid(missing_effective)
    print(f"Registry workspace-models-v1 status fixtures match {OWNER_REVISION}:{SPEC}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--owner-root", type=Path, required=True)
    main(parser.parse_args().owner_root)
