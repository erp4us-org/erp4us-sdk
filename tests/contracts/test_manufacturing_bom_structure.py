"""Check SDK BOM exchanges against the pinned Manufacturing v1.1 contract."""

import argparse
import json
from pathlib import Path
import re
import sys
import unittest

from jsonschema import Draft202012Validator, FormatChecker
from referencing import Registry
from referencing.jsonschema import DRAFT202012
import yaml

from pinned_owner import verified_blobs

FIXTURE = Path(__file__).resolve().parents[2] / "contracts/examples/manufacturing-bom-structure.json"
OWNER_REVISION = "5960c766a05e2732095e2a0a5d996a8a58a6ffbf"
OPENAPI = "contracts/openapi/manufacturing-v1.yaml"
ARTICLE = "contracts/schemas/register-article-v1.json"
OWNER_SHA256 = {
    OPENAPI: "97b819bbcc5de71e880ac0f7b801ac9a68c6413964a58d078e91b21ed61ae8e6",
    ARTICLE: "4947cc5dd02aae9cacbc73306168f6754fde2ed38060a64a73abbb6473b94574",
}
BASE = "https://example.invalid/"
SCHEMA_SUFFIX = "/content/application~1json/schema"
OPERATIONS = {
    "listBoms", "getBom", "createBomDraft", "updateBomDraftProperties", "setBomDraftLine",
    "removeBomDraftLine", "validateBomDraft", "releaseBomRevision", "discardBomDraft",
    "explodeBom", "whereUsed",
}


class ManufacturingBomStructureTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        blobs = verified_blobs(cls.owner_root, OWNER_REVISION, OWNER_SHA256)
        cls.fixture = json.loads(FIXTURE.read_bytes())
        cls.spec = yaml.safe_load(blobs[OPENAPI])
        cls.registry = Registry().with_resources(
            (BASE + path, DRAFT202012.create_resource(document))
            for path, document in ((OPENAPI, cls.spec), (ARTICLE, json.loads(blobs[ARTICLE])))
        )

    def schema(self, pointer):
        return Draft202012Validator(
            {"$ref": f"{BASE}{OPENAPI}{pointer}"},
            registry=self.registry,
            format_checker=FormatChecker(),
        )

    def test_scoped_requests_and_responses(self):
        self.assertEqual(self.spec["info"]["version"], "1.1.0")
        self.assertEqual(self.spec["security"], [{"AccessToken": []}])
        operations = {
            operation["operationId"]: (path, method, operation)
            for path, methods in self.spec["paths"].items()
            for method, operation in methods.items()
            if isinstance(operation, dict) and "operationId" in operation
        }
        cases = self.fixture["exchanges"]
        self.assertEqual({case["operation"] for case in cases.values()}, OPERATIONS)
        for name, case in cases.items():
            with self.subTest(exchange=name):
                path, method, operation = operations[case["operation"]]
                pointer = f"#/paths/{path.replace('/', '~1')}/{method}"
                request = case["request"]
                self.assertEqual(request["method"], method.upper())
                pattern = re.sub(r"{(\w+)}", r"(?P<\1>[^/]+)", path)
                match = re.fullmatch(pattern, request["path"])
                self.assertIsNotNone(match)
                values = {
                    "path": match.groupdict(),
                    "query": request.get("query", {}),
                    "header": self.fixture["headers"],
                }
                seen = {location: set() for location in values}
                for index, parameter in enumerate(operation["parameters"]):
                    ref = parameter.get("$ref", f"{pointer}/parameters/{index}")
                    resolved = self.registry.resolver(BASE + OPENAPI).lookup(ref).contents
                    location, key = resolved["in"], resolved["name"]
                    if location in {"path", "header"} or resolved.get("required", False):
                        self.assertIn(key, values[location])
                    if key in values[location]:
                        self.schema(f"{ref}/schema").validate(values[location][key])
                        seen[location].add(key)
                for location, selected in values.items():
                    self.assertEqual(seen[location], set(selected))
                if operation.get("requestBody", {}).get("required", False):
                    self.assertIn("body", request)
                if "body" in request:
                    self.schema(f"{pointer}/requestBody{SCHEMA_SUFFIX}").validate(request["body"])

                status = str(case["status"])
                response = operation["responses"][status]
                ref = response.get("$ref", f"{pointer}/responses/{status}")
                if status == "204":
                    self.assertNotIn("response", case)
                else:
                    self.schema(ref + SCHEMA_SUFFIX).validate(case["response"])

    def test_negative_wire_shapes(self):
        schema = self.schema("#/components/schemas/LineChange")
        for invalid in (
            {"pieces": 4},
            {"expected_version": 0, "pieces": 4},
            {"expected_version": 1, "pieces": "4"},
            {"expected_version": 1, "pieces": 1.5},
            {"expected_version": 1, "pieces": 1_000_001},
            {"expected_version": 1, "pieces": 4, "unit": "KG"},
        ):
            self.assertFalse(schema.is_valid(invalid), invalid)
        self.assertFalse(self.schema("#/components/schemas/WhereUsed").is_valid(
            {"component": "CLIP", "mode": "paths", "items": [], "next_after": None},
        ))
        explosion = dict(self.fixture["exchanges"]["explode"]["response"], tree=None)
        self.assertFalse(self.schema("#/components/schemas/Explosion").is_valid(explosion))

    def test_exact_revision_and_quantity_evidence(self):
        exchanges = self.fixture["exchanges"]
        detail = exchanges["detail"]["response"]
        root = exchanges["explode"]["response"]
        self.assertEqual(root["root"]["identifier"], detail["identifier"])
        self.assertEqual(root["tree"][0]["revision"], detail["lines"][0]["revision"])
        self.assertEqual([entry["identifier"] for entry in detail["revisions"]],
                         ["MACHINE-A/A", "MACHINE-A/B"])
        screws = next(row for row in root["materials"] if row["sku"] == "SCREW-M8")
        self.assertEqual(screws["unit"], "EA")
        self.assertEqual(screws["quantity"], str(10 * (2 * 8 + 4 + 16)))
        path = exchanges["paths"]["response"]["items"][0]
        self.assertEqual(path["cursor"], ">".join(step["identifier"] for step in path["steps"]))
        self.assertEqual(path["quantity_per_top_level_piece"], str(2 * 8))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__, add_help=False)
    parser.add_argument("--owner-root", type=Path, required=True)
    args, unittest_args = parser.parse_known_args()
    ManufacturingBomStructureTest.owner_root = args.owner_root
    unittest.main(argv=[sys.argv[0], *unittest_args])
