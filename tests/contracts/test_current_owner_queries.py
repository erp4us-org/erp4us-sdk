"""Verify the synthetic SDK query exchanges against current pinned owner schemas."""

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

OWNER = "caeac7e205d9995e9ab44654e4de652f9b8eba4c"
EXAMPLES = Path(__file__).resolve().parents[2] / "contracts/examples"
BASE = "https://example.invalid/"
PROCUREMENT = "contracts/openapi/procurement-v1.yaml"
MASTER_DATA = "contracts/openapi/master-data-v1.yaml"
OWNER_SHA256 = {
    PROCUREMENT: "bcc80c46cfbe27eb399a791021518c42010309446f777538860874a2baa77f5f",
    MASTER_DATA: "19e4bbf40d02cd87a7c4d8c22b344bcc4742ebd5e9fc4222880dea5631e4974a",
}


class CurrentOwnerQueryTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        blobs = verified_blobs(cls.owner_root, OWNER, OWNER_SHA256)
        cls.specs = {path: yaml.safe_load(raw) for path, raw in blobs.items()}
        cls.registry = Registry().with_resources(
            (BASE + path, DRAFT202012.create_resource(spec)) for path, spec in cls.specs.items()
        )

    def validate(self, spec, pointer, value):
        Draft202012Validator(
            {"$ref": f"{BASE}{spec}{pointer}"},
            registry=self.registry,
            format_checker=FormatChecker(),
        ).validate(value)

    def check_fixture(self, filename, spec):
        fixture = json.loads((EXAMPLES / filename).read_bytes())
        self.assertEqual(fixture["owner_revision"], OWNER)
        routes = self.specs[spec]["paths"]
        operations = {
            entry["get"]["operationId"]: path for path, entry in routes.items() if "get" in entry
        }
        resolver = self.registry.resolver(BASE + spec)
        for name, exchange in fixture["exchanges"].items():
            with self.subTest(exchange=name):
                path = operations[exchange["operation"]]
                pointer = f"#/paths/{path.replace('/', '~1')}"
                request = exchange["request"]
                self.assertEqual(request["method"], "GET")
                match = re.fullmatch(re.sub(r"{(\w+)}", r"(?P<\1>[^/]+)", path), request["path"])
                self.assertIsNotNone(match)
                selectors = match.groupdict()
                if spec == MASTER_DATA:
                    selectors["revision"] = int(selectors["revision"])
                selected = {
                    "path": selectors,
                    "query": request.get("query", {}),
                    "header": fixture["headers"],
                }
                seen = {location: set() for location in selected}
                route = routes[path]
                for block, definition in ((pointer, route), (pointer + "/get", route["get"])):
                    for index, parameter in enumerate(definition.get("parameters", [])):
                        ref = parameter.get("$ref", f"{block}/parameters/{index}")
                        resolved = resolver.lookup(ref).contents
                        location, key = resolved["in"], resolved["name"]
                        if resolved.get("required"):
                            self.assertIn(key, selected[location])
                        if key in selected[location]:
                            value = selected[location][key]
                            if "content" in resolved:
                                self.assertLessEqual(len(value.encode()), 8192)
                                self.validate(spec, ref + "/content/application~1json/schema", json.loads(value))
                            else:
                                self.validate(spec, ref + "/schema", value)
                            seen[location].add(key)
                self.assertEqual(seen, {location: set(values) for location, values in selected.items()})
                response = route["get"]["responses"]["200"]
                ref = response.get("$ref", pointer + "/get/responses/200")
                self.validate(spec, ref + "/content/application~1json/schema", exchange["response"])
        return fixture["exchanges"]

    def test_purchase_directory_issued_batch_and_receipt_reads(self):
        cases = self.check_fixture("procurement-purchase-reads-v1.json", PROCUREMENT)
        first = cases["directory"]
        next_page = cases["directory_next"]
        self.assertEqual(next_page["request"]["query"], {
            **first["request"]["query"], "after": first["response"]["next_cursor"],
        })
        self.assertIsNone(first["response"]["items"][0]["purchase_order_number"])
        self.assertIsNone(next_page["response"]["next_cursor"])
        self.assertEqual(next_page["response"]["items"][0]["order"], cases["batch"]["response"]["purchase_orders"][0])

    def test_class_facets(self):
        cases = self.check_fixture("article-classification-facets-v1.json", MASTER_DATA)
        facets = cases["facets"]["response"]
        for item in facets["attributes"]:
            self.assertEqual(item["recorded"] + item["unknown"], facets["articles"])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--owner-root", type=Path, required=True)
    args, unittest_args = parser.parse_known_args()
    CurrentOwnerQueryTest.owner_root = args.owner_root
    unittest.main(argv=[sys.argv[0], *unittest_args])
