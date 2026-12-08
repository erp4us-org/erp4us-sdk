"""Verify synthetic BOM exchanges against the pinned Manufacturing v1 OpenAPI."""

import argparse
from copy import deepcopy
import json
from pathlib import Path
import sys
import unittest

import yaml
from jsonschema import Draft202012Validator, FormatChecker
from referencing import Registry
from referencing.jsonschema import DRAFT202012

from pinned_owner import verified_blobs

FIXTURE = Path(__file__).resolve().parents[2] / "contracts/examples/manufacturing-bom-revision.json"
OWNER_REVISION = "8a0b421a786b5fbae61402ad72ebb86bb2874b57"
OPENAPI = "contracts/openapi/manufacturing-v1.yaml"
ARTICLE = "contracts/schemas/register-article-v1.json"
OWNER_SHA256 = {
    OPENAPI: "778c135b565c5ac53bedf2cb4214cb11cc57e018fc168948fe83710431d61424",
    ARTICLE: "ead71084a8cf906f405bcb1d12b60419b0474f49623a88d23a4901d863ad4732",
}
BASE = "https://example.invalid/"
CREATE = "/v1/manufacturing/bom-revisions"
READ = f"{CREATE}/{{sku}}/{{revision}}"
PREVIEW = "/v1/manufacturing/requirements:preview"


def operation_pointer(route, method):
    return f"#/paths/{route.replace('/', '~1')}/{method}"


class ManufacturingBomRevisionTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        blobs = verified_blobs(cls.owner_root, OWNER_REVISION, OWNER_SHA256)
        cls.fixture = json.loads(FIXTURE.read_bytes())
        cls.spec = yaml.safe_load(blobs[OPENAPI])
        cls.registry = Registry().with_resources(
            (BASE + path, DRAFT202012.create_resource(document))
            for path, document in ((OPENAPI, cls.spec), (ARTICLE, json.loads(blobs[ARTICLE])))
        )

    def schema(self, pointer, suffix="/content/application~1json/schema"):
        return Draft202012Validator(
            {"$ref": f"{BASE}{OPENAPI}{pointer}{suffix}"},
            registry=self.registry,
            format_checker=FormatChecker(),
        )

    def test_exact_required_scope_and_path_selectors(self):
        for route, method, operation_id in (
            (CREATE, "post", "createBomRevision"),
            (READ, "get", "getBomRevision"),
            (PREVIEW, "post", "previewGrossRequirements"),
        ):
            operation = self.spec["paths"][route][method]
            self.assertEqual(operation["operationId"], operation_id)
            selectors = {"header": set(), "path": set()}
            for index, parameter in enumerate(operation["parameters"]):
                pointer = parameter.get("$ref", f"{operation_pointer(route, method)}/parameters/{index}")
                parameter = self.registry.resolver(BASE + OPENAPI).lookup(pointer).contents
                location, name = parameter["in"], parameter["name"]
                self.assertTrue(parameter["required"])
                selectors[location].add(name)
                schema = self.schema(pointer, "/schema")
                if location == "header":
                    schema.validate(self.fixture["headers"][name])
                    self.assertFalse(schema.is_valid("not-a-uuid"))
                else:
                    for exchange in self.fixture["revisions"]:
                        schema.validate(exchange["select"][name])
                    self.assertFalse(schema.is_valid(".."))
            self.assertEqual(selectors["header"], {"X-Erp4us-Tenant", "X-Erp4us-Organization"})
            self.assertEqual(selectors["header"], set(self.fixture["headers"]))
            self.assertEqual(selectors["path"], {"sku", "revision"} if method == "get" else set())
            if method == "post":
                self.assertTrue(operation["requestBody"]["required"])

    def test_created_and_read_definitions_preserve_article_identity_and_pins(self):
        create = self.schema(f"{operation_pointer(CREATE, 'post')}/requestBody")
        created = self.spec["paths"][CREATE]["post"]["responses"]["201"]["$ref"]
        read = self.spec["paths"][READ]["get"]["responses"]["200"]["$ref"]
        articles = {}
        saved_pins = set()
        for exchange in self.fixture["revisions"]:
            request, selector, saved = (exchange[key] for key in ("create", "select", "saved"))
            create.validate(request)
            self.schema(created).validate(saved)
            self.schema(read).validate(saved)
            self.assertEqual(selector, {field: saved[field] for field in ("sku", "revision")})
            self.assertEqual(selector, {field: request[field] for field in ("sku", "revision")})
            for sent, returned in zip(request["components"], saved["components"], strict=True):
                self.assertEqual(
                    dict(sent, revision=sent.get("revision")),
                    {field: returned[field] for field in ("sku", "revision", "pieces")},
                )
                if returned["revision"] is not None:
                    self.assertIn((returned["sku"], returned["revision"]), saved_pins)
            for article in [saved, *saved["components"]]:
                identity = (article["article_id"], article["name"])
                self.assertEqual(articles.setdefault(article["sku"], identity), identity)
            pin = (saved["sku"], saved["revision"])
            self.assertNotIn(pin, saved_pins)
            saved_pins.add(pin)
        self.assertEqual(len({article_id for article_id, _ in articles.values()}), len(articles))

        invalid = deepcopy(self.fixture["revisions"][0]["saved"])
        del invalid["components"][0]["revision"]
        self.assertFalse(self.schema(read).is_valid(invalid))
        invalid["components"][0].update(revision=None, article_id="FIELD-CLIP")
        self.assertFalse(self.schema(read).is_valid(invalid))

    def test_pinned_gross_quantities_are_strings_and_keep_the_leaf_explicit(self):
        operation = operation_pointer(PREVIEW, "post")
        request = self.schema(f"{operation}/requestBody")
        response = self.schema(f"{operation}/responses/200")
        authored = {
            (saved["sku"], saved["revision"]): saved
            for saved in (exchange["saved"] for exchange in self.fixture["revisions"])
        }
        for exchange, (revision, total) in zip(
            self.fixture["previews"], (("A", "24"), ("B", "12")), strict=True,
        ):
            demand, gross = exchange["request"], exchange["response"]
            request.validate(demand)
            response.validate(gross)
            self.assertEqual(demand, {field: gross[field] for field in ("sku", "revision", "pieces")})
            self.assertEqual(demand, {"sku": "FIELD-KIT", "revision": revision, "pieces": "3"})
            bom = authored[demand["sku"], demand["revision"]]
            component, = bom["components"]
            node, = gross["tree"]
            for field in ("sku", "revision", "name"):
                self.assertEqual(node[field], component[field])
            self.assertEqual(int(node["pieces"]), int(demand["pieces"]) * component["pieces"])
            material = {"sku": "FIELD-CLIP", "name": "Clip", "pieces": total, "unit": "EA"}
            self.assertEqual(gross["materials"], [material])
            leaf = {field: material[field] for field in ("sku", "name", "pieces")}
            leaf.update(revision=None, children=[])
            expected_tree = [leaf] if revision == "B" else [{
                "sku": "FIELD-TRAY", "name": "Tray Assembly", "revision": "A", "pieces": "6",
                "children": [leaf],
            }]
            self.assertEqual(gross["tree"], expected_tree)
            if node["revision"] is not None:
                nested_component, = authored[node["sku"], node["revision"]]["components"]
                self.assertEqual((nested_component["sku"], nested_component["revision"]), (leaf["sku"], None))
                self.assertEqual(int(total), int(node["pieces"]) * nested_component["pieces"])
            invalid = deepcopy(gross)
            invalid["materials"][0]["pieces"] = int(total)
            self.assertFalse(response.is_valid(invalid))

    def test_request_ranges_reject_fabricated_formats_without_resolving_unknown_pins(self):
        create = self.schema(f"{operation_pointer(CREATE, 'post')}/requestBody")
        request = self.fixture["revisions"][1]["create"]
        component = dict(request["components"][0], revision="UNKNOWN")
        # A syntactically valid pin is only resolved by the scoped owner.
        for pieces in (1, 1_000_000):
            create.validate(dict(request, components=[dict(component, pieces=pieces)]))
        for pieces in (0, -1, 1_000_001, 1.5, "2", "2 EA", None, True):
            with self.subTest(component_pieces=pieces):
                self.assertFalse(create.is_valid(dict(request, components=[dict(component, pieces=pieces)])))
        self.assertFalse(create.is_valid(dict(request, components=[dict(component, unit="EA")])))

        preview = self.schema(f"{operation_pointer(PREVIEW, 'post')}/requestBody")
        demand = self.fixture["previews"][0]["request"]
        for pieces in ("1", "1000"):
            preview.validate(dict(demand, revision="UNKNOWN", pieces=pieces))
        for pieces in (3, "03", "1.5", "0", "1001", "3 EA", None):
            with self.subTest(demand_pieces=pieces):
                self.assertFalse(preview.is_valid(dict(demand, pieces=pieces)))
        for field in ("sku", "revision", "pieces"):
            missing = dict(demand)
            del missing[field]
            self.assertFalse(preview.is_valid(missing))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__, add_help=False)
    parser.add_argument("--owner-root", type=Path, required=True)
    args, unittest_args = parser.parse_known_args()
    ManufacturingBomRevisionTest.owner_root = args.owner_root
    unittest.main(argv=[sys.argv[0], *unittest_args])
