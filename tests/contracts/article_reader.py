"""Offline example: read a shared envelope without interpreting the owner payload."""

import json
import re
from collections import defaultdict
from pathlib import Path

from jsonschema import Draft202012Validator, FormatChecker

SCHEMA = json.loads(
    (Path(__file__).resolve().parents[2] / "contracts/schemas/nats-envelope-v1.json")
    .read_text(encoding="utf-8")
)
ENVELOPE = Draft202012Validator(SCHEMA, format_checker=FormatChecker())
SUBJECT = re.compile(SCHEMA["properties"]["messageType"]["pattern"])
UUID = re.compile(SCHEMA["$defs"]["id"]["pattern"])
RELEASE = re.compile(SCHEMA["$defs"]["version"]["pattern"])
MAX_U64 = "18446744073709551615"
NIL_UUID = "00000000-0000-0000-0000-000000000000"
PROTOCOL_SUPPORT = "1.0.0"
SCHEMA_SUPPORT = "1.0.0"

HEADER_FIELDS = {
    "Erp4us-Protocol-Version": "protocolVersion",
    "Erp4us-Schema-Version": "schemaVersion",
    "Erp4us-Service-Version": "serviceVersion",
    "Erp4us-Message-Id": "messageId",
    "Erp4us-Correlation-Id": "correlationId",
    "Erp4us-Causation-Id": "causationId",
    "Erp4us-Source": "sourceService",
    "Erp4us-Tenant-Id": "tenantId",
    "Erp4us-Organization-Id": "organizationId",
    "traceparent": "traceparent",
    "tracestate": "tracestate",
}


class RejectedMessage(ValueError):
    def __init__(self, outcome: str, header: str | None = None):
        super().__init__(outcome if header is None else f"{outcome}: {header}")
        self.outcome = outcome
        self.header = header


def fits_u64(digits: str) -> bool:
    return (len(digits), digits) <= (len(MAX_U64), MAX_U64)


def parse_envelope(body: bytes, *, payload_fields: tuple[str, ...] = ()) -> dict:
    duplicates = []

    def collect_members(pairs):
        obj = {}
        repeated = set()
        for key, value in pairs:
            if key in obj:
                repeated.add(key)
            obj[key] = value
        if repeated:
            duplicates.append((obj, repeated))
        return obj

    try:
        envelope = json.loads(body.decode("utf-8"), object_pairs_hook=collect_members)
    except (ValueError, RecursionError):
        raise RejectedMessage("invalidEnvelope") from None
    if not isinstance(envelope, dict):
        raise RejectedMessage("invalidEnvelope")

    # Rust's typed envelope and Actor reject repeated known members. The owner
    # payload is opaque unless the caller supplies its known fields.
    fields = SCHEMA["properties"]
    actor = envelope.get("actor")
    for obj, repeated in duplicates:
        if (obj is envelope and repeated.intersection(fields)) or (
            obj is actor and repeated.intersection(fields["actor"]["properties"])
        ) or (obj is envelope.get("payload") and repeated.intersection(payload_fields)):
            raise RejectedMessage("invalidEnvelope")
    return envelope


def read_article(subject: str, header_entries: list[tuple[str, str]], body: bytes) -> dict:
    return read_envelope(
        subject, header_entries, body,
        route=("business", "master-data", "event", "article", "registered"),
        protocol_support=PROTOCOL_SUPPORT, schema_support=SCHEMA_SUPPORT,
    )


def read_envelope(
    subject: str, header_entries: list[tuple[str, str]], body: bytes, *,
    route: tuple[str, str, str, str, str], protocol_support: str, schema_support: str,
    jetstream: bool = True, payload_fields: tuple[str, ...] = (),
) -> dict:
    """Return the shared envelope; leave payload values to the contract reader."""
    if not SUBJECT.fullmatch(subject):
        raise RejectedMessage("malformedSubject")
    protocol, layer, scope, domain, kind, resource, action, schema = subject.split(".")
    if not (
        fits_u64(protocol[1:])
        and fits_u64(schema[1:])
        and (scope == "system" or UUID.fullmatch(scope) and scope != NIL_UUID)
    ):
        raise RejectedMessage("malformedSubject")

    envelope = parse_envelope(body, payload_fields=payload_fields)
    for field in ("protocolVersion", "schemaVersion"):
        version = envelope.get(field)
        if not (
            isinstance(version, str)
            and RELEASE.fullmatch(version)
            and all(fits_u64(part) for part in version.split("."))
        ):
            raise RejectedMessage("malformedVersion")
    if not ENVELOPE.is_valid(envelope):
        raise RejectedMessage("invalidEnvelope")
    if envelope["protocolVersion"] != protocol_support:
        raise RejectedMessage("unsupportedProtocol")
    if envelope["schemaVersion"] != schema_support:
        raise RejectedMessage("unsupportedSchema")

    if (
        (layer, domain, kind, resource, action) != route
        or envelope["messageType"] != subject
        or envelope.get("tenantId") != (None if scope == "system" else scope)
        or protocol != "v" + envelope["protocolVersion"].split(".")[0]
        or schema != "v" + envelope["schemaVersion"].split(".")[0]
    ):
        raise RejectedMessage("invalidEnvelope")

    # Group only after receiving every entry, including repeats with the same spelling.
    headers = defaultdict(list)
    for name, value in header_entries:
        headers[name.lower()].append(value)

    expected = {name: envelope.get(field) for name, field in HEADER_FIELDS.items()}
    expected["Content-Type"] = "application/json"
    for name, value in expected.items():
        if headers[name.lower()] != ([] if value is None else [value]):
            raise RejectedMessage("invalidHeader", name)

    if not jetstream:
        return envelope

    message_id = envelope["messageId"]
    keys = headers["nats-msg-id"]
    if keys != [message_id]:
        replay = (
            re.fullmatch(rf"replay-([1-9][0-9]*)-{message_id}", keys[0])
            if len(keys) == 1
            else None
        )
        if not replay or not fits_u64(replay[1]):
            raise RejectedMessage("invalidHeader", "Nats-Msg-Id")
    return envelope
