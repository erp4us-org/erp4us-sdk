use erp4us_warehouse::{
    Client, ClientError, ConfirmPurchaseReceipt, Each, JournalBrowse, Method, MovementKind,
    OrderLine, OwnerError, PreparePurchaseReceipt, PurchaseReceiptConflict,
    PurchaseReceiptDestination, PurchaseReceiptIntent, PurchaseReceiptLine, PurchaseReceiptOutcome,
    ReceiptAcceptanceTime, Request, Response, Scope, ValidationError,
};
use serde_json::{Value, json};
use uuid::Uuid;

const LINE: PurchaseReceiptLine = PurchaseReceiptLine {
    sales_line: OrderLine {
        order_id: Uuid::from_u128(1),
        line_id: Uuid::from_u128(2),
    },
    purchase_order_id: Uuid::from_u128(3),
    purchase_line_id: Uuid::from_u128(4),
};
const RECEIPT: Uuid = Uuid::from_u128(5);
const BIN: PurchaseReceiptDestination = PurchaseReceiptDestination {
    warehouse_id: Uuid::from_u128(6),
    location_id: Uuid::from_u128(7),
};
const SCOPE: Scope = Scope {
    tenant_id: Uuid::from_u128(8),
    organization_id: Uuid::from_u128(9),
};
const PATH: &str = "/v1/inventory/reservations/00000000-0000-0000-0000-000000000001/00000000-0000-0000-0000-000000000002/material-plan/purchase-orders/00000000-0000-0000-0000-000000000003/lines/00000000-0000-0000-0000-000000000004/receipts";

fn prepare(destination: Option<PurchaseReceiptDestination>) -> PreparePurchaseReceipt {
    PreparePurchaseReceipt {
        pieces: Each::new(4).unwrap(),
        acknowledged_receipt_id: None,
        destination,
    }
}

fn confirm(destination: Option<PurchaseReceiptDestination>) -> ConfirmPurchaseReceipt {
    ConfirmPurchaseReceipt {
        receipt_id: RECEIPT,
        pieces: Each::new(4).unwrap(),
        destination,
        effective_accepted_at: None,
    }
}

fn posted() -> Value {
    json!({
        "receipt_id": RECEIPT, "pieces": "4", "posted_at": "2026-03-20T15:00:01.123Z",
        "allocation_after": {
            "plan_id": Uuid::from_u128(10),
            "purchase_order_id": LINE.purchase_order_id, "purchase_line_id": LINE.purchase_line_id,
            "sku": "BOLT-4", "revision": "A.2", "unit": "EA", "through_receipt_sequence": 1,
            "receipt_allocated_pieces": "4", "line_open_pieces": "6",
            "plan_held_pieces": "5", "plan_remaining_shortage_pieces": "6"
        },
        "destination": BIN,
        "bin_stock": {
            "before": {"physical": "6", "reserved": "4", "available": "2", "stock_revision": 9},
            "after": {"physical": "10", "reserved": "8", "available": "2", "stock_revision": 10}
        }
    })
}

fn response(status: u16, body: &Value) -> Response {
    Response {
        status,
        body: serde_json::to_vec(body).unwrap(),
    }
}

#[test]
fn prepare_distinguishes_new_intent_and_confirmed_replay_without_sending_authority() {
    let path = format!("{PATH}/intent");
    let wire = json!({"pieces": "4", "acknowledged_receipt_id": null, "destination": BIN});
    let prepared =
        json!({"state": "prepared", "receipt_id": RECEIPT, "pieces": "4", "destination": BIN});
    let confirmed = json!({"state": "confirmed", "receipt": posted()});
    let mut replies = [(201, &prepared), (200, &confirmed)].into_iter();
    let mut client = Client::new(SCOPE, |scope, request: Request| {
        assert_eq!(scope, SCOPE);
        assert_eq!(request.method, Method::Post);
        assert_eq!(request.path, path);
        assert!(request.query.is_none());
        assert_eq!(request.body, Some(wire.clone()));
        let (status, body) = replies.next().unwrap();
        Ok::<_, ()>(response(status, body))
    })
    .unwrap();
    assert!(matches!(
        client
            .prepare_purchase_receipt(LINE, &prepare(Some(BIN)))
            .unwrap(),
        PurchaseReceiptOutcome::Committed(PurchaseReceiptIntent::Prepared {
            receipt_id: RECEIPT,
            ..
        })
    ));
    assert!(matches!(
        client
            .prepare_purchase_receipt(LINE, &prepare(Some(BIN)))
            .unwrap(),
        PurchaseReceiptOutcome::Replayed(PurchaseReceiptIntent::Confirmed { .. })
    ));
}

#[test]
fn confirmation_preserves_stock_evidence_and_receives_legacy_omissions() {
    for located in [true, false] {
        let mut body = posted();
        if !located {
            let fields = body.as_object_mut().unwrap();
            fields.remove("destination");
            fields.remove("bin_stock");
            body["allocation_after"]["revision"] = Value::Null;
        }
        let destination = located.then_some(BIN);
        let mut command = confirm(destination);
        command.effective_accepted_at = Some(
            ReceiptAcceptanceTime::try_from("2026-03-20T16:00:00.001+01:00".to_owned()).unwrap(),
        );
        let mut client = Client::new(SCOPE, |_, request: Request| {
            assert_eq!(request.method, Method::Post);
            assert_eq!(request.path, PATH);
            let mut expected = json!({
                "receipt_id": RECEIPT, "pieces": "4",
                "effective_accepted_at": "2026-03-20T16:00:00.001+01:00"
            });
            if located {
                expected["destination"] = json!(BIN);
            }
            assert_eq!(request.body, Some(expected));
            Ok::<_, ()>(response(200, &body))
        })
        .unwrap();
        let result = client.confirm_purchase_receipt(LINE, &command).unwrap();
        let PurchaseReceiptOutcome::Replayed(receipt) = result else {
            panic!("expected deliberate replay");
        };
        assert_eq!(receipt.destination, destination);
        assert_eq!(serde_json::to_value(receipt).unwrap(), body);
    }
}

#[test]
fn reads_use_distinct_paths_and_keep_posting_evidence_separate_from_current_allocation() {
    let mut allocation = posted()["allocation_after"].clone();
    allocation["through_receipt_sequence"] = json!(2);
    allocation["receipt_allocated_pieces"] = json!("10");
    allocation["line_open_pieces"] = json!("0");
    allocation["plan_held_pieces"] = json!("11");
    allocation["plan_remaining_shortage_pieces"] = json!("0");
    let mut replies = [
        (
            format!("{PATH}/intent"),
            json!({"state": "confirmed", "receipt": posted()}),
        ),
        (PATH.into(), allocation.clone()),
    ]
    .into_iter();
    let mut client = Client::new(SCOPE, |_, request: Request| {
        let (path, body) = replies.next().unwrap();
        assert_eq!(request.method, Method::Get);
        assert_eq!(request.path, path);
        assert!(request.query.is_none() && request.body.is_none());
        Ok::<_, ()>(response(200, &body))
    })
    .unwrap();
    let PurchaseReceiptIntent::Confirmed { receipt } =
        client.reopen_purchase_receipt(LINE).unwrap()
    else {
        panic!("expected immutable receipt");
    };
    assert_eq!(receipt.allocation_after.through_receipt_sequence, 1);
    assert_eq!(
        serde_json::to_value(client.purchase_receipt_allocation(LINE).unwrap()).unwrap(),
        allocation
    );
}

#[test]
fn invalid_input_fails_without_sending() {
    let mut client = Client::new(SCOPE, |_, _: Request| -> Result<Response, ()> {
        panic!("must validate before sending")
    })
    .unwrap();
    let mut command = prepare(None);
    for pieces in [0, 1_000_001] {
        command.pieces = Each::new(pieces).unwrap();
        assert!(matches!(
            client.prepare_purchase_receipt(LINE, &command),
            Err(ClientError::Input(ValidationError::Quantity))
        ));
    }
    let wrong = ConfirmPurchaseReceipt {
        receipt_id: Uuid::nil(),
        ..confirm(None)
    };
    assert!(matches!(
        client.confirm_purchase_receipt(LINE, &wrong),
        Err(ClientError::Input(ValidationError::Id))
    ));
    for time in [
        "2026-03-20T15:00:00",
        "2026-03-20T15:00:00.1230Z",
        "2016-12-31T23:59:60Z",
    ] {
        assert!(ReceiptAcceptanceTime::try_from(time.to_owned()).is_err());
    }
}

#[test]
fn malformed_or_mismatched_receipt_evidence_is_rejected() {
    let mut variants = Vec::new();
    for (pointer, value) in [
        ("/pieces", json!("04")),
        ("/pieces", json!(4)),
        ("/receipt_id", json!(Uuid::from_u128(15))),
        ("/destination/location_id", json!(Uuid::from_u128(12))),
        ("/posted_at", json!("2026-03-20")),
        (
            "/allocation_after/purchase_line_id",
            json!(Uuid::from_u128(18)),
        ),
        ("/allocation_after/unit", json!("BOX")),
        ("/allocation_after/line_open_pieces", json!("1000000")),
        ("/allocation_after/through_receipt_sequence", json!(0)),
        ("/bin_stock/after/stock_revision", json!(11)),
        ("/bin_stock/after/reserved", json!("7")),
        ("/bin_stock/after/available", json!("3")),
        ("/bin_stock/before", Value::Null),
        ("/bin_stock", Value::Null),
    ] {
        let mut body = posted();
        *body.pointer_mut(pointer).unwrap() = value;
        variants.push(body);
    }
    let mut missing = posted();
    missing["bin_stock"]
        .as_object_mut()
        .unwrap()
        .remove("before");
    variants.push(missing);
    let mut missing = posted();
    missing["allocation_after"]
        .as_object_mut()
        .unwrap()
        .remove("revision");
    variants.push(missing);
    for body in variants {
        let mut client = Client::new(SCOPE, |_, _| Ok::<_, ()>(response(201, &body))).unwrap();
        assert!(
            matches!(
                client.confirm_purchase_receipt(LINE, &confirm(Some(BIN))),
                Err(ClientError::InvalidResponse)
            ),
            "{body}"
        );
    }
}

#[test]
fn errors_are_typed_and_bounded_and_each_operation_sends_once() {
    for (status, body, expected) in [
        (401, vec![], Some(OwnerError::Unauthorized)),
        (403, vec![], Some(OwnerError::Forbidden)),
        (
            404,
            vec![],
            Some(OwnerError::PurchaseReceiptNotFoundOrUnavailable),
        ),
        (503, vec![], Some(OwnerError::Unavailable)),
        (413, vec![], Some(OwnerError::PayloadTooLarge)),
        (200, vec![b' '; 16 * 1024 + 1], None),
        (409, vec![b' '; 1025], None),
        (409, br#"{"code":"unknown"}"#.to_vec(), None),
        (409, vec![], None),
    ] {
        let mut calls = 0;
        let mut client = Client::new(SCOPE, |_, _| {
            calls += 1;
            Ok::<_, ()>(Response {
                status,
                body: body.clone(),
            })
        })
        .unwrap();
        let result = client.confirm_purchase_receipt(LINE, &confirm(Some(BIN)));
        match expected {
            Some(error) => {
                assert!(matches!(result, Err(ClientError::Owner(value)) if value == error))
            }
            None => assert!(matches!(result, Err(ClientError::InvalidResponse))),
        }
        assert_eq!(calls, 1);
    }

    use PurchaseReceiptConflict::{
        OverReceipt, PlanIneligible, ReceiptDestinationUnavailable, ReceiptIntentChanged,
        ReceiptIntentNotCurrent,
    };
    for (code, expected) in [
        ("receipt_intent_not_current", ReceiptIntentNotCurrent),
        ("receipt_intent_changed", ReceiptIntentChanged),
        (
            "receipt_destination_unavailable",
            ReceiptDestinationUnavailable,
        ),
        ("over_receipt", OverReceipt),
        ("plan_ineligible", PlanIneligible),
    ] {
        let mut client = Client::new(SCOPE, |_, _| {
            Ok::<_, ()>(response(409, &json!({"code": code})))
        })
        .unwrap();
        assert!(matches!(
            client.prepare_purchase_receipt(LINE, &prepare(Some(BIN))),
            Err(ClientError::Owner(OwnerError::PurchaseReceiptConflict(error))) if error == expected
        ));
    }
}

#[test]
fn original_journal_accepts_pool_and_local_bin_receipts_with_owner_links() {
    let row = |location| {
        json!({
            "kind": "purchase-receipt", "recorded_at": "2026-03-20T15:00:01.123Z",
            "actor": SCOPE.tenant_id, "item": {"sku": "BOLT-4", "revision": "A.2"},
            "unit": "EA", "quantity": "4", "warehouse_delta": "4",
            "source": null, "destination": {"location_id": location},
            "references": {"receipt_id": RECEIPT, "plan_id": posted()["allocation_after"]["plan_id"]}
        })
    };
    for location in [Some(BIN.location_id), None] {
        let body = json!({"rows": [row(location)], "next_after": null});
        let mut client = Client::new(SCOPE, |_, _| Ok::<_, ()>(response(200, &body))).unwrap();
        let page = client
            .journal(BIN.warehouse_id, &JournalBrowse::new(None).unwrap())
            .unwrap();
        assert_eq!(page.rows[0].kind, MovementKind::PurchaseReceipt);
        assert_eq!(page.rows[0].destination.unwrap().location_id, location);
        assert_eq!(page.rows[0].references.receipt_id, Some(RECEIPT));
    }
    let mut unlinked = row(Some(BIN.location_id));
    unlinked["references"]
        .as_object_mut()
        .unwrap()
        .remove("receipt_id");
    let body = json!({"rows": [unlinked], "next_after": null});
    let mut client = Client::new(SCOPE, |_, _| Ok::<_, ()>(response(200, &body))).unwrap();
    assert!(matches!(
        client.journal(BIN.warehouse_id, &JournalBrowse::new(None).unwrap()),
        Err(ClientError::InvalidResponse)
    ));
}
