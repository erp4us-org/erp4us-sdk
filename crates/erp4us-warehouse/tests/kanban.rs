use erp4us_owner_http::{Response, Scope, ScopedTransport};
use erp4us_warehouse::{
    Client, ClientError, Each, FulfillKanbanRequest, KanbanOutcome, KanbanRequest,
    KanbanRequestBrowse, KanbanStatus, LayoutRevision, OwnerError, Request, SetupKanbanPoint,
    SignalKanbanEmpty, StockRevision, ValidationError,
};
use serde_json::{Value, json};
use uuid::Uuid;

const SCOPE: Scope = Scope {
    tenant_id: Uuid::from_u128(1),
    organization_id: Uuid::from_u128(2),
};
const POINTS: &str = "/v1/inventory/kanban/replenishment-points";
const REQUESTS: &str = "/v1/inventory/kanban/requests";

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/managed-kanban-v1.json")).unwrap()
}

fn response(status: u16, body: &Value) -> Response {
    Response {
        status,
        location: None,
        body: serde_json::to_vec(body).unwrap(),
    }
}

#[test]
fn owner_fixture_round_trips_through_the_scoped_client() {
    let fixture = fixture();
    let setup: SetupKanbanPoint = serde_json::from_value(fixture["setup"].clone()).unwrap();
    let signal: SignalKanbanEmpty = serde_json::from_value(fixture["signal"].clone()).unwrap();
    let fulfill: FulfillKanbanRequest = serde_json::from_value(fixture["fulfill"].clone()).unwrap();
    let completed: KanbanRequest = serde_json::from_value(fixture["completed"].clone()).unwrap();
    assert_eq!(completed.terms.container_quantity.get(), 1000);
    assert_eq!(fulfill.destination_snapshot.stock_revision.get(), 0);

    let mut outstanding = fixture["completed"].clone();
    outstanding["status"] = json!("outstanding");
    outstanding["completion"] = Value::Null;
    let point = json!({
        "point_id": signal.point_id, "revision": 1, "active": true, "terms": setup.terms,
        "configured_by": completed.signaled_by, "configured_at": completed.signaled_at
    });
    let point_path = format!("{POINTS}/{}", signal.point_id);
    let detail_path = format!("{REQUESTS}/{}", signal.request_id);
    let fulfillment_path = format!("{detail_path}/fulfillment");
    let mut script = [
        (
            json!({"method": "PUT", "path": point_path, "body": fixture["setup"]}),
            201,
            &point,
        ),
        (json!({"method": "GET", "path": point_path}), 200, &point),
        (
            json!({"method": "POST", "path": REQUESTS, "body": fixture["signal"]}),
            201,
            &outstanding,
        ),
        (
            json!({"method": "PUT", "path": fulfillment_path, "body": fixture["fulfill"]}),
            201,
            &fixture["completed"],
        ),
        (
            json!({"method": "PUT", "path": fulfillment_path, "body": fixture["fulfill"]}),
            200,
            &fixture["completed"],
        ),
        (
            json!({"method": "POST", "path": REQUESTS, "body": fixture["signal"]}),
            200,
            &fixture["completed"],
        ),
        (
            json!({"method": "GET", "path": detail_path}),
            200,
            &fixture["completed"],
        ),
    ]
    .into_iter();
    let mut transport = ScopedTransport::new(SCOPE, |scope: Scope, request: Request| {
        assert_eq!(
            scope.headers(),
            [
                ("X-Erp4us-Tenant", SCOPE.tenant_id.to_string()),
                ("X-Erp4us-Organization", SCOPE.organization_id.to_string()),
            ]
        );
        let (expected, status, body) = script.next().unwrap();
        assert_eq!(json!(request), expected);
        Ok::<_, ()>(response(status, body))
    });
    let mut client = Client::with_transport(&mut transport).unwrap();
    let created = client.setup_kanban_point(signal.point_id, &setup).unwrap();
    assert_eq!(json!(created), point);
    assert_eq!(client.kanban_point(signal.point_id).unwrap(), created);
    let saved = serde_json::from_value(outstanding.clone()).unwrap();
    assert_eq!(
        client.signal_kanban_empty(&signal).unwrap(),
        KanbanOutcome::Committed(saved)
    );
    assert_eq!(
        client
            .fulfill_kanban_request(signal.request_id, &fulfill)
            .unwrap(),
        KanbanOutcome::Committed(completed.clone())
    );
    assert_eq!(
        client
            .fulfill_kanban_request(signal.request_id, &fulfill)
            .unwrap(),
        KanbanOutcome::Replayed(completed.clone())
    );
    assert_eq!(
        client.signal_kanban_empty(&signal).unwrap(),
        KanbanOutcome::Replayed(completed.clone())
    );
    assert_eq!(client.kanban_request(signal.request_id).unwrap(), completed);
}

#[test]
fn failures_remain_redacted_and_each_write_calls_the_adapter_once() {
    let fixture = fixture();
    let signal: SignalKanbanEmpty = serde_json::from_value(fixture["signal"].clone()).unwrap();
    let fulfill = serde_json::from_value(fixture["fulfill"].clone()).unwrap();
    let setup = serde_json::from_value(fixture["setup"].clone()).unwrap();
    let mut replies = [Some(401), Some(403), Some(409), Some(409), Some(503), None].into_iter();
    let mut transport = ScopedTransport::new(SCOPE, |_, _| match replies.next().unwrap() {
        Some(status) => Ok(response(
            status,
            &json!({"secret":"synthetic private detail"}),
        )),
        None => Err("synthetic transport detail"),
    });
    let mut client = Client::with_transport(&mut transport).unwrap();
    let failures = [
        client.signal_kanban_empty(&signal).unwrap_err(),
        client
            .fulfill_kanban_request(signal.request_id, &fulfill)
            .unwrap_err(),
        client
            .setup_kanban_point(signal.point_id, &setup)
            .unwrap_err(),
        client
            .fulfill_kanban_request(signal.request_id, &fulfill)
            .unwrap_err(),
        client
            .fulfill_kanban_request(signal.request_id, &fulfill)
            .unwrap_err(),
    ];
    for (error, category) in failures.into_iter().zip([
        OwnerError::Unauthorized,
        OwnerError::Forbidden,
        OwnerError::Conflict,
        OwnerError::Conflict,
        OwnerError::Unavailable,
    ]) {
        assert!(matches!(error, ClientError::Owner(actual) if actual == category));
        assert_eq!(
            format!("{error:?}"),
            format!("warehouse owner: {category:?}")
        );
    }
    let error = client
        .fulfill_kanban_request(signal.request_id, &fulfill)
        .unwrap_err();
    assert!(matches!(error, ClientError::Transport(_)));
    assert_eq!(format!("{error:?}"), "warehouse transport failed");
}

#[test]
fn validates_quantities_revisions_and_success_evidence() {
    let fixture = fixture();
    let id: Uuid = serde_json::from_value(fixture["signal"]["request_id"].clone()).unwrap();
    let mut setup: SetupKanbanPoint = serde_json::from_value(fixture["setup"].clone()).unwrap();
    let mut transport = ScopedTransport::new(SCOPE, |_, _| -> Result<Response, ()> {
        panic!("invalid commands must not reach the adapter");
    });
    let mut client = Client::with_transport(&mut transport).unwrap();
    for value in [0, 1_000_001] {
        setup.terms.container_quantity = Each::new(value).unwrap();
        assert!(matches!(
            client.setup_kanban_point(id, &setup),
            Err(ClientError::Input(ValidationError::Quantity))
        ));
    }
    setup.expected_revision = -1;
    assert!(matches!(
        client.setup_kanban_point(id, &setup),
        Err(ClientError::Input(ValidationError::Revision))
    ));
    assert!(KanbanRequestBrowse::new(None, None, Some(51)).is_err());
    assert!(LayoutRevision::new(0).is_err());
    assert!(StockRevision::new(-1).is_err());
    assert!(
        serde_json::from_value::<FulfillKanbanRequest>(json!({
            "source_snapshot": fixture["fulfill"]["source_snapshot"],
            "destination_snapshot": fixture["fulfill"]["destination_snapshot"],
            "destination": fixture["setup"]["terms"]["destination"]
        }))
        .is_err()
    );

    let original = &fixture["completed"];
    for (key, value) in [
        ("request_id", json!(Uuid::from_u128(999))),
        ("completion", Value::Null),
        ("status", json!("outstanding")),
    ] {
        let mut malformed = original.clone();
        malformed[key] = value;
        reject_detail(id, &malformed);
    }
    let mut malformed = original.clone();
    malformed.as_object_mut().unwrap().remove("completion");
    reject_detail(id, &malformed);
    for value in [
        json!("01000"),
        json!("1000.0"),
        json!("1000001"),
        json!(1000),
    ] {
        let mut malformed = original.clone();
        malformed["terms"]["container_quantity"] = value;
        reject_detail(id, &malformed);
    }
    let mut wrong_snapshots = original.clone();
    wrong_snapshots["completion"]["destination_snapshot"]["stock_revision"] = json!(1);
    let mut transport =
        ScopedTransport::new(SCOPE, |_, _| Ok::<_, ()>(response(200, &wrong_snapshots)));
    let mut client = Client::with_transport(&mut transport).unwrap();
    let fulfill = serde_json::from_value(fixture["fulfill"].clone()).unwrap();
    assert!(matches!(
        client.fulfill_kanban_request(id, &fulfill),
        Err(ClientError::InvalidResponse)
    ));
}

fn reject_detail(id: Uuid, body: &Value) {
    let mut transport = ScopedTransport::new(SCOPE, |_, _| Ok::<_, ()>(response(200, body)));
    let mut client = Client::with_transport(&mut transport).unwrap();
    assert!(matches!(
        client.kanban_request(id),
        Err(ClientError::InvalidResponse)
    ));
}

#[test]
fn continuation_preserves_filters_scope_and_bounds() {
    let fixture = fixture();
    let first = fixture["completed"].clone();
    let first_id = first["request_id"].clone();
    let mut second = first.clone();
    second["request_id"] = json!("60000000-0000-4000-8000-000000000001");
    let point_id = serde_json::from_value(first["point_id"].clone()).unwrap();
    let browse =
        KanbanRequestBrowse::new(Some(point_id), Some(KanbanStatus::Completed), Some(1)).unwrap();
    let mut calls = 0;
    let mut transport = ScopedTransport::new(SCOPE, |_, request: Request| {
        calls += 1;
        let mut query = json!({"point_id": point_id,"status":"completed","limit":1});
        let body = if calls == 1 {
            json!({"rows":[first], "next_after":first_id})
        } else {
            query["after"] = first_id.clone();
            json!({"rows":[second], "next_after":null})
        };
        assert_eq!(
            json!(request),
            json!({"method":"GET","path":REQUESTS,"query":query})
        );
        Ok::<_, ()>(response(200, &body))
    });
    let mut client = Client::with_transport(&mut transport).unwrap();
    let next = client.kanban_requests(&browse).unwrap().next.unwrap();
    let last = client.kanban_requests(&next).unwrap();
    assert_eq!(json!(last.rows), json!([second]));
    assert!(last.next.is_none());

    let mut foreign = ScopedTransport::new(
        Scope {
            organization_id: Uuid::from_u128(3),
            ..SCOPE
        },
        |_, _| -> Result<Response, ()> {
            panic!("a continuation cannot change scope");
        },
    );
    let mut foreign = Client::with_transport(&mut foreign).unwrap();
    assert!(matches!(
        foreign.kanban_requests(&next),
        Err(ClientError::ScopeMismatch)
    ));

    for (query, body) in [
        (&browse, json!({"rows":[first, second],"next_after":null})),
        (
            &browse,
            json!({"rows":[first],"next_after":second["request_id"]}),
        ),
        (&browse, json!({"rows":[first]})),
        (
            &browse,
            json!({"rows":[first],"next_after":null,"padding":"x".repeat(128 * 1024)}),
        ),
        (&next, json!({"rows":[first],"next_after":null})),
    ] {
        let mut transport = ScopedTransport::new(SCOPE, |_, _| Ok::<_, ()>(response(200, &body)));
        let mut client = Client::with_transport(&mut transport).unwrap();
        assert!(matches!(
            client.kanban_requests(query),
            Err(ClientError::InvalidResponse)
        ));
    }
}
