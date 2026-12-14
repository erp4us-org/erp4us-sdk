"""Verify combined Sales directory fixtures against the exact reviewed owner blobs."""

import argparse
import json
from pathlib import Path

from jsonschema import Draft202012Validator
from referencing import Registry, Resource
from referencing.jsonschema import DRAFT202012
import yaml

from pinned_owner import verified_blobs

OWNER = "23f001dcd93d58f73486540f0842e2a88fd8648f"
SDK = Path(__file__).resolve().parents[2]
FIXTURE = SDK / "contracts/examples/sales-order-directory-v1.json"
SALES = "contracts/openapi/sales-v1.yaml"
PROFILE = "contracts/schemas/partner-profile-v1.json"
PATH = "/v1/sales/order-directory/combined"
BLOBS = {
    SALES: "c57d8367f90003babec1f69519c3c655e61b20b1c35945d42145f18197cc97cf",
    PROFILE: "f66f4183291afc57c2f560e6b0942bb065906e54f6b2ffe9aa9c4e13cb99e6a8",
    "contracts/sales-order-directory-v1.md": "d111ce9ab10cbdfdc97b801c0d5d449d8cb5c19f81d01b132526e1cd52835224",
}


def validators(owner):
    blobs = verified_blobs(owner, OWNER, BLOBS)
    sales = yaml.safe_load(blobs[SALES])
    registry = Registry().with_resources(
        ((owner / path).as_uri(), Resource.from_contents(doc, default_specification=DRAFT202012))
        for path, doc in ((SALES, sales), (PROFILE, json.loads(blobs[PROFILE])))
    )
    operation = sales["paths"][PATH]["get"]
    assert operation["operationId"] == "searchCombinedSalesOrderDirectory"
    assert operation["externalDocs"]["url"] == "../sales-order-directory-v1.md"
    assert set(operation["responses"]) == {"200", "400", "401", "403", "409", "503"}
    assert {param["name"] for param in operation["parameters"] if param.get("in") == "query"} == {
        "order_id", "order_number", "customer_id", "customer_code", "sku", "limit", "after",
    }

    def schema(pointer):
        return Draft202012Validator(
            {"$ref": (owner / SALES).as_uri() + "#" + pointer},
            registry=registry, format_checker=Draft202012Validator.FORMAT_CHECKER,
        )

    return {
        status: schema(
            "/paths/" + PATH.replace("/", "~1") + f"/get/responses/{status}/content/application~1json/schema"
        )
        for status in (200, 409)
    }


def verify(owner):
    response = validators(owner)
    cases = json.loads(FIXTURE.read_bytes())
    mixed = cases["mixed"]
    legacy, partial = mixed["items"]
    first = {"items": [legacy], "next_after": cases["next_after_legacy"]}
    second = {"items": [partial], "next_after": None}
    for page in (mixed, first, second, cases["empty"]):
        response[200].validate(page)
    historical = json.loads(FIXTURE.with_name("partial-fulfillment-v1.json").read_bytes())
    assert partial["order"] == historical["confirmed_order"]
    response[409].validate(cases["ambiguous"])

    for invalid in (
        {"items": []},
        first | {"next_after": legacy["order"]["id"]},
        first | {"next_after": cases["next_after_legacy"].upper()},
        mixed | {"items": [legacy] * 51},
        mixed | {"items": [{"kind": "legacy", "order": legacy["order"]}]},
        mixed | {"items": [partial | {"kind": "legacy"}]},
    ):
        assert not response[200].is_valid(invalid)
    ambiguous_with_row = cases["ambiguous"] | {"items": [partial]}
    assert not response[409].is_valid(ambiguous_with_row)
    assert not response[409].is_valid({"code": "conflict"})
    print(f"Combined Sales directory fixtures match the exact OpenAPI at {OWNER}.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("owner", type=Path)
    verify(parser.parse_args().owner.resolve())
