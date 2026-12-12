"""Use the independent NATS reader with the candidate Inventory code catalog."""

import json

from article_reader import RejectedMessage, read_envelope

TENANT = "ddcae139-c1e8-47d2-8b48-349cb6f30ce5"
ORGANIZATION = "25445340-07de-4036-87dc-ff164604dcd2"
SERVICE_ACTOR = "93a267e8-11df-4273-881d-53fe3296d491"
ROUTE = ("business", "inventory", "event", "notification", "raised")


def outcome(validator, subject, headers, body):
    encoded = json.dumps(body, separators=(",", ":")).encode()
    if len(encoded) > 7168:
        return "bodyTooLarge"
    try:
        decoded = read_envelope(
            subject, list(headers.items()), encoded, route=ROUTE,
            protocol_support="1.0.0", schema_support="1.0.0",
        )
    except RejectedMessage as error:
        if error.outcome in ("unsupportedProtocol", "unsupportedSchema"):
            return error.outcome
        return "invalidWire"

    if not validator.is_valid(decoded):
        return "invalidWire"
    payload = decoded["payload"]
    entity = payload["entity"]
    parameters = payload["parameters"]
    if not (
        payload["code"] == "inventory.material-shortage"
        and payload["category"] == "business-alert"
        and payload["severity"] == "warning"
        and entity["kind"] == "material-plan" and len(entity["ids"]) == 3
        and len(parameters) == 1 and parameters[0]["name"] == "uncovered-materials"
        and type(parameters[0]["value"]) is int and parameters[0]["value"] > 0
    ):
        return "invalidWire"
    if (decoded["tenantId"], decoded["organizationId"]) != (TENANT, ORGANIZATION):
        return "scopeDenied"
    if decoded["sourceService"] != "erp4us.inventory" or decoded["actor"]["id"] != SERVICE_ACTOR:
        return "producerDenied"
    message = decoded["messageId"]
    correlation = decoded["correlationId"]
    cause = decoded.get("causationId")
    if (cause is None and correlation != message) or (
        cause is not None and message in (cause, correlation)
    ):
        return "invalidCorrelation"
    return "accepted"


def check_notifications(examples, validator):
    cases = json.loads((examples / "scoped-notification-v1-cases.json").read_text())
    base = json.loads((examples / cases["base"]).read_text())
    for case in cases["cases"]:
        body = {**base["envelope"], **case.get("envelope", {})}
        body["payload"] = {**body["payload"], **case.get("payload", {})}
        actual = outcome(
            validator, case.get("subject", base["subject"]),
            {**base["headers"], **case.get("headers", {})}, body,
        )
        assert actual == case["expected"], (case["name"], actual)
