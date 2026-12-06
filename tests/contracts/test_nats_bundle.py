"""Exercise the bundle verifier without a network or broker."""

import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

SDK = Path(__file__).resolve().parents[2]
MANIFEST = Path("contracts/nats-envelope-bundle-v1.json")
ENVELOPE = Path("contracts/schemas/nats-envelope-v1.json")
ARTICLE = Path("contracts/examples/nats/article-registered-v1.json")
VERIFIER = Path("contracts/verify_nats_bundle.py")


class BundleTest(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        for path in (MANIFEST, ENVELOPE, ARTICLE, VERIFIER,
                     Path("contracts/schemas/nats-article-registered-v1.json")):
            destination = self.root / path
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(SDK / path, destination)

    def run_verifier(self, *args):
        return subprocess.run(
            [sys.executable, "-B", self.root / VERIFIER, *args],
            capture_output=True, text=True, timeout=10,
        )

    def assert_rejected(self, message, *args):
        result = self.run_verifier(*args)
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn(message, result.stderr)

    def test_bundle_and_identical_vendored_copy(self):
        copy = self.root / "vendored.json"
        shutil.copyfile(self.root / ENVELOPE, copy)
        result = self.run_verifier("--vendored-envelope", copy)
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_vendored_byte_drift(self):
        copy = self.root / "vendored.json"
        copy.write_bytes((self.root / ENVELOPE).read_bytes() + b"\n")
        self.assert_rejected("SHA-256 mismatch", "--vendored-envelope", copy)

    def test_rejects_former_envelope_authority(self):
        path = self.root / MANIFEST
        manifest = json.loads(path.read_text())
        manifest["envelope"]["currentAuthority"] = "erp4us-org/erp4us"
        path.write_text(json.dumps(manifest))
        self.assert_rejected("Invalid NATS envelope metadata")

    def test_missing_and_changed_bundle_files(self):
        envelope = self.root / ENVELOPE
        envelope.unlink()
        self.assert_rejected("No such file")
        shutil.copyfile(SDK / ENVELOPE, envelope)
        article = self.root / ARTICLE
        article.write_bytes(article.read_bytes() + b"\n")
        self.assert_rejected("SHA-256 mismatch")

    def test_unsupported_version_and_floating_provenance(self):
        path = self.root / MANIFEST
        manifest = json.loads(path.read_text())
        manifest["manifestVersion"] = "2"
        path.write_text(json.dumps(manifest))
        self.assert_rejected("Unsupported NATS bundle manifest version")
        manifest["manifestVersion"] = "1"
        manifest["articleCompatibilityFixtures"]["upstreamRevision"] = "main"
        path.write_text(json.dumps(manifest))
        self.assert_rejected("Invalid Article fixture provenance")

    def test_duplicate_manifest_member(self):
        path = self.root / MANIFEST
        path.write_text('{"manifestVersion":"2",' + path.read_text().lstrip()[1:])
        self.assert_rejected("Duplicate manifest member: manifestVersion")


if __name__ == "__main__":
    unittest.main()
