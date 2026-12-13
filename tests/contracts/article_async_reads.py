"""Verify the async Article loopback fixture against immutable Master Data blobs."""

import argparse
import json
from pathlib import Path

import yaml
from jsonschema import Draft202012Validator, FormatChecker
from referencing import Registry
from referencing.jsonschema import DRAFT202012

from pinned_owner import verified_blobs

OWNER = "151c6af6b83309039ddabef34b4cb0245cc50cf9"
CONSUMER = "8d12ec1a6c92c9805e2a8b843a530765f469bf0f"
OPENAPI = "contracts/openapi/master-data-v1.yaml"
DIGESTS = {
    OPENAPI: "19e4bbf40d02cd87a7c4d8c22b344bcc4742ebd5e9fc4222880dea5631e4974a",
    "contracts/schemas/article-v1.json":
        "695c4b80aa328ff4726225775c4e064168dba2aa51c5962e2cf92a0e1b10fecb",
    "contracts/schemas/register-article-v1.json":
        "4947cc5dd02aae9cacbc73306168f6754fde2ed38060a64a73abbb6473b94574",
}
BASE = "https://example.invalid/"
FIXTURE = Path(__file__).resolve().parents[2] / (
    "crates/erp4us-article-catalog/tests/fixtures/async-reads-v1.json"
)


def check(owner_root):
    blobs = verified_blobs(owner_root, OWNER, DIGESTS)
    verified_blobs(owner_root, CONSUMER, DIGESTS)
    spec = yaml.safe_load(blobs.pop(OPENAPI))
    registry = Registry().with_resources(
        (BASE + path, DRAFT202012.create_resource(json.loads(raw)))
        for path, raw in blobs.items()
    ).with_resource(BASE + OPENAPI, DRAFT202012.create_resource(spec))

    def validate(pointer, value):
        Draft202012Validator(
            {"$ref": f"{BASE}{OPENAPI}#{pointer}"},
            registry=registry, format_checker=FormatChecker(),
        ).validate(value)

    fixture = json.loads(FIXTURE.read_bytes())
    lookup, catalog = fixture["lookup"], fixture["catalog"]
    selectors = {
        "Tenant": ("X-Erp4us-Tenant", lookup["response"]["tenant_id"]),
        "Organization": ("X-Erp4us-Organization", lookup["response"]["organization_id"]),
    }
    assert spec["info"]["version"] == "0.9.0"
    assert spec["security"] == [{"AccessToken": []}]
    for path, method, operation_id, failures in (
        ("/v1/articles:find-by-sku", "get", "findArticleBySku", (400, 401, 403, 404, 503)),
        ("/v1/articles/{id}", "get", "getArticle", (400, 401, 403, 404, 503)),
        ("/v1/articles:catalog", "post", "searchArticleCatalog", (400, 401, 403, 404, 413, 415, 422, 503)),
    ):
        route = spec["paths"][path]
        operation = route[method]
        pointer = f"/paths/{path.replace('/', '~1')}/{method}"
        assert operation["operationId"] == operation_id
        assert set(operation["responses"]) == {"200", *(str(status) for status in failures)}
        for key, (header, value) in selectors.items():
            ref = f"/components/parameters/{key}"
            assert {"$ref": f"#{ref}"} in route["parameters"]
            declared = spec["components"]["parameters"][key]
            assert (declared["in"], declared["name"], declared["required"]) == ("header", header, True)
            validate(f"{ref}/schema", value)

        response_schema = f"{pointer}/responses/200/content/application~1json/schema"
        if method == "get":
            parameter, = operation["parameters"]
            name, location = ("id", "path") if path.endswith("{id}") else ("sku", "query")
            assert (parameter["name"], parameter["in"], parameter["required"]) == (name, location, True)
            validate(f"{pointer}/parameters/0/schema", lookup["response"][name])
            validate(response_schema, lookup["response"])
        else:
            request_schema = f"{pointer}/requestBody/content/application~1json/schema"
            validate(request_schema, catalog["query"])
            validate(request_schema, {**catalog["query"], "after": catalog["first"]["next_after"]})
            for body in (catalog["first"], catalog["last"], {"items": [], "next_after": None, "truncated": False}):
                validate(response_schema, body)

    assert lookup["query"] == {"sku": lookup["response"]["sku"]}
    row, = catalog["first"]["items"]
    assert all(row[field] == lookup["response"][field] for field in ("id", "sku", "name", "revision"))
    assert catalog["first"]["next_after"] == {key: row[key] for key in ("sku", "name")}
    print(f"Async Article loopback fixture matches Master Data at {OWNER} and {CONSUMER}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--owner-root", type=Path, required=True)
    check(parser.parse_args().owner_root)
