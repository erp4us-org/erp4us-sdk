"""Verify an exported observer bundle and reject rehashed invalid fixtures."""

from hashlib import sha256
import json
from pathlib import Path
import shutil
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

from jsonschema import ValidationError

from article_reader import PROTOCOL_SUPPORT, SCHEMA_SUPPORT, SUBJECT

CONTRACTS = Path(__file__).resolve().parents[2] / "contracts"
sys.path.insert(0, str(CONTRACTS))
from verify_observer_bundle import (
    ARTICLE,
    INDEX,
    MANIFEST,
    MANIFEST_SCHEMA,
    OPENAPI,
    SAMPLE,
    verify_bundle,
)


class ObserverBundleTest(unittest.TestCase):
    def setUp(self):
        scratch = self.enterContext(TemporaryDirectory())
        self.root = Path(scratch) / "bundle"
        self.index = json.loads((CONTRACTS / INDEX).read_bytes())
        for name in (INDEX, *self.index["files"]):
            target = self.root / name
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(CONTRACTS / name, target)
        self.enterContext(patch("socket.socket", side_effect=AssertionError("Unexpected socket")))
        self.enterContext(patch("socket.getaddrinfo", side_effect=AssertionError("Unexpected DNS")))

    def rewrite(self, name, raw):
        """Update an inventory hash so tests reach validation beyond integrity checks."""
        (self.root / name).write_bytes(raw)
        self.index["files"][name] = sha256(raw).hexdigest()
        (self.root / INDEX).write_text(json.dumps(self.index), encoding="utf-8")

    def rewrite_json(self, name, document):
        self.rewrite(name, json.dumps(document).encode())

    def test_exported_inventory_and_runtime_declarations(self):
        digest = sha256((CONTRACTS / INDEX).read_bytes()).hexdigest()
        self.assertEqual(verify_bundle(self.root, digest), digest)
        manifest = json.loads((self.root / MANIFEST).read_bytes())
        self.assertEqual(manifest["capabilities"], [])
        self.assertEqual(manifest["dependencies"], {})
        self.assertEqual(manifest["health"], {"live": "/health/live", "ready": "/health/ready"})
        entry, = manifest["messaging"]
        self.assertEqual(entry["direction"], "consume")
        self.assertEqual(entry["layer"], "business")
        self.assertEqual(entry["transport"], "jetstream")
        self.assertEqual(entry["delivery"], "at-least-once")
        self.assertEqual(entry["protocolSupport"], f"={PROTOCOL_SUPPORT}")
        self.assertEqual(entry["schemaSupport"], f"={SCHEMA_SUPPORT}")
        sample = json.loads((self.root / SAMPLE).read_bytes())
        tenant = sample["envelope"]["tenantId"]
        self.assertEqual(entry["subject"].replace("{tenantId}", tenant), sample["subject"])
        self.assertIsNotNone(SUBJECT.fullmatch(sample["subject"]))

    def test_missing_and_linked_files_are_rejected(self):
        (self.root / ARTICLE).unlink()
        with self.assertRaisesRegex(ValueError, "Missing file"):
            verify_bundle(self.root)
        (self.root / ARTICLE).symlink_to(CONTRACTS / ARTICLE)
        with self.assertRaisesRegex(ValueError, "non-regular bundle path"):
            verify_bundle(self.root)

    def test_raw_tamper_and_rehashed_tamper(self):
        digest = verify_bundle(self.root)
        raw = (self.root / MANIFEST).read_bytes() + b"\n"
        (self.root / MANIFEST).write_bytes(raw)
        with self.assertRaisesRegex(ValueError, "SHA-256 mismatch"):
            verify_bundle(self.root)
        self.rewrite(MANIFEST, raw)
        with self.assertRaisesRegex(ValueError, "reviewed digest"):
            verify_bundle(self.root, digest)
        for name in (MANIFEST_SCHEMA, ARTICLE):
            with self.subTest(name=name):
                self.rewrite(name, (CONTRACTS / name).read_bytes() + b"\n")
                with self.assertRaisesRegex(ValueError, f"Backend byte parity mismatch: {name}"):
                    verify_bundle(self.root)
                self.rewrite(name, (CONTRACTS / name).read_bytes())

    def test_manifest_validation_uses_backend_schema(self):
        manifest = json.loads((self.root / MANIFEST).read_bytes())
        del manifest["publisher"]
        self.rewrite_json(MANIFEST, manifest)
        with self.assertRaisesRegex(ValidationError, "'publisher' is a required property"):
            verify_bundle(self.root)

    def test_manifest_reference_rejections(self):
        manifest = json.loads((self.root / MANIFEST).read_bytes())
        for reference, error in (
            ("missing.json", "not in the bundle"),
            ("../../../outside.json", "escapes bundle root"),
            ("https://example.invalid/health.json", "Non-local"),
            ("//example.invalid/health.json", "Non-local"),
            ("/health.json", "Non-local"),
            ("%2e%2e/health.json", "Non-local"),
        ):
            with self.subTest(reference=reference):
                manifest["openapi"] = reference
                self.rewrite_json(MANIFEST, manifest)
                with self.assertRaisesRegex(ValueError, error):
                    verify_bundle(self.root)

    def test_transitive_article_reference_rejections(self):
        article = json.loads((self.root / ARTICLE).read_bytes())
        for reference, error in (
            ("nats-envelope-v1.json#/$defs/missing", "Unresolved"),
            ("../../outside.json", "escapes bundle root"),
            ("file:///outside.json", "Non-local"),
        ):
            with self.subTest(reference=reference):
                article["properties"]["payload"]["properties"]["articleId"]["$ref"] = reference
                self.rewrite_json(ARTICLE, article)
                with self.assertRaisesRegex(ValueError, error):
                    verify_bundle(self.root)

    def test_openapi_references_and_health_mismatches_are_rejected(self):
        openapi = json.loads((self.root / OPENAPI).read_bytes())
        responses = openapi["paths"]["/health/ready"]["get"]["responses"]
        responses["503"] = {"$ref": "https://example.invalid/response"}
        self.rewrite_json(OPENAPI, openapi)
        with self.assertRaisesRegex(ValueError, "inline definitions"):
            verify_bundle(self.root)
        del responses["503"]
        self.rewrite_json(OPENAPI, openapi)
        with self.assertRaisesRegex(ValueError, "Unexpected health status codes"):
            verify_bundle(self.root)


if __name__ == "__main__":
    unittest.main()
