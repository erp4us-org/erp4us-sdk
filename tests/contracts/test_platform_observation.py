"""Verify SDK reader fixtures against the Backend contracts used in Platform #11."""

import argparse
from copy import deepcopy
import json
from pathlib import Path
import re
import unittest

import yaml
from jsonschema import Draft202012Validator, FormatChecker
from referencing import Registry
from referencing.jsonschema import DRAFT202012

from pinned_owner import verified_blobs

FIXTURE = Path(__file__).resolve().parents[2] / "contracts/examples/platform-observation.json"
OWNER_REVISION = "1c05ca999d63525412cbae7235f829e21c14c5ac"
HEALTH_SPEC = "contracts/openapi/diagnostics-v1.yaml"
PREVIEW_SPEC = "contracts/openapi/diagnostics-runtime-preview-v1.yaml"
OWNER_SHA256 = {
    HEALTH_SPEC: "fc70bbd7e2e4f44dc8c2920722071adf10abd8b606c4e4065cc36b38dea50677",
    PREVIEW_SPEC: "8d2ccc48d2793af9aa0ff3d5297c58e82d025883dfd73cac9654e633c23bcab4",
}
BASE = "https://example.invalid/"
HEALTH = "/v1/admin/application-health"
RUNTIME = "/v1/admin/runtime"
LOGS = "/v1/admin/diagnostic-logs"


class PlatformObservationTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        blobs = verified_blobs(cls.owner_root, OWNER_REVISION, OWNER_SHA256)
        cls.fixture = json.loads(FIXTURE.read_bytes())
        cls.specs = {path: yaml.safe_load(blob) for path, blob in blobs.items()}
        cls.registry = Registry().with_resources(
            (BASE + path, DRAFT202012.create_resource(spec)) for path, spec in cls.specs.items()
        )

    def response_validator(self, path):
        spec = HEALTH_SPEC if path == HEALTH else PREVIEW_SPEC
        pointer = path.replace("/", "~1")
        return Draft202012Validator(
            {"$ref": f"{BASE}{spec}#/paths/{pointer}/get/responses/200/content/application~1json/schema"},
            registry=self.registry,
            format_checker=FormatChecker(),
        )

    def test_owner_declares_separate_platform_reads_and_bodyless_denials(self):
        permissions = self.fixture["permissions"]
        self.assertEqual(set(permissions), {HEALTH, RUNTIME, LOGS})
        self.assertEqual(len(set(permissions.values())), 3)
        for path, statuses in (
            (HEALTH, {"401", "403", "503"}),
            (RUNTIME, {"400", "401", "403", "503"}),
            (LOGS, {"400", "401", "403", "410", "503"}),
        ):
            with self.subTest(path=path):
                spec = self.specs[HEALTH_SPEC if path == HEALTH else PREVIEW_SPEC]
                self.assertEqual(spec["security"], [{"AccessToken": []}])
                operation = spec["paths"][path]["get"]
                grant, = re.findall(r"^Requires (?:exactly |a )?(platform\.[\w.]+)", operation["description"])
                self.assertEqual(permissions[path], grant)
                self.assertEqual(set(operation["responses"]), statuses | {"200"})
                for status in statuses:
                    self.assertNotIn("content", operation["responses"][status])
                if path != HEALTH:
                    self.assertEqual(operation["responses"]["200"]["headers"]["Cache-Control"],
                                     {"$ref": "#/components/headers/NoStore"})
        self.assertEqual(self.specs[PREVIEW_SPEC]["components"]["headers"]["NoStore"]["schema"],
                         {"const": "no-store"})

    def test_application_health_and_runtime_evidence_are_distinct(self):
        health = self.fixture["health"]
        self.response_validator(HEALTH).validate(health)
        self.assertEqual(health["jetstream"], {
            "stream": None, "consumer": None,
            "pipeline_consumers": {"inventory_sales": None, "procurement_material_plans": None},
        })
        self.assertEqual(health["article_relay_heartbeat"]["state"], "stale")
        self.assertEqual(health["application_checks"][1]["readiness"], "unreachable")

        fresh, stale, unavailable = self.fixture["runtime"]
        validator = self.response_validator(RUNTIME)
        for body in (fresh, stale, unavailable):
            validator.validate(body)
        self.assertEqual([body["state"] for body in (fresh, stale, unavailable)],
                         ["fresh", "stale", "unavailable"])
        self.assertEqual(fresh["services"], {
            "master-data": "present_running", "manufacturing": "present_exited", "article-relay": "absent",
        })
        self.assertEqual(fresh["expires_at_unix_ms"] - fresh["observed_at_unix_ms"], 30_000)
        unknown = deepcopy(fresh)
        unknown["services"]["manufacturing"] = "paused"
        self.assertFalse(validator.is_valid(unknown))
        for body in (stale, unavailable):
            self.assertFalse(validator.is_valid({**body, "services": fresh["services"]}))
        self.assertFalse(validator.is_valid(health))

    def test_log_pages_and_redaction_shape(self):
        operation = self.specs[PREVIEW_SPEC]["paths"][LOGS]["get"]
        parameters = {parameter["name"]: parameter["schema"] for parameter in operation["parameters"]}
        self.assertEqual(set(parameters), {"limit", "cursor"})
        limit = Draft202012Validator(parameters["limit"])
        self.assertTrue(limit.is_valid(100))
        for invalid in (0, 101):
            self.assertFalse(limit.is_valid(invalid))
        available, unavailable = self.fixture["logs"]
        validator = self.response_validator(LOGS)
        for body in (available, unavailable):
            validator.validate(body)
        self.assertEqual(unavailable, {"state": "unavailable", "page": None})
        page = available["page"]
        self.assertTrue(page["gap_before"])
        self.assertEqual(len(page["records"]), 2)
        too_many = {**page, "records": [page["records"][0]] * 101}
        self.assertFalse(validator.is_valid({**available, "page": too_many}))
        for field in ("raw_message", "access_token"):
            with self.subTest(field=field):
                leaked = deepcopy(available)
                leaked["page"]["records"][0][field] = "synthetic-leak-canary"
                self.assertFalse(validator.is_valid(leaked))
        self.assertFalse(validator.is_valid({**unavailable, "page": page}))


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--owner-root", required=True, type=Path)
    args, unittest_args = parser.parse_known_args()
    PlatformObservationTest.owner_root = args.owner_root
    unittest.main(argv=[__file__, *unittest_args])
