use erp4us_warehouse::{
    Browse, Client, ClientError, Each, LayoutRevision, OwnerError, Placement, PlacementOutcome,
    Request, Response, Scope, StockSelection, ValidationError,
};
use serde_json::{Value, json};
use std::{cell::Cell, convert::Infallible};
use uuid::Uuid;

const WAREHOUSE: Uuid = Uuid::from_u128(101);
const BIN: Uuid = Uuid::from_u128(102);
const MOVEMENT: Uuid = Uuid::from_u128(103);
const SCOPE: Scope = Scope {
    tenant_id: Uuid::from_u128(1),
    organization_id: Uuid::from_u128(2),
};

fn response(status: u16, body: Value) -> Result<Response, Infallible> {
    Ok(Response {
        status,
        body: serde_json::to_vec(&body).unwrap(),
    })
}

fn read_stock(payload: Value) -> Result<erp4us_warehouse::Stock, ClientError<Infallible>> {
    let selection: StockSelection = serde_json::from_value(json!({"sku":"BOOK-1"})).unwrap();
    Client::new(SCOPE, |scope, request| {
        assert_eq!(scope, SCOPE);
        assert_eq!(request.query, Some(json!({"sku":"BOOK-1"})));
        response(200, payload.clone())
    })
    .unwrap()
    .stock(WAREHOUSE, &selection)
}

#[test]
fn stock_preserves_absence_unknown_and_observed_zero() {
    let mut body = json!({
        "warehouse_id":WAREHOUSE, "location_id":null, "sku":"BOOK-1", "revision":null,
        "unit":"EA", "total":null, "buckets":[],
    });
    assert!(read_stock(body.clone()).unwrap().total.is_none());
    body["total"] = json!({"physical":null,"reserved":null,"available":"0"});
    body["buckets"] = json!([{"physical":null,"reserved":null,"available":"0","location_id":null}]);
    let total = read_stock(body.clone()).unwrap().total.unwrap();
    assert_eq!(total.available.get(), 0);
    assert_eq!((total.physical, total.reserved), (None, None));

    for (field, invalid) in [
        ("physical", json!("0")),
        ("available", json!("00")),
        ("available", json!(0)),
        ("available", json!("1000000000000")),
        ("available", json!("-1")),
    ] {
        let mut malformed = body.clone();
        malformed["total"][field] = invalid;
        assert!(matches!(
            read_stock(malformed),
            Err(ClientError::InvalidResponse)
        ));
    }
    for (field, invalid) in [
        ("unit", json!("KG")),
        ("warehouse_id", json!(BIN)),
        ("sku", json!("OTHER")),
        ("revision", json!("A")),
        ("location_id", json!(BIN)),
        ("buckets", json!([])),
    ] {
        let mut malformed = body.clone();
        malformed[field] = invalid;
        assert!(matches!(
            read_stock(malformed),
            Err(ClientError::InvalidResponse)
        ));
    }
    for field in ["revision", "location_id", "total"] {
        let mut malformed = body.clone();
        malformed.as_object_mut().unwrap().remove(field);
        assert!(matches!(
            read_stock(malformed),
            Err(ClientError::InvalidResponse)
        ));
    }
    body["total"] = json!({"physical":"0","reserved":"0","available":"0"});
    body["buckets"] = json!([{"physical":"0","reserved":"0","available":"0","location_id":null}]);
    assert_eq!(
        read_stock(body).unwrap().total.unwrap().physical,
        Some(Each::new(0).unwrap())
    );
}

fn location(code: &str, id: Uuid) -> Value {
    json!({"id":id,"code":code,"name":"Fixture","active":true,"parent_id":null})
}

#[test]
fn cursor_binds_scope_route_filter_and_revision() {
    let exchange = |_: Scope, request: Request| {
        let query = request.query.unwrap();
        if query.get("after").is_some() {
            assert_eq!(query, json!({"after":"BIN-A","prefix":"BIN","limit":1}));
            return response(
                200,
                json!({
                    "warehouse_revision":3,"rows":[location("BIN-B",WAREHOUSE)],"next_after":null,
                }),
            );
        }
        assert_eq!(query, json!({"prefix":"BIN","limit":1}));
        response(
            200,
            json!({"warehouse_revision":2,"rows":[location("BIN-A",BIN)],"next_after":"BIN-A"}),
        )
    };
    let mut client = Client::new(SCOPE, exchange).unwrap();
    let page = client
        .locations(
            WAREHOUSE,
            &Browse::new(Some("BIN".into()), Some(1)).unwrap(),
        )
        .unwrap();
    let second = page.page.next.unwrap();
    assert!(matches!(
        client.locations(WAREHOUSE, &second),
        Err(ClientError::LayoutChanged)
    ));
    assert!(matches!(
        client.warehouses(&second),
        Err(ClientError::WarehouseMismatch)
    ));
    assert!(matches!(
        client.locations(BIN, &second),
        Err(ClientError::WarehouseMismatch)
    ));
    let foreign = Scope {
        organization_id: BIN,
        ..SCOPE
    };
    let mut client = Client::new(foreign, |_, _| -> Result<Response, Infallible> {
        panic!("foreign cursor reached the transport")
    })
    .unwrap();
    assert!(matches!(
        client.locations(WAREHOUSE, &second),
        Err(ClientError::ScopeMismatch)
    ));
}

#[test]
fn invalid_pages_are_rejected_even_without_a_continuation() {
    for (rows, after) in [
        (
            vec![location("BIN-B", BIN), location("BIN-A", WAREHOUSE)],
            json!(null),
        ),
        (vec![location("RACK", BIN)], json!(null)),
        (vec![location("BIN-A", BIN)], json!("BIN-A")),
        (
            vec![location("BIN-A", BIN), location("BIN-B", WAREHOUSE)],
            json!("BIN-A"),
        ),
    ] {
        let mut client = Client::new(SCOPE, |_, _| {
            response(
                200,
                json!({"warehouse_revision":1,"rows":rows,"next_after":after}),
            )
        })
        .unwrap();
        let browse = Browse::new(Some("BIN".into()), Some(2)).unwrap();
        assert!(matches!(
            client.locations(WAREHOUSE, &browse),
            Err(ClientError::InvalidResponse)
        ));
    }
}

fn placement() -> Placement {
    serde_json::from_value(json!({
        "movement_id":MOVEMENT, "location_id":BIN, "expected_revision":1, "sku":"BOOK-1",
        "direction":"put_away", "quantity":"1",
    }))
    .unwrap()
}

#[test]
fn placement_status_acknowledgment_and_no_automatic_retry() {
    let command = placement();
    let calls = Cell::new(0);
    let mut client = Client::new(SCOPE, |_, request| {
        assert_eq!(request.body, Some(serde_json::to_value(&command).unwrap()));
        let call = calls.replace(calls.get() + 1);
        match call {
            0 => response(503, json!("do not expose owner bodies")),
            1 => response(201, json!({"movement_id":MOVEMENT})),
            2 => response(200, json!({"movement_id":MOVEMENT})),
            3 => response(200, json!({"movement_id":BIN})),
            _ => panic!("unexpected send"),
        }
    })
    .unwrap();
    assert!(matches!(
        client.place(WAREHOUSE, &command),
        Err(ClientError::Owner(OwnerError::Unavailable))
    ));
    assert_eq!(calls.get(), 1);
    assert_eq!(
        client.place(WAREHOUSE, &command).unwrap(),
        PlacementOutcome::Committed {
            movement_id: MOVEMENT
        }
    );
    assert_eq!(
        client.place(WAREHOUSE, &command).unwrap(),
        PlacementOutcome::Replayed {
            movement_id: MOVEMENT
        }
    );
    assert!(matches!(
        client.place(WAREHOUSE, &command),
        Err(ClientError::InvalidResponse)
    ));
    let rejected = Placement {
        quantity: Each::new(1_000_001).unwrap(),
        ..command.clone()
    };
    assert!(matches!(
        client.place(WAREHOUSE, &rejected),
        Err(ClientError::Input(ValidationError::Quantity))
    ));
    assert_eq!(calls.get(), 4);
    assert_eq!(
        format!("{:?}", ClientError::Transport("sensitive adapter detail")),
        "warehouse transport failed"
    );
}

#[test]
fn layout_edits_require_the_successor_and_do_not_retry_conflicts() {
    let command = erp4us_warehouse::UpdateWarehouse {
        name: "Central".into(),
        active: false,
        expected_revision: LayoutRevision::new(1).unwrap(),
    };
    let calls = Cell::new(0);
    let mut client = Client::new(SCOPE, |_, request| {
        assert_eq!(
            request.body,
            Some(json!({"name":"Central","active":false,"expected_revision":1}))
        );
        let call = calls.replace(calls.get() + 1);
        if call == 0 {
            return response(409, Value::Null);
        }
        response(
            200,
            json!({
                "id":WAREHOUSE, "code":"CENTRAL", "name":"Central", "active":false,
                "revision":1, "linked_existing":false,
            }),
        )
    })
    .unwrap();
    assert!(matches!(
        client.update_warehouse(WAREHOUSE, &command),
        Err(ClientError::Owner(OwnerError::Conflict))
    ));
    assert_eq!(calls.get(), 1);
    assert!(matches!(
        client.update_warehouse(WAREHOUSE, &command),
        Err(ClientError::InvalidResponse)
    ));
    assert!(LayoutRevision::new(0).is_err());
    assert!(LayoutRevision::new(i32::MAX).is_ok());
    assert!(serde_json::from_value::<LayoutRevision>(json!(2147483648_u64)).is_err());
    assert!(
        Client::new(
            Scope {
                tenant_id: Uuid::nil(),
                ..SCOPE
            },
            |_, _| response(500, Value::Null),
        )
        .is_err()
    );
}
