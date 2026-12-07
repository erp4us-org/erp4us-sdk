"""Verify the synthetic restart exchanges against Diagnostics' pinned OpenAPI."""

import argparse
from copy import deepcopy
import json
from pathlib import Path
import unittest

import yaml
from jsonschema import Draft202012Validator, FormatChecker
from referencing import Registry
from referencing.jsonschema import DRAFT202012

from pinned_owner import verified_blobs

FIXTURE = Path(__file__).resolve().parents[2] / "contracts/examples/service-restart-preview.json"
OWNER_REVISION = "49e501b426ec3da8ec6fb10c2880eee34583045d"
SPEC = "contracts/openapi/diagnostics-restart-preview-v1.yaml"
SPEC_SHA256 = "f6b78633b81f4c8f7afed39adcdac0ece4f146a52ebb34bd568b69d9cacfbeea"
BASE = "https://example.invalid/" + SPEC
PREVIEW = "/v1/admin/service-restarts:preview"
EXECUTE = "/v1/admin/service-restarts:execute"
JSON_SCHEMA = "/content/application~1json/schema"


class ServiceRestartPreviewTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        blob = verified_blobs(cls.owner_root, OWNER_REVISION, {SPEC: SPEC_SHA256})[SPEC]
        cls.spec = yaml.safe_load(blob)
        cls.registry = Registry().with_resource(BASE, DRAFT202012.create_resource(cls.spec))
        cls.fixture = json.loads(FIXTURE.read_bytes())

    def validator(self, pointer):
        return Draft202012Validator(
            {"$ref": f"{BASE}#{pointer}" + JSON_SCHEMA},
            registry=self.registry,
            format_checker=FormatChecker(),
        )

    def request_validator(self, path):
        return self.validator(f"/paths/{path.replace('/', '~1')}/post/requestBody")

    def response(self, path, status):
        response = self.spec["paths"][path]["post"]["responses"][str(status)]
        if "$ref" in response:
            return self.spec["components"]["responses"][response["$ref"].rsplit("/", 1)[1]]
        return response

    def response_validator(self, path, status):
        response = self.spec["paths"][path]["post"]["responses"][str(status)]
        pointer = response.get("$ref", f"#/paths/{path.replace('/', '~1')}/post/responses/{status}")
        return self.validator(pointer.removeprefix("#"))

    def test_owner_exposes_only_the_scoped_preview_and_confirmation(self):
        self.assertEqual(self.spec["security"], [{"AccessToken": []}])
        self.assertIn("platform.service.restart", self.spec["info"]["description"])
        self.assertEqual(set(self.spec["paths"]), {PREVIEW, EXECUTE})
        for path, operation_id in (
            (PREVIEW, "previewServiceRestart"),
            (EXECUTE, "executeServiceRestart"),
        ):
            with self.subTest(path=path):
                self.assertEqual(set(self.spec["paths"][path]), {"post"})
                operation = self.spec["paths"][path]["post"]
                self.assertEqual(operation["operationId"], operation_id)
                self.assertTrue(operation["requestBody"]["required"])
                self.assertNotIn("parameters", operation)

    def test_exact_target_and_explicit_confirmation(self):
        target = self.fixture["target"]
        preview = self.fixture["preview"]
        confirmation = self.fixture["confirmation"]
        target_schema = self.request_validator(PREVIEW)
        preview_schema = self.response_validator(PREVIEW, 200)
        confirm_schema = self.request_validator(EXECUTE)
        target_schema.validate(target)
        preview_schema.validate(preview)
        self.assertEqual(preview["target"], target)
        self.assertEqual(confirmation, {
            "preview_id": preview["preview_id"],
            "target": target,
            "confirm_restart": True,
        })
        confirm_schema.validate(confirmation)
        self.assertFalse(confirm_schema.is_valid({**confirmation, "confirm_restart": False}))
        self.assertFalse(confirm_schema.is_valid({
            "preview_id": preview["preview_id"], "target": target,
        }))
        for field in ("actor_id", "snapshot"):
            self.assertFalse(confirm_schema.is_valid({**confirmation, field: preview["preview_id"]}))
        for selector in ("tenant_id", "organization_id"):
            self.assertFalse(target_schema.is_valid({**target, selector: target["deployment_id"]}))
        self.assertFalse(target_schema.is_valid({**target, "service_id": "inventory"}))

        alternate = deepcopy(preview)
        alternate["snapshot"]["state"] = "exited"
        preview_schema.validate(alternate)
        alternate["snapshot"]["state"] = "unknown"
        self.assertFalse(preview_schema.is_valid(alternate))

    def test_terminal_response_shapes_and_replay_examples(self):
        outcomes = self.fixture["outcomes"]
        for name, exchange in outcomes.items():
            with self.subTest(name=name):
                status, body = exchange["status"], exchange["body"]
                if name == "unauthenticated":
                    response = self.response(EXECUTE, status)
                    self.assertNotIn("content", response)
                    self.assertEqual(
                        response["headers"]["WWW-Authenticate"]["schema"], {"const": "Bearer"},
                    )
                    self.assertIsNone(body)
                elif name == "permission_denied":
                    # The 403 description distinguishes this empty body from target_denied JSON.
                    self.assertIn("empty body", self.response(EXECUTE, status)["description"])
                    self.assertIsNone(body)
                else:
                    self.response_validator(EXECUTE, status).validate(body)

        preview_failures = (
            "invalid_request", "target_denied", "host_unavailable", "owner_unavailable", "uncertain",
        )
        for name in preview_failures:
            exchange = outcomes[name]
            self.response_validator(PREVIEW, exchange["status"]).validate(exchange["body"])
        self.assertEqual(outcomes["unknown_preview"], outcomes["expired_preview"])
        self.assertEqual(outcomes["unknown_preview"], outcomes["other_actor"])
        self.assertEqual(outcomes["verified"], outcomes["verified_replay"])
        self.assertEqual(outcomes["uncertain"], outcomes["uncertain_replay"])
        self.assertNotEqual(outcomes["uncertain"], outcomes["host_unavailable"])
        recovery = outcomes["uncertain"]["body"]
        schema = self.response_validator(EXECUTE, 503)
        self.assertFalse(schema.is_valid({**recovery, "state": "restarted"}))
        self.assertFalse(schema.is_valid({**recovery, "reason": "unknown"}))
        self.assertFalse(schema.is_valid({**recovery, "host_output": "synthetic-canary"}))


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--owner-root", required=True, type=Path)
    args, unittest_args = parser.parse_known_args()
    ServiceRestartPreviewTest.owner_root = args.owner_root
    unittest.main(argv=[__file__, *unittest_args])
