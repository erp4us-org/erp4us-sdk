"""Exercise the standalone offline check using the reviewed synthetic Registry scope."""

from copy import deepcopy
import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

OBSERVER = Path(__file__).resolve().parents[2] / "examples/article-observer"
sys.path.insert(0, str(OBSERVER))
from verify_grant_plan import CONTRACTS, HandoffError, verify_grant_plan
from verify_observer_bundle import MANIFEST

# Public synthetic IDs used by the pinned Registry rehearsal.
SCOPE = {
    "tenant": "ddcae139-c1e8-47d2-8b48-349cb6f30ce5",
    "organization": "3e793fb5-75a7-45f6-8f66-45a58fcec674",
}
PUBLISHER = "synthetic:sdk-publisher"
STREAM = "ERP4US_BUSINESS_EVENTS_V1"
DURABLE = "article-observer-2038bbdd0fd274a9c7c4d30346aaa9fb5a591df7"


class ObserverGrantPlanTest(unittest.TestCase):
    def setUp(self):
        manifest = json.loads((CONTRACTS / MANIFEST).read_bytes())
        consumer = f"{STREAM}.{DURABLE}"
        self.record = {
            "revision": "df7da511-0d1b-43f5-b2b9-7bf08a123be6",
            "phase": "active",
            "observedState": "unknown",
            "publisherId": PUBLISHER,
            "manifest": manifest,
            "bundleSha256": "2a1d0ad7b8ab85dd26e00d6f8123eedf2fedf7f39501bc9f2298a64be491e65f",
            "grantPlan": {
                "tenantId": SCOPE["tenant"],
                "organizationId": SCOPE["organization"],
                "stream": STREAM,
                "durable": DURABLE,
                "filterSubject": f"v1.business.{SCOPE['tenant']}.master-data.event.article.registered.v1",
                "publish": [
                    f"$JS.API.CONSUMER.INFO.{consumer}",
                    f"$JS.API.CONSUMER.MSG.NEXT.{consumer}",
                    f"$JS.ACK.{consumer}.>",
                ],
                "subscribe": ["_INBOX.article-observer.>"],
            },
        }

    def verify(self, record, **scope):
        return verify_grant_plan(record, CONTRACTS, publisher=PUBLISHER, **(SCOPE | scope))

    def test_historical_fixture_verifies_without_network_or_runtime_settings(self):
        with patch("socket.socket", side_effect=AssertionError("Unexpected socket")), \
             patch("socket.getaddrinfo", side_effect=AssertionError("Unexpected DNS")):
            self.assertIsNone(self.verify(self.record))

    def test_rejects_intact_plan_for_other_tenant_or_same_tenant_other_organization(self):
        for key, value, diagnostic in (
            ("tenant", "a260610d-ebcf-4bb7-b871-9d221ace30a8", "tenantId"),
            ("organization", "8af68084-19d6-4e31-8203-f9f4708b9bee", "organizationId"),
            ("tenant", SCOPE["tenant"].upper(), "canonical UUID"),
        ):
            with self.subTest(key=key, expected=value), self.assertRaisesRegex(HandoffError, diagnostic):
                self.verify(self.record, **{key: value})

    def test_rejects_unreviewed_provenance_and_non_active_intent(self):
        for change, diagnostic in (
            ({"manifest": {**self.record["manifest"], "version": "0.2.0"}}, "manifest"),
            ({"bundleSha256": "0" * 64}, "bundleSha256"),
            ({"publisherId": "synthetic:other"}, "publisherId"),
            ({"phase": "inactive"}, "phase"),
            ({"observedState": "running"}, "observedState"),
            ({"credentials": None}, "unsupported fields"),
        ):
            with self.subTest(change=change), self.assertRaisesRegex(HandoffError, diagnostic):
                self.verify(self.record | change)

    def test_rejects_plan_widening_retargeting_and_unsupported_fields(self):
        for change, diagnostic in (
            ({"stream": "OTHER"}, "stream"),
            ({"durable": "article-observer-other"}, "durable"),
            ({"filterSubject": "v1.business.*.master-data.event.article.registered.v1"}, "filterSubject"),
            ({"publish": ["$JS.API.>"]}, "publish"),
            ({"subscribe": ["_INBOX.>"]}, "subscribe"),
            ({"deny": []}, "unsupported fields"),
        ):
            record = self.record | {"grantPlan": self.record["grantPlan"] | change}
            with self.subTest(change=change), self.assertRaisesRegex(HandoffError, diagnostic):
                self.verify(record)
        record = deepcopy(self.record)
        del record["grantPlan"]["subscribe"]
        with self.assertRaisesRegex(HandoffError, "missing or unsupported fields"):
            self.verify(record)

    def test_cli_rejects_blocked_mixed_and_ambiguous_records(self):
        with TemporaryDirectory() as directory:
            record = Path(directory) / "record.json"
            command = [
                sys.executable, "-B", str(OBSERVER / "verify_grant_plan.py"), str(record),
                "--publisher", PUBLISHER, "--tenant", SCOPE["tenant"], "--organization",
                SCOPE["organization"],
            ]
            raw = json.dumps(self.record)
            record.write_text(raw, encoding="utf-8")
            result = subprocess.run(command, cwd=directory, capture_output=True, text=True, timeout=10)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("Historical #281 synthetic fixture only", result.stdout)
            self.assertIn("External runtime access remains blocked", result.stdout)
            self.assertIn("including cached copies", result.stdout)
            self.assertNotIn("ARTICLE_", result.stdout)
            self.assertNotIn(DURABLE, result.stdout)
            self.assertNotIn("$JS.API", result.stdout)

            mixed = self.record | {"runtimeBlocker": "organization_isolation_unavailable"}
            blocked = {key: value for key, value in mixed.items() if key != "grantPlan"}
            duplicate = raw.replace('"subscribe":', '"subscribe": ["_INBOX.>"], "subscribe":')
            for name, contents, diagnostic in (
                ("current response", json.dumps(blocked), "contains a runtime blocker"),
                ("cached plan merged into blocked response", json.dumps(mixed), "contains a runtime blocker"),
                ("null blocker", json.dumps(mixed | {"runtimeBlocker": None}), "contains a runtime blocker"),
                ("duplicate member", duplicate, "unambiguous JSON"),
            ):
                with self.subTest(name=name):
                    record.write_text(contents, encoding="utf-8")
                    result = subprocess.run(command, cwd=directory, capture_output=True, text=True, timeout=10)
                    self.assertEqual(result.returncode, 1)
                    self.assertEqual(result.stdout, "")
                    self.assertIn(diagnostic, result.stderr)
                    self.assertNotIn("_INBOX", result.stderr)


if __name__ == "__main__":
    unittest.main()
