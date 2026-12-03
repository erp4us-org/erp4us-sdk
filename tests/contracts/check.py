"""Validate copied wire fixtures without importing business services."""
import json
from copy import deepcopy
from pathlib import Path

from jsonschema import Draft202012Validator, FormatChecker
from referencing import Registry, Resource

root = Path(__file__).resolve().parents[2] / "contracts"
schemas = {}
for path in sorted((root / "schemas").glob("*.json")):
    data = json.loads(path.read_text())
    Draft202012Validator.check_schema(data)
    schemas[path] = data
registry = Registry().with_resources(
    (path.as_uri(), Resource.from_contents(data)) for path, data in schemas.items()
)


def validator(name):
    return Draft202012Validator(
        {"$ref": (root / "schemas" / name).as_uri()},
        registry=registry,
        format_checker=FormatChecker(),
    )


sample = json.loads((root / "examples/nats/article-registered-v1.json").read_text())
body = sample["envelope"]
headers = sample["headers"]
envelope = validator("nats-envelope-v1.json")
article = validator("nats-article-registered-v1.json")
envelope.validate(body)
article.validate(body)
assert sample["subject"] == body["messageType"]
assert sample["subject"].split(".")[0] == "v" + body["protocolVersion"].split(".")[0]
assert sample["subject"].split(".")[-1] == "v" + body["schemaVersion"].split(".")[0]
for field, header in (
    ("protocolVersion", "Protocol-Version"),
    ("schemaVersion", "Schema-Version"),
    ("serviceVersion", "Service-Version"),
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
print("SDK envelope and Article compatibility fixture checks passed")
