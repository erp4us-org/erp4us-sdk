"""Check a saved synthetic Registry registration offline for the Article observer."""

import argparse
from hashlib import sha256
from pathlib import Path
import sys
from uuid import UUID

from jsonschema import SchemaError, ValidationError

from observer_assignment import ARTICLE_SUBJECT, INBOX

CONTRACTS = Path(__file__).resolve().parents[2] / "contracts"
sys.path.insert(0, str(CONTRACTS))
from verify_observer_bundle import load_verified_bundle, read_document

# Bundle explicitly supported by the pinned Registry's registration response.
REVIEWED_DIGEST = "2a1d0ad7b8ab85dd26e00d6f8123eedf2fedf7f39501bc9f2298a64be491e65f"
STREAM = "ERP4US_BUSINESS_EVENTS_V1"
MAX_RECORD_BYTES = 64 * 1024


class HandoffError(ValueError):
    """A fixed diagnostic safe to report without input values."""


def canonical_uuid(value, diagnostic):
    if isinstance(value, str):
        try:
            parsed = UUID(value)
        except ValueError:
            pass
        else:
            if parsed.int and str(parsed) == value:
                return parsed
    raise HandoffError(diagnostic)


def require_exact_object(value, expected, label):
    if not isinstance(value, dict) or value.keys() != expected.keys():
        raise HandoffError(f"{label} has missing or unsupported fields")
    for key, expected_value in expected.items():
        if value[key] != expected_value:
            raise HandoffError(f"{label} differs in {key}")


def verify_grant_plan(record, bundle, *, publisher, tenant, organization):
    """Return the verified non-secret observer assignment for display."""
    scope_bytes = (
        canonical_uuid(tenant, "Expected tenant must be a non-nil canonical UUID").bytes
        + canonical_uuid(organization, "Expected organization must be a non-nil canonical UUID").bytes
    )
    if not publisher:
        raise HandoffError("Expected publisher is required")
    try:
        digest, manifest = load_verified_bundle(bundle, REVIEWED_DIGEST)
    except (OSError, ValueError, SchemaError, ValidationError, RecursionError):
        raise HandoffError("Local bundle failed verification against the reviewed digest") from None

    evidence = {
        "bundleSha256": digest,
        "manifest": manifest,
        "publisherId": publisher,
        "phase": "active",
        "observedState": "unknown",
    }
    if not isinstance(record, dict) or record.keys() != {*evidence, "revision", "grantPlan"}:
        raise HandoffError("Registry record has missing or unsupported fields")
    require_exact_object({key: record[key] for key in evidence}, evidence, "Registry record")
    canonical_uuid(record["revision"], "Registry revision must be a non-nil canonical UUID")

    subject = ARTICLE_SUBJECT.format(tenantId=tenant)
    if manifest["messaging"][0]["subject"] != ARTICLE_SUBJECT:
        raise HandoffError("Reviewed manifest subject differs from the observer route")
    durable = "article-observer-" + sha256(scope_bytes).hexdigest()[:40]
    consumer = f"{STREAM}.{durable}"
    require_exact_object(record["grantPlan"], {
        "tenantId": tenant,
        "organizationId": organization,
        "stream": STREAM,
        "durable": durable,
        "filterSubject": subject,
        "publish": [
            f"$JS.API.CONSUMER.INFO.{consumer}",
            f"$JS.API.CONSUMER.MSG.NEXT.{consumer}",
            f"$JS.ACK.{consumer}.>",
        ],
        "subscribe": [f"{INBOX}.>"],
    }, "Grant plan")
    return {
        "ARTICLE_TENANT_ID": tenant,
        "ARTICLE_ORGANIZATION_ID": organization,
        "ARTICLE_STREAM": STREAM,
        "ARTICLE_DURABLE": durable,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("record", type=Path, help="saved active Registry registration JSON")
    parser.add_argument("--bundle-root", type=Path, default=CONTRACTS)
    parser.add_argument("--publisher", required=True, help="independently reviewed publisher ID")
    parser.add_argument("--tenant", required=True, help="independently reviewed tenant UUID")
    parser.add_argument("--organization", required=True, help="independently reviewed organization UUID")
    args = parser.parse_args()
    try:
        with args.record.open("rb") as source:
            raw = source.read(MAX_RECORD_BYTES + 1)
        if len(raw) > MAX_RECORD_BYTES:
            raise ValueError("Oversized record")
        record = read_document(raw)
    except (OSError, ValueError, RecursionError):
        parser.exit(1, "Grant plan check failed: expected a readable, unambiguous JSON record\n")
    try:
        assignment = verify_grant_plan(
            record, args.bundle_root, publisher=args.publisher,
            tenant=args.tenant, organization=args.organization,
        )
    except HandoffError as error:
        parser.exit(1, f"Grant plan check failed: {error}\n")
    print("Proposed synthetic plan matches the reviewed observer assignment.")
    for key, value in assignment.items():
        print(f"  {key}: {value}")
    print("No authority to apply broker ACLs; the tenant subject does not isolate organizations.")


if __name__ == "__main__":
    main()
