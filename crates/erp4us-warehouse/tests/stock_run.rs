use erp4us_owner_http::{
    AsyncScopedTransport, Method, Request, Response, ResponseMetadata, ResponseWithMetadata, Scope,
};
use erp4us_warehouse::{AsyncClient, ClientError, OwnerError, ReservationOutcome, ValidationError};
use serde_json::{Value, json};
use std::{
    cell::Cell,
    future::{Future, Ready, ready},
    pin::pin,
    task::{Context, Poll, Waker},
};
use uuid::Uuid;

const RUN: Uuid = Uuid::from_u128(8);
const SCOPE: Scope = Scope {
    tenant_id: Uuid::from_u128(1),
    organization_id: Uuid::from_u128(2),
};

fn posting() -> Value {
    json!({
        "run_id": RUN, "posting_id": Uuid::from_u128(9), "warehouse_id": Uuid::from_u128(3),
        "location_id": Uuid::from_u128(4), "posted_by": Uuid::from_u128(5),
        "posted_at": "2026-12-14T12:00:00Z", "unit": "EA",
        "movements": [
            {"movement_id": Uuid::from_u128(10), "sku": "RAW", "revision": null, "quantity": "-10"},
            {"movement_id": Uuid::from_u128(11), "sku": "CUT-BLANK", "revision": "A", "quantity": "7"}
        ]
    })
}

fn reply(status: u16, body: Value) -> ResponseWithMetadata {
    ResponseWithMetadata {
        response: Response {
            status,
            location: None,
            body: serde_json::to_vec(&body).unwrap(),
        },
        metadata: ResponseMetadata {
            content_type: vec![b"application/json".to_vec()],
            cache_control: vec![b"no-store".to_vec()],
        },
    }
}

fn complete<T>(future: impl Future<Output = T>) -> T {
    match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("fixture must complete without I/O"),
    }
}

type Reply = Ready<Result<ResponseWithMetadata, ()>>;

fn exchange(
    method: Method,
    reply: Result<ResponseWithMetadata, ()>,
) -> AsyncClient<impl Fn(Scope, Request, usize) -> Reply> {
    let reply = Cell::new(Some(reply));
    AsyncClient::with_transport(AsyncScopedTransport::new(
        SCOPE,
        move |scope, request: Request, cap| {
            assert_eq!(scope, SCOPE);
            assert_eq!(cap, 8192);
            assert_eq!(request.method, method);
            assert_eq!(
                request.path,
                format!("/v1/inventory/stock-runs/{RUN}/posting")
            );
            assert!(request.body.is_none() && request.query.is_none());
            ready(reply.take().expect("only one exchange"))
        },
    ))
    .unwrap()
}

#[test]
fn read_and_bodyless_post_preserve_original_movements() {
    let read = exchange(Method::Get, Ok(reply(200, posting())));
    let saved = complete(read.stock_run_posting(RUN)).unwrap();
    assert_eq!(saved.movements[0].revision, None);
    assert_eq!(saved.movements[0].quantity.get(), -10);
    assert_eq!(saved.movements[1].quantity.get(), 7);
    let commit = exchange(Method::Post, Ok(reply(201, posting())));
    let replay = exchange(Method::Post, Ok(reply(200, posting())));
    assert_eq!(
        complete(commit.post_stock_run(RUN)).unwrap(),
        ReservationOutcome::Committed(saved.clone())
    );
    assert_eq!(
        complete(replay.post_stock_run(RUN)).unwrap(),
        ReservationOutcome::Replayed(saved)
    );
}

#[test]
fn invalid_posting_evidence_does_not_confirm_a_write() {
    for (field, invalid) in [
        ("revision", json!(null)),
        ("movement_id", json!(Uuid::from_u128(10))),
        ("sku", json!("RAW")),
        ("quantity", json!("0")),
        ("quantity", json!("07")),
        ("quantity", json!("1000001")),
        ("quantity", json!("-7")),
    ] {
        let mut bad = posting();
        bad["movements"][1][field] = invalid;
        let client = exchange(Method::Post, Ok(reply(201, bad)));
        assert!(matches!(
            complete(client.post_stock_run(RUN)),
            Err(ClientError::StockRunOutcomeUnknown(error))
                if matches!(*error, ClientError::InvalidResponse)
        ));
    }
    let mut wrong_run = posting();
    wrong_run["run_id"] = json!(Uuid::from_u128(50));
    let client = exchange(Method::Get, Ok(reply(200, wrong_run)));
    assert!(matches!(
        complete(client.stock_run_posting(RUN)),
        Err(ClientError::InvalidResponse)
    ));
}

#[test]
fn posting_distinguishes_definite_owner_rejection_from_uncertainty() {
    for (status, error) in [
        (403, OwnerError::Forbidden),
        (404, OwnerError::NotFound),
        (408, OwnerError::RequestTimeout),
        (409, OwnerError::Conflict),
    ] {
        let client = exchange(Method::Post, Ok(reply(status, Value::Null)));
        assert!(matches!(complete(client.post_stock_run(RUN)),
            Err(ClientError::Owner(got)) if got == error));
    }
    let unavailable = exchange(Method::Post, Ok(reply(503, Value::Null)));
    assert!(matches!(
        complete(unavailable.post_stock_run(RUN)),
        Err(ClientError::StockRunOutcomeUnknown(error))
            if matches!(*error, ClientError::Owner(OwnerError::Unavailable))
    ));
    let lost = exchange(Method::Post, Err(()));
    assert!(matches!(
        complete(lost.post_stock_run(Uuid::nil())),
        Err(ClientError::Input(ValidationError::Id))
    ));
    assert!(matches!(
        complete(lost.post_stock_run(RUN)),
        Err(ClientError::StockRunOutcomeUnknown(error))
            if matches!(*error, ClientError::Transport(()))
    ));
}
