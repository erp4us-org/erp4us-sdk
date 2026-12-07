"""Verify synthetic Article catalog exchanges against the pinned Master Data contract."""

import argparse
import json
import sys
import unittest
from pathlib import Path
from uuid import UUID

import yaml
from jsonschema import Draft202012Validator, FormatChecker
from referencing import Registry, Resource
from referencing.jsonschema import DRAFT202012

from pinned_owner import verified_blobs

FIXTURE = Path(__file__).resolve().parents[2] / "contracts/examples/article-catalog.json"
OWNER_REVISION = "26ceefa8b4737e98f85460d075726a2fb4912149"
OPENAPI = "contracts/openapi/master-data-v1.yaml"
SEED = "services/master-data/src/novamotion-articles-v1.json"
OWNER_SHA256 = {
    OPENAPI: "3b103629eb79265450888b5866f8642af9a8e10077dcb1539ade545e9c493585",
    SEED: "f3358aaeeb499b7a4f02e59036c41d34073ae88f687d4b82f2dbd8d1c2ede92b",
    "contracts/schemas/article-page-v1.json":
        "8c616e624e9ddc348b12586b8aa0e1a4245897c4e0291092ee7452af1a6d28a3",
    "contracts/schemas/article-name-matches-v1.json":
        "593fe64be892b45037c079aa181c685fa63a4a177325638b5bd5012348baa9bc",
    "contracts/schemas/register-article-v1.json":
        "ead71084a8cf906f405bcb1d12b60419b0474f49623a88d23a4901d863ad4732",
    "contracts/schemas/article-v1.json":
        "695c4b80aa328ff4726225775c4e064168dba2aa51c5962e2cf92a0e1b10fecb",
}
BASE = "https://example.invalid/"
LIST = "/v1/articles"
DETAIL = "/v1/articles/{id}"


class ArticleCatalogFixtureTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        blobs = verified_blobs(cls.owner_root, OWNER_REVISION, OWNER_SHA256)
        cls.fixture = json.loads(FIXTURE.read_bytes())
        cls.seed = json.loads(blobs.pop(SEED))
        cls.spec = yaml.safe_load(blobs.pop(OPENAPI))
        cls.registry = Registry().with_resources(
            (BASE + path, Resource.from_contents(json.loads(raw))) for path, raw in blobs.items()
        ).with_resource(BASE + OPENAPI, DRAFT202012.create_resource(cls.spec))
        parameters = cls.spec["paths"][LIST]["get"]["parameters"]
        cls.query = {parameter["name"]: parameter for parameter in parameters}

    def validator(self, pointer):
        # Start inside the OpenAPI blob so both local and relative owner refs resolve offline.
        return Draft202012Validator(
            {"$ref": f"{BASE}{OPENAPI}#{pointer}"},
            registry=self.registry,
            format_checker=FormatChecker(),
        )

    def operation_pointer(self, path):
        return f"/paths/{path.replace('/', '~1')}/get"

    def response_validator(self, path, exchange):
        status = str(exchange["status"])
        pointer = f"{self.operation_pointer(path)}/responses/{status}"
        response = self.spec["paths"][path]["get"]["responses"][status]
        if "$ref" in response:
            pointer = response["$ref"].removeprefix("#")
        media = exchange["contentType"].replace("/", "~1").replace("+", "%2B")
        return self.validator(f"{pointer}/content/{media}/schema")

    def query_validator(self, name):
        index = list(self.query).index(name)
        return self.validator(f"{self.operation_pointer(LIST)}/parameters/{index}/schema")

    def test_scoped_read_requests_and_owner_query_bounds(self):
        self.assertEqual((self.fixture["method"], self.fixture["path"]), ("GET", LIST))
        self.assertEqual(set(self.query), {"sku_prefix", "name", "limit", "after"})
        self.assertEqual(self.query["limit"]["schema"]["default"], 25)
        self.assertEqual(self.spec["paths"][LIST]["get"]["operationId"], "listArticles")
        self.assertEqual(self.spec["paths"][DETAIL]["get"]["operationId"], "getArticle")
        headers = self.fixture["headers"]
        self.assertEqual(headers, {
            "X-Erp4us-Tenant": self.seed["scope"]["tenant"],
            "X-Erp4us-Organization": self.seed["scope"]["organization"],
        })
        for path in (LIST, DETAIL):
            names = set()
            for entry in self.spec["paths"][path]["parameters"]:
                pointer = entry["$ref"].removeprefix("#")
                parameter = self.spec["components"]["parameters"][pointer.rsplit("/", 1)[-1]]
                self.assertEqual(parameter["in"], "header")
                self.assertTrue(parameter["required"])
                name = parameter["name"]
                validator = self.validator(f"{pointer}/schema")
                validator.validate(headers[name])
                self.assertNotEqual(UUID(headers[name]).int, 0)
                self.assertFalse(validator.is_valid("not-a-uuid"))
                names.add(name)
            self.assertEqual(names, set(headers))

        for case in self.fixture["pages"].values():
            for name, value in case["query"].items():
                self.assertEqual(self.query[name]["in"], "query")
                self.query_validator(name).validate(value)
        for name, bad in (("limit", 0), ("limit", 51), ("sku_prefix", "nm"), ("after", ""),
                          ("name", " ")):
            with self.subTest(parameter=name, value=bad):
                self.assertFalse(self.query_validator(name).is_valid(bad))
        for limit in (1, 50):
            self.query_validator("limit").validate(limit)

    def test_seeded_pages_cursor_filters_and_unavailable(self):
        pages = self.fixture["pages"]
        self.assertEqual(set(pages), {
            "first", "next", "exact", "empty", "wrongPrefix", "unavailable",
        })
        for name, case in pages.items():
            with self.subTest(case=name):
                if name == "unavailable":
                    self.assertEqual((case["status"], case["contentType"]),
                                     (503, "application/problem+json"))
                    self.assertEqual(case["query"], pages["empty"]["query"])
                    self.assertEqual(case["body"], {
                        "status": 503, "detail": "Persistence unavailable",
                    })
                else:
                    self.assertEqual((case["status"], case["contentType"]), (200, "application/json"))
                    query = case["query"]
                    matches = sorted(
                        ({**row, "revision": 1} for row in self.seed["articles"]
                         if row["sku"].startswith(query.get("sku_prefix", ""))
                         and row["name"] == query.get("name", row["name"])
                         and row["sku"] > query.get("after", "")),
                        key=lambda row: row["sku"],
                    )
                    limit = query.get("limit", 25)
                    items = matches[:limit]
                    self.assertEqual(case["body"], {
                        "items": items,
                        "next_after": items[-1]["sku"] if len(matches) > limit else None,
                    })
                self.response_validator(LIST, case).validate(case["body"])

        first = pages["first"]
        self.assertIsInstance(first["body"]["next_after"], str)
        self.assertEqual(pages["next"]["query"], {
            **first["query"], "after": first["body"]["next_after"],
        })
        self.assertTrue(pages["next"]["body"]["items"])
        self.assertIsNone(pages["next"]["body"]["next_after"])
        exact = pages["exact"]
        self.assertEqual(exact["body"], {"items": first["body"]["items"][1:2], "next_after": None})
        self.assertEqual(pages["empty"]["query"], {**exact["query"], "name": "base frame assembly"})
        self.assertEqual(pages["wrongPrefix"]["query"], {**exact["query"], "sku_prefix": "NM-2"})
        for name in ("empty", "wrongPrefix"):
            self.assertEqual(pages[name]["body"], {"items": [], "next_after": None})
        page_validator = self.response_validator(LIST, first)
        for invalid in ({"items": []}, {"items": [], "next_after": "NM-1100"},
                        pages["unavailable"]["body"]):
            self.assertFalse(page_validator.is_valid(invalid))
        self.assertFalse(self.response_validator(LIST, pages["unavailable"]).is_valid(
            pages["empty"]["body"],
        ))

    def test_list_identity_opens_existing_scoped_detail(self):
        row, = self.fixture["pages"]["exact"]["body"]["items"]
        detail = self.fixture["detail"]
        self.assertEqual((detail["status"], detail["contentType"]), (200, "application/json"))
        self.assertEqual(detail["path"], DETAIL.replace("{id}", row["id"]))
        self.validator(f"{self.operation_pointer(DETAIL)}/parameters/0/schema").validate(row["id"])
        self.response_validator(DETAIL, detail).validate(detail["body"])
        self.assertEqual(detail["body"], {
            **row, "schema_version": 1, "created_at": self.seed["created_at"],
            "tenant_id": self.seed["scope"]["tenant"],
            "organization_id": self.seed["scope"]["organization"],
            "created_by": self.seed["scope"]["actor"],
        })


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__, add_help=False)
    parser.add_argument("--owner-root", type=Path, required=True)
    args, unittest_args = parser.parse_known_args()
    ArticleCatalogFixtureTest.owner_root = args.owner_root
    unittest.main(argv=[sys.argv[0], *unittest_args])
