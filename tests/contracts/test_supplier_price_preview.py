"""Validate synthetic preview exchanges against pinned Master Data contract bytes."""

import argparse
import hashlib
import json
import subprocess
import sys
import unittest
from copy import deepcopy
from pathlib import Path
from uuid import UUID

import yaml
from jsonschema import Draft202012Validator, FormatChecker
from referencing import Registry, Resource

FIXTURE = Path(__file__).resolve().parents[2] / "contracts/examples/supplier-price-preview.json"
OWNER_REVISION = "5d5e6da6b279a0f1139c7a63ed7f67a5575ab375"
OPENAPI = "contracts/openapi/master-data-v1.yaml"
OWNER_SHA256 = {
    OPENAPI: "424b4d36fb99eb2acced08a2e9218cdd505ced838a1659782da33a168dddd4fc",
    "contracts/schemas/supplier-price-preview-v1.json":
        "373152b5784dd25aeaae176db149b0293bf5228693b8cebbfd4facfa189bbc14",
    "contracts/schemas/import-supplier-catalog-v1.json":
        "55dd9c473cc3dd66b11972f36f5c10db2e3b6c33268c901bc187729a3871546a",
}


def owner_contract(repository, path, method):
    """Resolve only vetted blobs; no checked-out files or remote schema lookup."""
    blobs = {}
    for name, digest in OWNER_SHA256.items():
        raw = subprocess.check_output(
            ["git", "--no-lazy-fetch", "-C", repository, "show", f"{OWNER_REVISION}:{name}"],
            timeout=10,
        )
        if hashlib.sha256(raw).hexdigest() != digest:
            raise ValueError(f"Master Data contract byte drift: {name}")
        blobs[name] = raw

    spec = yaml.safe_load(blobs.pop(OPENAPI))
    route = spec["paths"][path]
    operation = route[method.lower()]
    # Give the extracted schemas the OpenAPI document's base URI so that
    # request and response references resolve exactly as declared by the owner.
    base = f"https://example.invalid/{OPENAPI}"
    schema_document = {
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "$defs": {
            "request": operation["requestBody"]["content"]["application/json"]["schema"],
            "response": operation["responses"]["200"]["content"]["application/json"]["schema"],
        },
    }
    registry = Registry().with_resources(
        (f"https://example.invalid/{name}", Resource.from_contents(json.loads(raw)))
        for name, raw in blobs.items()
    ).with_resource(base, Resource.from_contents(schema_document))

    return route, operation, spec["components"]["parameters"], {
        name: Draft202012Validator(
            {"$ref": f"{base}#/$defs/{name}"}, registry=registry, format_checker=FormatChecker(),
        )
        for name in ("request", "response")
    }


class SupplierPricePreviewFixtureTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.fixture = json.loads(FIXTURE.read_bytes())
        cls.route, cls.operation, cls.parameters, cls.validators = owner_contract(
            cls.owner_root, cls.fixture["path"], cls.fixture["method"],
        )

    def test_request_carries_both_scope_selectors_and_only_preview_input(self):
        self.assertEqual(self.fixture["method"], "POST")
        self.assertEqual(self.operation["operationId"], "previewSupplierCatalogPrices")
        headers = self.fixture["headers"]
        self.assertEqual(headers["Content-Type"], "application/json")
        scope_headers = set()
        for reference in self.route["parameters"]:
            component = reference["$ref"].removeprefix("#/components/parameters/")
            parameter = self.parameters[component]
            self.assertEqual(parameter["in"], "header")
            self.assertTrue(parameter["required"])
            name = parameter["name"]
            scope_headers.add(name)
            validator = Draft202012Validator(parameter["schema"], format_checker=FormatChecker())
            validator.validate(headers[name])
            self.assertFalse(validator.is_valid("not-a-uuid"))
            self.assertNotEqual(UUID(headers[name]).int, 0)
        self.assertEqual(scope_headers, {"X-Erp4us-Tenant", "X-Erp4us-Organization"})
        self.assertTrue(self.operation["requestBody"]["required"])
        for case in self.fixture["cases"].values():
            request = case["request"]
            self.validators["request"].validate(request)
            self.assertFalse(self.validators["request"].is_valid({**request, "apply": True}))

    def test_typed_outcomes_preserve_source_and_decimal_strings(self):
        cases = self.fixture["cases"]
        expected = {
            "catalogueAvailable": [
                "currentPriceUnknown", "duplicateRow", "conflictingRows",
                "conflictingRows", "invalidRow", "mappingNotFound",
            ],
            "catalogueUnavailable": ["mappingUnavailable"],
        }
        self.assertEqual(cases.keys(), expected.keys())
        for name, statuses in expected.items():
            with self.subTest(case=name):
                request = cases[name]["request"]
                response = cases[name]["response"]
                self.validators["response"].validate(response)
                self.assertEqual(response["supplierId"], request["supplierId"])
                rows = response["rows"]
                self.assertEqual([row["outcome"]["status"] for row in rows], statuses)
                lines = request["csv"].splitlines()[1:]
                for number, (row, source) in enumerate(zip(rows, lines, strict=True), start=2):
                    self.assertEqual((row["sourceLine"], row["source"]), (number, source))
                    if row["outcome"]["status"] == "invalidRow":
                        self.assertEqual(row["outcome"], {"status": "invalidRow", "reason": "price"})
                        self.assertNotIn("proposed", row)
                        continue
                    fields = ("supplierItemId", "price", "currency", "unit", "effectiveDate")
                    self.assertEqual(row["proposed"], dict(zip(fields, source.split(","), strict=True)))

        matched = cases["catalogueAvailable"]["response"]["rows"][0]["outcome"]
        self.assertEqual(set(matched), {"status", "articleId", "mappingSource"})
        self.assertEqual(matched["mappingSource"], "master-data.supplier-catalog")

    def test_owner_schema_rejects_numeric_prices_guessed_current_prices_and_write_results(self):
        response = self.fixture["cases"]["catalogueAvailable"]["response"]
        for field, value in (
            ("price", 12.50), ("currentPrice", "10.00"), ("status", "applied"),
        ):
            with self.subTest(field=field):
                invalid = deepcopy(response)
                matched = invalid["rows"][0]
                member = "proposed" if field == "price" else "outcome"
                matched[member][field] = value
                self.assertFalse(self.validators["response"].is_valid(invalid))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__, add_help=False)
    parser.add_argument("--owner-root", type=Path, required=True)
    args, unittest_args = parser.parse_known_args()
    SupplierPricePreviewFixtureTest.owner_root = args.owner_root
    unittest.main(argv=[sys.argv[0], *unittest_args])
