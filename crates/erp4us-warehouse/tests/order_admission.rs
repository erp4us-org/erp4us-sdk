use erp4us_warehouse::{
    AdmitOrderLine, Client, ClientError, LayoutRevision, Method, OrderLine, OwnerError, Request,
    ReservationOutcome, Response, Scope, ValidationError,
};
use serde_json::{Value, json};
use std::{convert::Infallible, num::NonZeroU32};
use uuid::Uuid;

const SCOPE: Scope = Scope {
    tenant_id: Uuid::from_u128(1),
    organization_id: Uuid::from_u128(2),
};
const LINE: OrderLine = OrderLine {
    order_id: Uuid::from_u128(3),
    line_id: Uuid::from_u128(4),
};
const WAREHOUSE: Uuid = Uuid::from_u128(5);
const BIN: Uuid = Uuid::from_u128(6);

fn command() -> AdmitOrderLine {
    AdmitOrderLine {
        warehouse_id: WAREHOUSE,
        expected_warehouse_revision: LayoutRevision::new(4).unwrap(),
        expected_order_revision: NonZeroU32::new(2).unwrap(),
    }
}

fn admission() -> Value {
    json!({
        "order_id": LINE.order_id, "line_id": LINE.line_id, "order_revision": 2,
        "confirmation_event_id": Uuid::from_u128(7),
        "warehouse_id": WAREHOUSE, "warehouse_revision": 4,
        "sku": "BOOK-1", "product_revision": "A", "unit": "EA",
        "requested": "10", "allocated": "7", "shortage": "3",
        "commitments": [
            {"location_id": BIN, "quantity": "4"},
            {"location_id": Uuid::from_u128(8), "quantity": "3"}
        ],
    })
}

fn reply(status: u16, body: &Value) -> Result<Response, Infallible> {
    Ok(Response {
        status,
        body: serde_json::to_vec(body).unwrap(),
    })
}

#[test]
fn scoped_put_and_get_preserve_exact_original_result() {
    let path = format!(
        "/v1/inventory/order-admissions/{}/{}",
        LINE.order_id, LINE.line_id
    );
    let mut statuses = [201, 200].into_iter();
    let mut client = Client::new(SCOPE, |scope, request: Request| {
        assert_eq!(scope, SCOPE);
        assert_eq!(request.method, Method::Put);
        assert_eq!(request.path, path);
        assert_eq!(request.query, None);
        assert_eq!(
            request.body,
            Some(json!({
                "warehouse_id": WAREHOUSE, "expected_warehouse_revision": 4,
                "expected_order_revision": 2,
            }))
        );
        reply(statuses.next().unwrap(), &admission())
    })
    .unwrap();
    let committed = client.admit_order_line(LINE, &command()).unwrap();
    let ReservationOutcome::Committed(original) = committed else {
        panic!("201 must record a new admission");
    };
    assert_eq!(serde_json::to_value(&original).unwrap(), admission());
    assert_eq!(
        client.admit_order_line(LINE, &command()).unwrap(),
        ReservationOutcome::Replayed(original.clone())
    );
    assert_eq!(statuses.next(), None);

    let mut client = Client::new(SCOPE, |scope, request: Request| {
        assert_eq!(scope, SCOPE);
        assert_eq!(request.method, Method::Get);
        assert_eq!(request.path, path);
        assert!(request.query.is_none() && request.body.is_none());
        reply(200, &admission())
    })
    .unwrap();
    assert_eq!(client.order_admission(LINE).unwrap(), original);
}

#[test]
fn rejects_invalid_owner_evidence_on_read_and_write() {
    let body = admission();
    for (field, invalid) in [
        ("order_id", json!(BIN)),
        ("line_id", json!(BIN)),
        ("order_revision", json!(1)),
        ("confirmation_event_id", json!(Uuid::nil())),
        ("warehouse_id", json!(Uuid::nil())),
        ("warehouse_revision", json!(0)),
        ("sku", json!("lowercase")),
        ("product_revision", json!(null)),
        ("unit", json!("KG")),
        ("requested", json!("010")),
        ("requested", json!("1001")),
        ("allocated", json!(7)),
        ("shortage", json!("4")),
        ("commitments", json!([])),
        (
            "commitments",
            json!([{"location_id": BIN, "quantity": "6"}]),
        ),
        (
            "commitments",
            json!([{"location_id": BIN, "quantity": "4"}, {"location_id": BIN, "quantity": "3"}]),
        ),
        (
            "commitments",
            json!([{"location_id": BIN, "quantity": "7"}, {"location_id": WAREHOUSE, "quantity": "0"}]),
        ),
        (
            "commitments",
            json!([{"location_id": Uuid::nil(), "quantity": "7"}]),
        ),
    ] {
        let mut malformed = body.clone();
        malformed[field] = invalid;
        let mut client = Client::new(SCOPE, |_, _| reply(200, &malformed)).unwrap();
        assert!(
            matches!(
                client.order_admission(LINE),
                Err(ClientError::InvalidResponse)
            ),
            "{field}"
        );
        assert!(
            matches!(
                client.admit_order_line(LINE, &command()),
                Err(ClientError::InvalidResponse)
            ),
            "{field}"
        );
    }
}

#[test]
fn put_binds_the_result_to_the_reviewed_intent() {
    for (field, mismatch) in [
        ("warehouse_id", json!(BIN)),
        ("warehouse_revision", json!(5)),
    ] {
        let mut body = admission();
        body[field] = mismatch;
        let mut client = Client::new(SCOPE, |_, _| reply(201, &body)).unwrap();
        assert!(matches!(
            client.admit_order_line(LINE, &command()),
            Err(ClientError::InvalidResponse)
        ));
    }
}

#[test]
fn preflight_and_failures_do_not_resend_or_expose_raw_details() {
    let mut calls = 0;
    let mut client = Client::new(SCOPE, |_, _| {
        calls += 1;
        reply(409, &json!({"detail": "synthetic internal details"}))
    })
    .unwrap();
    assert!(matches!(
        client.order_admission(OrderLine {
            line_id: Uuid::nil(),
            ..LINE
        }),
        Err(ClientError::Input(ValidationError::Id))
    ));
    let mut invalid = command();
    invalid.warehouse_id = Uuid::nil();
    assert!(matches!(
        client.admit_order_line(LINE, &invalid),
        Err(ClientError::Input(ValidationError::Id))
    ));
    let error = client.admit_order_line(LINE, &command()).unwrap_err();
    assert!(matches!(error, ClientError::Owner(OwnerError::Conflict)));
    assert_eq!(format!("{error:?}"), "warehouse owner: Conflict");
    assert_eq!(calls, 1);

    let mut calls = 0;
    let mut client = Client::new(SCOPE, |_, _| {
        calls += 1;
        Err("synthetic transport details")
    })
    .unwrap();
    let error = client.admit_order_line(LINE, &command()).unwrap_err();
    assert!(matches!(error, ClientError::Transport(_)));
    assert_eq!(format!("{error:?}"), "warehouse transport failed");
    assert_eq!(calls, 1);
}
