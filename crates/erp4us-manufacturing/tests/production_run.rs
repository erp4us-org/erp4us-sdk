use erp4us_manufacturing::*;
use erp4us_owner_http::{Method, Request, ResponseMetadata, ResponseWithMetadata, Uuid};
use serde_json::{Value, json};
use std::{
    cell::Cell,
    future::{Future, Ready, ready},
    pin::pin,
    task::{Context, Poll, Waker},
};

const SCOPE: Scope = Scope {
    tenant_id: Uuid::from_u128(1),
    organization_id: Uuid::from_u128(2),
};
const PLAN: Uuid = Uuid::from_u128(7);
const RUN: Uuid = Uuid::from_u128(8);

fn key() -> ProductionRunKey {
    ProductionRunKey {
        order_id: Uuid::from_u128(4),
        line_id: Uuid::from_u128(5),
        sku: "NM-1100".into(),
        revision: "a.3".into(),
    }
}

fn release() -> ReleaseProductionRun {
    ReleaseProductionRun {
        command_id: Uuid::from_u128(6),
        expected_plan_id: PLAN,
    }
}

fn released() -> Value {
    json!({
        "state": "released", "run_id": RUN, "order_id": key().order_id, "line_id": key().line_id,
        "plan_id": PLAN, "sku": key().sku, "revision": key().revision, "output_pieces": "10",
        "unit": "EA", "released_at": "2027-01-15T08:00:00Z",
        "inputs": [{"sku": "A", "revision": null, "pieces": "20"},
                   {"sku": "B", "revision": "02", "pieces": "30"}]
    })
}

fn actuals() -> RecordProductionRunCompletion {
    RecordProductionRunCompletion {
        command_id: Uuid::from_u128(9),
        run_id: RUN,
        unit: Unit::Each,
        output_pieces: MeasuredPieces::new(10).unwrap(),
        inputs: vec![
            ProductionRunInput {
                sku: "B".into(),
                revision: Some("02".into()),
                pieces: MeasuredPieces::new(30).unwrap(),
            },
            ProductionRunInput {
                sku: "A".into(),
                revision: None,
                pieces: MeasuredPieces::new(20).unwrap(),
            },
        ],
    }
}

fn complete<F: Future>(future: F) -> F::Output {
    match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("fixture must complete without I/O"),
    }
}

fn response(status: u16, body: Value) -> ResponseWithMetadata {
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

type Reply = Ready<Result<ResponseWithMetadata, ()>>;

fn exchange(
    inspect: impl Fn(Request),
    reply: Result<ResponseWithMetadata, ()>,
) -> AsyncClient<impl Fn(Scope, Request, usize) -> Reply> {
    let reply = Cell::new(Some(reply));
    AsyncClient::with_transport(AsyncScopedTransport::new(
        SCOPE,
        move |scope, request, cap| {
            assert_eq!(scope, SCOPE);
            assert_eq!(cap, 8192);
            inspect(request);
            ready(reply.take().expect("only one exchange"))
        },
    ))
}

#[test]
fn post_release_and_completion_use_exact_owner_shapes() {
    let client = exchange(
        |req| {
            assert_eq!(req.method, Method::Post);
            assert_eq!(
                req.path,
                format!(
                    "/v1/manufacturing/orders/{}/lines/{}/production-runs/NM-1100/a.3/release",
                    key().order_id,
                    key().line_id
                )
            );
            assert!(req.query.is_none());
            assert_eq!(
                req.body.unwrap(),
                json!({"command_id": release().command_id, "expected_plan_id": PLAN})
            );
        },
        Ok(response(201, released())),
    );
    let RunWriteOutcome::Created(result) =
        complete(client.release_production_run(&key(), &release())).unwrap()
    else {
        panic!("201 must be a created release");
    };
    assert_eq!(result.run.run_id, RUN);
    assert_eq!(result.run.output_pieces.get(), 10);
    let mut recorded = released();
    recorded["state"] = json!("completion_recorded");
    recorded["completion_id"] = json!(Uuid::from_u128(10));
    recorded["recorded_at"] = recorded
        .as_object_mut()
        .unwrap()
        .remove("released_at")
        .unwrap();
    let client = exchange(
        |req| {
            assert_eq!(req.method, Method::Post);
            assert!(req.path.ends_with("/NM-1100/a.3/completion"));
            assert_eq!(
                req.body.unwrap(),
                json!({
                    "command_id": actuals().command_id, "run_id": RUN, "unit": "EA",
                    "output_pieces": "10", "inputs": [
                        {"sku": "B", "revision": "02", "pieces": "30"},
                        {"sku": "A", "revision": null, "pieces": "20"}
                    ]
                })
            );
        },
        Ok(response(202, recorded.clone())),
    );
    let RunWriteOutcome::Created(saved) =
        complete(client.record_production_run_completion(&key(), &actuals())).unwrap()
    else {
        panic!("202 must be a newly recorded completion");
    };
    assert_eq!(saved.run, result.run);

    // A reply for the right run with different measurements does not confirm this write.
    recorded["inputs"][1]["pieces"] = json!("31");
    let client = exchange(|_| (), Ok(response(200, recorded)));
    assert!(matches!(
        complete(client.record_production_run_completion(&key(), &actuals())),
        Err(ProductionRunError::Uncertain(Error::InvalidResponse))
    ));
}

#[test]
fn an_unusable_write_reply_is_uncertain_without_retry() {
    for (field, invalid) in [
        ("order_id", json!(Uuid::from_u128(42))),
        ("line_id", json!(Uuid::from_u128(42))),
        ("plan_id", json!(Uuid::from_u128(42))),
        ("run_id", json!("00000000000000000000000000000008")),
        ("sku", json!("NM-1200")),
        ("revision", json!("A.3")),
        ("output_pieces", json!(10)),
        ("output_pieces", json!("001")),
        ("output_pieces", json!("1000001")),
        ("state", json!("completion_recorded")),
        ("unit", json!("KG")),
        ("inputs", json!([{"sku": "A", "pieces": "20"}])),
    ] {
        let mut malformed = released();
        malformed[field] = invalid;
        let client = exchange(|_| (), Ok(response(201, malformed)));
        assert!(
            matches!(
                complete(client.release_production_run(&key(), &release())),
                Err(ProductionRunError::Uncertain(Error::InvalidResponse))
            ),
            "{field}"
        );
    }
    let mut uncached = response(201, released());
    uncached.metadata.cache_control.clear();
    let mut oversized = response(201, released());
    oversized.response.body.resize(8193, b' ');
    for (reply, expected) in [
        (Ok(uncached), "invalid"),
        (Ok(oversized), "large"),
        (Ok(response(503, Value::Null)), "unavailable"),
        (Ok(response(202, released())), "status"),
        (Err(()), "transport"),
    ] {
        let client = exchange(|_| (), reply);
        let Err(ProductionRunError::Uncertain(error)) =
            complete(client.release_production_run(&key(), &release()))
        else {
            panic!("expected uncertainty");
        };
        assert_eq!(
            match error {
                Error::InvalidResponse => "invalid",
                Error::ResponseTooLarge => "large",
                Error::Unavailable => "unavailable",
                Error::UnexpectedStatus(202) => "status",
                Error::Transport(()) => "transport",
                other => panic!("unexpected error: {other}"),
            },
            expected
        );
    }
}

#[test]
fn readback_cannot_send_a_command_and_invalid_selectors_never_send() {
    let client = exchange(
        |req| {
            assert_eq!(req.method, Method::Get);
            assert!(req.path.ends_with("/NM-1100/%2E%2E/release"));
            assert!(req.body.is_none() && req.query.is_none());
        },
        Ok(response(404, Value::Null)),
    );
    let mut key = key();
    key.revision = "..".into();
    assert!(matches!(
        complete(client.production_run_release(&key)),
        Err(Error::NotFound)
    ));
    key.revision = "A%2FB".into();
    let client = exchange(
        |_| panic!("invalid selector must not reach transport"),
        Err(()),
    );
    assert!(matches!(
        complete(client.production_run_release(&key)),
        Err(Error::InvalidInput(InputError::Revision))
    ));
    let mut duplicate = actuals();
    duplicate.inputs.push(duplicate.inputs[0].clone());
    assert!(matches!(
        complete(client.record_production_run_completion(&key, &duplicate)),
        Err(ProductionRunError::Request(Error::InvalidInput(
            InputError::RunInputs
        )))
    ));
    assert_eq!(
        serde_json::to_value(MeasuredPieces::new(0).unwrap()).unwrap(),
        json!("0")
    );
    assert!(MeasuredPieces::new(1_000_001).is_none());
}
