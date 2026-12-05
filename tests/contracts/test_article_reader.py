"""Drive the Python reader with shared fixtures and transport-only mutations."""

import json
import unittest
from pathlib import Path

from article_reader import RejectedMessage, read_article

EXAMPLES = Path(__file__).resolve().parents[2] / "contracts/examples/nats"


def load(name):
    return json.loads((EXAMPLES / name).read_text(encoding="utf-8"))


class ArticleReaderTest(unittest.TestCase):
    def setUp(self):
        self.base = load("article-registered-v1.json")
        self.subject = self.base["subject"]
        self.headers = self.base["headers"]
        self.envelope = self.base["envelope"]

    def read(self, subject, headers, envelope):
        return read_article(subject, headers, json.dumps(envelope).encode("utf-8"))

    def assert_rejection(self, expected, *, subject=None, headers=None, envelope=None, body=None):
        if body is None:
            body = json.dumps(self.envelope if envelope is None else envelope).encode("utf-8")
        with self.assertRaises(RejectedMessage) as rejected:
            read_article(
                self.subject if subject is None else subject,
                list(self.headers.items()) if headers is None else headers,
                body,
            )
        actual = {"outcome": rejected.exception.outcome}
        if rejected.exception.header is not None:
            actual["name"] = rejected.exception.header
        self.assertEqual(actual, expected)

    def test_canonical_message(self):
        self.assertEqual(
            self.read(self.subject, list(self.headers.items()), self.envelope),
            self.envelope,
        )

    def test_shared_compatibility_vectors(self):
        vectors = load("article-registered-envelope-compatibility.json")
        self.assertEqual(vectors["base"], "article-registered-v1.json")
        self.assertTrue(vectors["cases"])
        for case in vectors["cases"]:
            with self.subTest(case=case["name"]):
                subject = case.get("subject", self.subject)
                envelope = {**self.envelope, **case.get("envelope", {})}
                for field in case.get("removeEnvelopeFields", ()):
                    del envelope[field]
                raw_headers = {**self.headers, **case.get("headers", {})}
                headers = [(key, value) for key, value in raw_headers.items() if value is not None]
                body = json.dumps(envelope)
                if prefix := case.get("prependEnvelopeMembers"):
                    body = json.dumps(prefix)[:-1] + "," + body[1:]
                    self.assertEqual(json.loads(body), envelope)
                body = body.encode("utf-8")
                expected = case["expected"]
                if expected["outcome"] == "accepted":
                    self.assertEqual(read_article(subject, headers, body), envelope)
                else:
                    self.assert_rejection(expected, subject=subject, headers=headers, body=body)

    def test_matching_patch_versions_outside_either_supported_range(self):
        for axis in ("Protocol", "Schema"):
            with self.subTest(axis=axis):
                header = f"Erp4us-{axis}-Version"
                headers = {**self.headers, header: "1.0.1"}
                self.assert_rejection(
                    {"outcome": f"unsupported{axis}"},
                    headers=list(headers.items()),
                    envelope={**self.envelope, f"{axis.lower()}Version": "1.0.1"},
                )

    def test_subject_matches_envelope_and_version_majors(self):
        wrong_scope = self.subject.replace(
            self.envelope["tenantId"], self.envelope["organizationId"]
        )
        wrong_protocol = self.subject.replace("v1.", "v2.", 1)
        wrong_schema = self.subject[:-1] + "2"
        for subject in (wrong_scope, wrong_protocol, wrong_schema):
            with self.subTest(subject=subject):
                self.assert_rejection(
                    {"outcome": "invalidEnvelope"},
                    subject=subject,
                    envelope={**self.envelope, "messageType": subject},
                )
        self.assert_rejection(
            {"outcome": "invalidEnvelope"},
            envelope={**self.envelope, "messageType": wrong_schema},
        )

    def test_missing_duplicate_unexpected_and_mismatched_metadata(self):
        content_type = "Content-Type"
        causation_id = "Erp4us-Causation-Id"
        tenant_id = "Erp4us-Tenant-Id"
        entries = list(self.headers.items())
        wrong_tenant = {**self.headers, tenant_id: self.envelope["organizationId"]}
        cases = (
            ("missing", content_type, [(k, v) for k, v in entries if k != content_type]),
            ("duplicate", content_type, [*entries, (content_type, self.headers[content_type])]),
            ("unexpected", causation_id, [*entries, (causation_id, self.envelope["messageId"])]),
            ("mismatched", tenant_id, list(wrong_tenant.items())),
        )
        for case, name, headers in cases:
            with self.subTest(case=case):
                self.assert_rejection(
                    {"outcome": "invalidHeader", "name": name}, headers=headers
                )

    def test_duplicate_actor_member_is_invalid_envelope(self):
        body = json.dumps(self.envelope).replace(
            '"kind": "user"', '"kind": "service", "kind": "user"', 1
        )
        self.assert_rejection({"outcome": "invalidEnvelope"}, body=body.encode("utf-8"))

    def test_duplicate_detection_does_not_apply_to_owner_payload(self):
        body = json.dumps(self.envelope).replace(
            '"payload": {', '"payload": {"tenantId": "first", "tenantId": "last", ', 1
        )
        decoded = read_article(self.subject, list(self.headers.items()), body.encode("utf-8"))
        self.assertEqual(decoded, json.loads(body))

    def test_invalid_json_and_non_object_body(self):
        for body in (b"{", b"[]", b"\xff"):
            with self.subTest(body=body):
                with self.assertRaisesRegex(RejectedMessage, "^invalidEnvelope$"):
                    read_article(self.subject, list(self.headers.items()), body)


if __name__ == "__main__":
    unittest.main()
