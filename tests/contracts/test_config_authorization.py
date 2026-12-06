"""Offline conformance for synthetic config messages and separately trusted inputs."""

import json
import unittest
from pathlib import Path

from article_reader import RejectedMessage, read_envelope

CASES = (
    Path(__file__).resolve().parents[2]
    / "contracts/examples/nats/config-authorization-cases.json"
)


def decision(base, subject, headers, body, trusted):
    changed = base == "changed"
    route = (
        ("config", "messaging-test", "event", "settings", "changed")
        if changed
        else ("config", "messaging-test", "query", "settings", "get")
    )
    try:
        envelope = read_envelope(
            subject, [(name, value) for name, value in headers.items() if value is not None],
            body, route=route,
            protocol_support="1.0.0", schema_support="1.0.0", jetstream=changed,
            payload_fields=("revision",) if changed else ("key",),
        )
    except RejectedMessage as error:
        if error.outcome in ("unsupportedProtocol", "unsupportedSchema"):
            return error.outcome
        return "invalidWire"

    if changed:
        revision = envelope["payload"].get("revision")
        if type(revision) is not int or not 1 <= revision <= 2**63 - 1:
            return "invalidWire"
    elif not isinstance(envelope["payload"].get("key"), str):
        return "invalidWire"

    grant = trusted.get("grant")
    if (
        not trusted.get("principal")
        or not grant
        or trusted["principal"] != grant["principal"]
        or subject != grant["subject"]
        or envelope.get("organizationId") != grant.get("organizationId")
    ):
        return "forbidden"
    if not changed:
        return "read"

    current = trusted.get("snapshotRevision")
    if current is None or revision > current:
        return "reconcile"
    if revision < current:
        return "stale"
    return "alreadyCurrent"


class ConfigAuthorizationTest(unittest.TestCase):
    def test_shared_cases(self):
        fixture = json.loads(CASES.read_text(encoding="utf-8"))
        for case in fixture["cases"]:
            with self.subTest(case=case["name"]):
                base = fixture[case["base"]]
                envelope = {**base["envelope"], **case.get("envelope", {})}
                if "payloadJson" in case:
                    del envelope["payload"]
                    body = json.dumps(envelope)[:-1] + ',"payload":' + case["payloadJson"] + "}"
                else:
                    body = json.dumps(envelope)
                self.assertEqual(
                    decision(
                        case["base"], case.get("subject", base["subject"]),
                        {**base["headers"], **case.get("headers", {})}, body.encode("utf-8"),
                        {**base["trusted"], **case.get("trusted", {})},
                    ),
                    case["expected"],
                )


if __name__ == "__main__":
    unittest.main()
