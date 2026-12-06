"""Offline conformance for synthetic config messages and separately trusted inputs."""

import json
import unittest
from pathlib import Path

from article_reader import RejectedMessage, read_envelope

CASES = (
    Path(__file__).resolve().parents[2]
    / "contracts/examples/nats/config-authorization-cases.json"
)


def authorized(base, subject, headers, body, trusted):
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
            raise
        raise RejectedMessage("invalidWire") from error

    if changed:
        revision = envelope["payload"].get("revision")
        if type(revision) is not int or not 1 <= revision <= 2**63 - 1:
            raise RejectedMessage("invalidWire")
    elif not isinstance(envelope["payload"].get("key"), str):
        raise RejectedMessage("invalidWire")

    grant = trusted.get("grant")
    if (
        not trusted.get("principal")
        or not grant
        or trusted["principal"] != grant["principal"]
        or subject != grant["subject"]
        or envelope.get("organizationId") != grant.get("organizationId")
    ):
        raise RejectedMessage("forbidden")
    return envelope


def hint_decision(revision, current):
    if current is None or revision > current:
        return "reconcile"
    if revision < current:
        return "stale"
    return "alreadyCurrent"


def wire_case(fixture, case):
    base = fixture[case["base"]]
    envelope = {**base["envelope"], **case.get("envelope", {})}
    if "payloadJson" in case:
        del envelope["payload"]
        body = json.dumps(envelope)[:-1] + ',"payload":' + case["payloadJson"] + "}"
    else:
        body = json.dumps(envelope)
    return (
        case["base"], case.get("subject", base["subject"]),
        {**base["headers"], **case.get("headers", {})}, body.encode("utf-8"),
        {**base["trusted"], **case.get("trusted", {})},
    )


def scope_of(envelope):
    return envelope.get("tenantId"), envelope.get("organizationId")


class Reader:
    def __init__(self, confirmed=()):
        self.confirmed = dict(confirmed)

    def on_notification(self, message, get):
        try:
            envelope = authorized(*message)
        except RejectedMessage as error:
            return error.outcome
        scope = scope_of(envelope)
        current = self.confirmed.get(scope)
        decision = hint_decision(envelope["payload"]["revision"], current[0] if current else None)
        if decision != "reconcile":
            return decision
        return self.reconcile(scope, get)

    def reconcile(self, scope, get):
        result = get(scope)
        if result is None:
            return "unavailable"
        result_scope, snapshot = result
        if result_scope != scope:
            return "wrongSnapshotScope"
        revision, value = snapshot
        if type(revision) is not int or not 1 <= revision <= 2**63 - 1 or not isinstance(value, str):
            return "invalidSnapshot"
        current = self.confirmed.get(scope)
        if current:
            current_revision, current_value = current
            if revision < current_revision:
                return "olderSnapshot"
            if revision == current_revision:
                return "unchanged" if value == current_value else "conflict"
        self.confirmed[scope] = snapshot
        return "applied"


class ConfigAuthorizationTest(unittest.TestCase):
    def test_shared_cases(self):
        fixture = json.loads(CASES.read_text(encoding="utf-8"))
        for case in fixture["cases"]:
            with self.subTest(case=case["name"]):
                base, subject, headers, body, trusted = wire_case(fixture, case)
                try:
                    envelope = authorized(base, subject, headers, body, trusted)
                except RejectedMessage as error:
                    outcome = error.outcome
                else:
                    outcome = "read"
                    if base == "changed":
                        outcome = hint_decision(
                            envelope["payload"]["revision"], trusted.get("snapshotRevision"),
                        )
                self.assertEqual(outcome, case["expected"])

    def test_shared_snapshot_reconciliation(self):
        fixture = json.loads(CASES.read_text(encoding="utf-8"))
        cases = {case["name"]: case for case in fixture["cases"]}
        primary = fixture["changed"]["envelope"]
        other = cases["valid foreign organization is outside the grant"]["envelope"]
        scopes = {"primary": scope_of(primary), "other": scope_of({**primary, **other})}
        steps = json.loads(CASES.with_name("config-reconciliation-steps.json").read_text(
            encoding="utf-8",
        ))
        reader = Reader()
        for step in steps:
            with self.subTest(step=step["name"]):
                if step.get("restart"):
                    checkpoint = json.dumps(list(reader.confirmed.items()))
                    reader = Reader((tuple(scope), snapshot) for scope, snapshot in json.loads(checkpoint))
                alias = step.get("scope", "primary")
                queries = []

                def get(scope):
                    queries.append(scope)
                    if step.get("snapshot") is None:
                        return None
                    return scopes[step.get("snapshotScope", alias)], step["snapshot"]

                if "notification" in step:
                    outcome = reader.on_notification(wire_case(fixture, cases[step["notification"]]), get)
                else:
                    outcome = reader.reconcile(scopes[alias], get)
                self.assertEqual(queries, [scopes[alias]] if "snapshot" in step else [])
                self.assertEqual(outcome, step["expected"])
                self.assertEqual(
                    reader.confirmed,
                    {scopes[alias]: snapshot for alias, snapshot in step["confirmed"].items()},
                )


if __name__ == "__main__":
    unittest.main()
