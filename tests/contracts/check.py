"""Validate copied wire fixtures without importing business services."""
import json
from copy import deepcopy
from pathlib import Path

from jsonschema import Draft202012Validator, FormatChecker
from referencing import Registry, Resource
from scoped_notification import check_notifications
from wp1_business_values import check_values
from wp1_proposed_half_up import check_proposed_half_up

root = Path(__file__).resolve().parents[2] / "contracts"
schemas = {}
for path in sorted((root / "schemas").glob("*.json")):
    data = json.loads(path.read_text())
    Draft202012Validator.check_schema(data)
    schemas[path] = data
registry = Registry().with_resources(
    (path.as_uri(), Resource.from_contents(data)) for path, data in schemas.items()
)


def validator(reference):
    # Resolve from a sibling directory as an owner contract would in its vendored bundle.
    consumer = (root / "openapi/contract-probe.json").as_uri()
    schema = {
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "$ref": f"../schemas/{reference}",
    }
    return Draft202012Validator(
        {"$ref": consumer},
        registry=registry.with_resource(consumer, Resource.from_contents(schema)),
        format_checker=FormatChecker(),
    )


def check_version_metadata(subject, headers, body, name):
    assert subject == body["messageType"], name
    parts = subject.split(".")
    assert parts[0] == "v" + body["protocolVersion"].split(".")[0], name
    assert parts[-1] == "v" + body["schemaVersion"].split(".")[0], name
    for field, header in (
        ("protocolVersion", "erp4us-protocol-version"),
        ("schemaVersion", "erp4us-schema-version"),
        ("serviceVersion", "erp4us-service-version"),
    ):
        values = [
            value for key, value in headers.items()
            if key.lower() == header and value is not None
        ]
        assert values == [body[field]], (name, header)


check_notifications(root / "examples/nats", validator("nats-scoped-notification-v1.json"))
sample = json.loads((root / "examples/nats/article-registered-v1.json").read_text())
body = sample["envelope"]
headers = sample["headers"]
envelope = validator("nats-envelope-v1.json")
article = validator("nats-article-registered-v1.json")
envelope.validate(body)
article.validate(body)
check_version_metadata(sample["subject"], headers, body, "Article v1 example")
for field, header in (
    ("messageId", "Message-Id"),
    ("correlationId", "Correlation-Id"),
    ("sourceService", "Source"),
    ("tenantId", "Tenant-Id"),
    ("organizationId", "Organization-Id"),
):
    assert headers["Erp4us-" + header] == body[field]
assert headers["Nats-Msg-Id"] == body["messageId"]
assert headers["Content-Type"] == "application/json"
for field, invalid in (
    ("messageId", "00000000-0000-0000-0000-000000000000"),
    ("protocolVersion", "01.0.0"),
    ("messageType", "invalid"),
    ("timestamp", "not-a-date"),
):
    assert not envelope.is_valid({**body, field: invalid}), field
bad = deepcopy(body)
del bad["payload"]["articleId"]
assert not article.is_valid(bad)
assert not article.is_valid({**body, "schemaVersion": "2.0.0"})

# A schema only sees the JSON envelope, not NATS metadata or consumer version bounds.
compatibility = json.loads(
    (root / "examples/nats/article-registered-envelope-compatibility.json").read_text()
)
assert compatibility["base"] == "article-registered-v1.json"
assert compatibility["cases"]
for case in compatibility["cases"]:
    candidate = {**body, **case.get("envelope", {})}
    for field in case.get("removeEnvelopeFields", ()):
        del candidate[field]
    # Schema validation sees the object after parsing, not duplicate JSON members.
    outcome = case["expected"]["outcome"]
    error_paths = [list(error.path) for error in envelope.iter_errors(candidate)]
    assert error_paths == case.get("schemaErrorPaths", []), case["name"]
    if outcome in ("accepted", "unsupportedProtocol", "unsupportedSchema"):
        subject = case.get("subject", sample["subject"])
        candidate_headers = {**headers, **case.get("headers", {})}
        check_version_metadata(subject, candidate_headers, candidate, case["name"])

print("SDK envelope and Article compatibility fixture checks passed")
check_values(validator)
check_proposed_half_up(validator)
