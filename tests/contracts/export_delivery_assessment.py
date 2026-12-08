"""Export the SDK's test projection using the adjacent, pinned owner fixtures."""

import json

from test_purchase_delivery_assessment import (
    DEADLINE, OBSERVED, PurchaseDeliveryAssessment, lot, snapshot,
)


def project(result, cutoff):
    # Keep the owner outputs verbatim. The projection omits unrelated sales
    # references and keeps both copies of the purchase-line and scope identities.
    evidence = result["receipt_evidence"]
    receipt = None
    if evidence is not None:
        head = evidence["checkpoint"]
        receipt = {
            "scope": {key: head[key] for key in ("tenant_id", "organization_id")},
            "line": {key: head[key] for key in ("plan_id", "purchase_order_id", "purchase_line_id")},
            "source": evidence["source"],
            "observed_at": head["observed_at"],
            "through_sequence": head["through_receipt_sequence"],
            "lots": evidence["receipts"],
        }
    return {
        "definition": result["definition"],
        "operation": result["source"],
        "scope": result["scope"],
        "line": result["line"],
        "commitments": result["commitments"],
        "cutoff": cutoff,
        "zone": result["business_zone"],
        "deadline": result["exclusive_deadline_utc"],
        "observed_at": result["observed_at"],
        "observation_date": result["business_observation_date"],
        "promise_window": result["promise_window"],
        "posting_fulfillment": result["posting_fulfillment"],
        "posted": result["posted_fulfillment_ratio"],
        "on_time": result["on_time_observed_ratio"],
        "late": result["late_observed_ea"],
        "timing": result["timing_evidence"],
        "receipt": receipt,
        "closure": result["closure"],
        "overdue_open": result["overdue_open"],
        "historical_otif": result["historical_otif"],
    }


def scenarios():
    explain = PurchaseDeliveryAssessment().explain
    # Owner counterexamples use a lot exactly at local midnight and one a
    # millisecond before it. Also retain the actual Friday/Monday distinction.
    friday = "2026-03-20T22:59:59.999Z"
    full = snapshot(lot(1, 4, "2026-03-23T09:00:00Z"), lot(2, 6, friday))
    boundary = snapshot(lot(1, 4, DEADLINE), lot(2, 6, friday))
    before = "2026-03-20T22:50:00Z"
    early = lot(1, 6, "2026-03-20T20:00:00Z")
    early["posted_at"] = before
    unknown_time = snapshot(lot(1, 6, friday), lot(2, 4, None))
    no_source = snapshot()
    no_source["receipt_timing"] = None
    skipped_midnight = snapshot(lot(1, 4, DEADLINE))
    skipped_midnight["commitment_evidence"]["original_confirmation"]["confirmed_delivery_date"] = "2011-12-29"
    no_promise = snapshot(lot(1, 4, DEADLINE))
    no_promise["commitment_evidence"].update(original_confirmation=None, latest_confirmation=None)
    return {
        "full": project(explain(full), OBSERVED),
        "exclusive_boundary": project(explain(boundary), OBSERVED),
        "partial_not_due": project(explain(snapshot(early, observed=before), cutoff=before), before),
        "partial_at_deadline": project(explain(snapshot(early, observed=DEADLINE), cutoff=DEADLINE), DEADLINE),
        "past_cutoff": project(explain(full, cutoff=DEADLINE), DEADLINE),
        "legacy_lot": project(explain(unknown_time), OBSERVED),
        "empty": project(explain(snapshot()), OBSERVED),
        "denied": project(explain(full, status=403), OBSERVED),
        "joined_null": project(explain(no_source, cutoff=None), None),
        "unsupported_closure": project(explain({**full, "closure": {"state": "cancelled"}}), OBSERVED),
        "skipped_midnight": project(explain(skipped_midnight, zone="Pacific/Apia"), OBSERVED),
        "unrecorded_promise": project(explain(no_promise), OBSERVED),
    }


if __name__ == "__main__":
    print(json.dumps(scenarios()))
