use erp4us_warehouse::{
    AdmitOrderLine, Client, ClientError, LayoutRevision, Method, OrderLine, OrderSettlementRequest,
    OwnerError, Request, ReservationOutcome, Response, Scope, ValidationError,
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

fn settlement() -> Value {
    let admission = admission();
    json!({
        "intent": {
            "action": "consume", "reason": "Pick confirmed",
            "warehouse_id": WAREHOUSE, "expected_warehouse_revision": 5,
            "expected_order_revision": 2, "confirmation_event_id": admission["confirmation_event_id"],
            "commitments": admission["commitments"],
        },
        "actor": Uuid::from_u128(9), "recorded_at": "2026-01-02T03:04:05.123Z",
        "quantity": "7", "physical_delta": "-7",
        "effects": [
            {"location_id": BIN, "physical_delta": "-4", "held_delta": "-4", "free_delta": "0"},
            {"location_id": Uuid::from_u128(8), "physical_delta": "-3", "held_delta": "-3", "free_delta": "0"},
        ],
    })
}

fn settlement_request() -> OrderSettlementRequest {
    let settlement = settlement();
    serde_json::from_value(json!({
        "scope": SCOPE, "line": LINE, "actor": settlement["actor"], "command": settlement["intent"],
    }))
    .unwrap()
}

#[test]
fn settlement_sends_once_and_can_replay_exactly_after_transport_failure() {
    let request = settlement_request();
    let result = settlement();
    let mut replies = [Err("lost response"), Ok(200)].into_iter();
    let mut transport = erp4us_owner_http::ScopedTransport::new(
        erp4us_owner_http::Scope {
            tenant_id: SCOPE.tenant_id,
            organization_id: SCOPE.organization_id,
        },
        |scope, outgoing: Request| {
            assert_eq!(scope.headers(), SCOPE.headers());
            assert_eq!(outgoing.method, Method::Put);
            assert_eq!(
                outgoing.path,
                format!(
                    "/v1/inventory/order-admissions/{}/{}/settlement",
                    LINE.order_id, LINE.line_id
                )
            );
            assert_eq!(outgoing.query, None);
            assert_eq!(outgoing.body.as_ref(), Some(&result["intent"]));
            replies
                .next()
                .unwrap()
                .map(|status| erp4us_owner_http::Response {
                    status,
                    location: None,
                    body: serde_json::to_vec(&result).unwrap(),
                })
        },
    );
    let mut client = Client::with_transport(&mut transport).unwrap();
    let mut wrong_scope = request.clone();
    wrong_scope.scope.organization_id = BIN;
    assert!(matches!(
        client.settle_order_line(&wrong_scope),
        Err(ClientError::ScopeMismatch)
    ));
    let mut bad_id = request.clone();
    bad_id.line.line_id = Uuid::nil();
    assert!(matches!(
        client.settle_order_line(&bad_id),
        Err(ClientError::Input(ValidationError::Id))
    ));
    assert!(matches!(
        client.settle_order_line(&request),
        Err(ClientError::Transport("lost response"))
    ));
    let ReservationOutcome::Replayed(replayed) = client.settle_order_line(&request).unwrap() else {
        panic!("200 must identify an exact replay");
    };
    assert_eq!(serde_json::to_value(replayed).unwrap(), result);
}

#[test]
fn release_closes_zero_allocation_without_posting_stock() {
    let mut body = settlement();
    body["intent"]["action"] = json!("release");
    body["intent"]["commitments"] = json!([]);
    body["quantity"] = json!("0");
    body["physical_delta"] = json!("0");
    body["effects"] = json!([]);
    let mut request = settlement_request();
    request.command = serde_json::from_value(body["intent"].clone()).unwrap();

    let mut client = Client::new(SCOPE, |_, _| reply(201, &body)).unwrap();
    let ReservationOutcome::Committed(closed) = client.settle_order_line(&request).unwrap() else {
        panic!("201 must identify a committed release");
    };
    assert_eq!(serde_json::to_value(closed).unwrap(), body);

    body["intent"]["action"] = json!("consume");
    request.command = serde_json::from_value(body["intent"].clone()).unwrap();
    let mut client = Client::new(SCOPE, |_, _| reply(201, &body)).unwrap();
    assert!(matches!(
        client.settle_order_line(&request),
        Err(ClientError::InvalidResponse)
    ));
}

#[test]
fn settlement_readback_requires_consistent_original_and_terminal_evidence() {
    let status = json!({
        "admission": admission(), "current_warehouse_revision": 6, "settlement": settlement(),
    });
    let read = |response: &Value| {
        let mut client = Client::new(SCOPE, |scope, request: Request| {
            assert_eq!(scope, SCOPE);
            assert_eq!(request.method, Method::Get);
            assert_eq!(
                request.path,
                format!(
                    "/v1/inventory/order-admissions/{}/{}/settlement",
                    LINE.order_id, LINE.line_id
                )
            );
            assert!(request.query.is_none() && request.body.is_none());
            reply(200, response)
        })
        .unwrap();
        client.order_settlement(LINE)
    };
    assert_eq!(
        serde_json::to_value(read(&status).unwrap()).unwrap(),
        status
    );
    let mut open = status.clone();
    open["settlement"] = Value::Null;
    assert!(read(&open).unwrap().settlement.is_none());
    open.as_object_mut().unwrap().remove("settlement");
    assert!(matches!(read(&open), Err(ClientError::InvalidResponse)));
    for (pointer, invalid) in [
        ("/admission/line_id", json!(BIN)),
        ("/current_warehouse_revision", json!(4)),
        ("/settlement/intent/expected_warehouse_revision", json!(3)),
        ("/settlement/intent/confirmation_event_id", json!(BIN)),
        ("/settlement/intent/expected_order_revision", json!(3)),
        ("/settlement/quantity", json!("10")),
        ("/settlement/physical_delta", json!("-6")),
        (
            "/settlement/effects/0/location_id",
            json!(Uuid::from_u128(8)),
        ),
        ("/settlement/effects/0/free_delta", json!("4")),
        ("/settlement/effects/1/held_delta", json!("-2")),
        ("/settlement/recorded_at", json!("2026-02-30T00:00:00Z")),
    ] {
        let mut altered = status.clone();
        *altered.pointer_mut(pointer).unwrap() = invalid;
        assert!(
            matches!(read(&altered), Err(ClientError::InvalidResponse)),
            "{pointer}"
        );
    }
}

#[test]
fn settlement_rejects_mismatched_write_response_and_distinguishes_owner_errors() {
    let request = settlement_request();
    for (pointer, invalid) in [
        ("/actor", json!(BIN)),
        ("/intent/reason", json!("Different decision")),
        ("/effects", json!([])),
    ] {
        let mut body = settlement();
        *body.pointer_mut(pointer).unwrap() = invalid;
        let mut client = Client::new(SCOPE, |_, _| reply(201, &body)).unwrap();
        assert!(matches!(
            client.settle_order_line(&request),
            Err(ClientError::InvalidResponse)
        ));
    }
    for (status, error) in [
        (401, OwnerError::Unauthorized),
        (403, OwnerError::Forbidden),
        (404, OwnerError::NotFound),
        (409, OwnerError::Conflict),
        (413, OwnerError::PayloadTooLarge),
        (415, OwnerError::UnsupportedMediaType),
        (503, OwnerError::Unavailable),
        (202, OwnerError::UnexpectedStatus(202)),
    ] {
        let mut client = Client::new(SCOPE, |_, _| reply(status, &Value::Null)).unwrap();
        assert!(
            matches!(client.settle_order_line(&request), Err(ClientError::Owner(value)) if value == error)
        );
        let read_error = if error == OwnerError::Conflict {
            OwnerError::LegacyReservation
        } else {
            error
        };
        assert!(
            matches!(client.order_settlement(LINE), Err(ClientError::Owner(value)) if value == read_error)
        );
    }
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
