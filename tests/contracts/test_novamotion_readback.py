"""Verify offline NovaMotion readbacks against the exact owner GET responses."""

import argparse
import json
from pathlib import Path
import sys
import unittest
from uuid import UUID, uuid5

import yaml
from jsonschema import Draft202012Validator, FormatChecker
from referencing import Registry
from referencing.jsonschema import DRAFT202012

from pinned_owner import verified_blobs

FIXTURE = Path(__file__).resolve().parents[2] / "contracts/examples/novamotion-readback-v1.json"
OWNER_REVISION = "9f5b2d998fab0195d781b595b658fe0c8d885f8e"
SCENARIO = "tests/integration/fixtures/novamotion/v1/scenario.json"
RELEASE = "contracts/examples/manufacturing/novamotion-frame-release-v1.json"
OWNER_SHA256 = {
    "contracts/openapi/sales-v1.yaml":
        "2379968c3283ec31bf24493ba4c812c18c4423470f31bf998e7b3545b89d1b9d",
    "contracts/openapi/procurement-v1.yaml":
        "0776b41db32665921b1212c364081f9f62e39d693426f625440c0757218e1ce5",
    "contracts/openapi/manufacturing-v1.yaml":
        "3444d93fa2a6921fbf81cbc5e6e870a4309930185e4d05579750b4d225d5fb5e",
    "contracts/schemas/partner-profile-v1.json":
        "f66f4183291afc57c2f560e6b0942bb065906e54f6b2ffe9aa9c4e13cb99e6a8",
    SCENARIO: "ac25176b54dfa80e46a38b672ec13d82ee92d24abc3597807c50d4f2dbce4adb",
    RELEASE: "840bc5dc42366c8fbc714e510b89cedb6f22c1e8ecbf83320fe0979be3794c3e",
}
BASE = "https://example.invalid/"
READS = {
    "sales_order": ("sales", "/v1/sales/orders/{id}"),
    "expected_supply": ("procurement",
                        "/v1/procurement/proposals/by-plan/{plan_id}/purchase-orders/expected-supply"),
    "run_release": ("manufacturing",
                    "/v1/manufacturing/orders/{order_id}/lines/{line_id}/production-runs/{sku}/{revision}/release"),
}


class NovaMotionReadbackTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        blobs = verified_blobs(cls.owner_root, OWNER_REVISION, OWNER_SHA256)
        cls.fixture = json.loads(FIXTURE.read_bytes())
        cls.seed = json.loads(blobs.pop(SCENARIO))
        cls.release_example = json.loads(blobs.pop(RELEASE))["release"]
        cls.specs = {path: yaml.safe_load(raw) for path, raw in blobs.items()}
        cls.registry = Registry().with_resources(
            (BASE + path, DRAFT202012.create_resource(spec)) for path, spec in cls.specs.items()
        )

    def response_validator(self, member):
        owner, route = READS[member]
        spec_path = f"contracts/openapi/{owner}-v1.yaml"
        response = self.specs[spec_path]["paths"][route]["get"]["responses"]["200"]
        response_pointer = response.get("$ref", f"#/paths/{route.replace('/', '~1')}/get/responses/200")
        return Draft202012Validator(
            {"$ref": f"{BASE}{spec_path}{response_pointer}/content/application~1json/schema"},
            registry=self.registry,
            format_checker=FormatChecker(),
        )

    def test_owner_get_responses(self):
        for member in READS:
            with self.subTest(read=member):
                self.response_validator(member).validate(self.fixture[member])

        order = self.fixture["sales_order"]
        sales = self.response_validator("sales_order")
        for replacement in (
            {"pieces": 10},
            {"pieces": {"value": "10", "unit": "EA"}},
            {"unit_price": {"amount": "2490", "currency": "EUR",
                            "per": {"value": "1", "unit": "EA"}}},
        ):
            with self.subTest(replacement=replacement):
                line = {**order["line"], **replacement}
                self.assertFalse(sales.is_valid({**order, "line": line}))
        supply = self.fixture["expected_supply"]
        self.assertFalse(self.response_validator("expected_supply").is_valid(dict(supply, outstanding_pieces="0")))

    def test_versioned_source_facts(self):
        order = self.fixture["sales_order"]
        line, = self.fixture["expected_supply"]["lines"]
        release = self.fixture["run_release"]
        self.assertEqual(self.fixture["scenario_version"], self.seed["version"])
        self.assertEqual(UUID(order["id"]), uuid5(UUID(self.seed["id_namespace"]), "order"))
        self.assertEqual(order["customer"]["code"], self.seed["customer"])
        self.assertEqual({key: order["line"][key] for key in self.seed["product"]}, self.seed["product"])
        self.assertEqual(line["sku"], self.seed["delivery_risk"]["sku"])
        self.assertEqual(line["ordered_pieces"], self.seed["purchase_lines"][line["sku"]]["shortage"])
        self.assertEqual(line["delivery"]["confirmed_delivery_date"], self.seed["delivery_risk"]["confirmed_date"])
        for key in ("sku", "revision", "unit", "output_pieces", "inputs"):
            self.assertEqual(release[key], self.release_example[key])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__, add_help=False)
    parser.add_argument("--owner-root", type=Path, required=True)
    args, unittest_args = parser.parse_known_args()
    NovaMotionReadbackTest.owner_root = args.owner_root
    unittest.main(argv=[sys.argv[0], *unittest_args])
