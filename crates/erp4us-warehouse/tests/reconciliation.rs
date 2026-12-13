use erp4us_warehouse::{
    Client, ClientError, Method, OwnerError, RecordStockCount, Request, Response, Scope,
    StockCountBrowse, StockCountConflict, StockCountPosition, StockCountStatus, ValidationError,
};
use serde_json::{Value, json};
use uuid::Uuid;

const WAREHOUSE: Uuid = Uuid::from_u128(10);
const OTHER: Uuid = Uuid::from_u128(11);
const BIN: Uuid = Uuid::from_u128(12);
const COUNT: Uuid = Uuid::from_u128(13);
const MOVEMENT: Uuid = Uuid::from_u128(14);

fn scope() -> Scope {
    Scope {
        tenant_id: Uuid::from_u128(1),
        organization_id: Uuid::from_u128(2),
    }
}

fn response(status: u16, body: &Value) -> Result<Response, ()> {
    Ok(Response {
        status,
        body: serde_json::to_vec(body).unwrap(),
    })
}

fn count_command() -> RecordStockCount {
    serde_json::from_value(json!({
        "count_id": COUNT, "location_id": BIN, "sku": "PART-9", "unit": "EA",
        "snapshot": {"warehouse_revision": 5, "stock_revision": 0},
        "observed_physical": "0", "reason": "Empty bin"
    }))
    .unwrap()
}

fn count() -> Value {
    json!({
        "count_id": COUNT, "warehouse_id": WAREHOUSE, "location_id": BIN,
        "sku": "PART-9", "revision": null, "unit": "EA",
        "snapshot": {"warehouse_revision": 5, "stock_revision": 0},
        "expected_physical": "2147483647", "expected_reserved": "0",
        "observed_physical": "0", "variance": "-2147483647",
        "reason": "Empty bin", "actor": Uuid::from_u128(3),
        "recorded_at": "2026-12-13T10:00:00Z", "status": "discrepancy", "movement_id": null
    })
}

#[test]
fn count_conflicts_are_typed_and_bounded_and_denial_ignores_the_body() {
    let command = count_command();
    for (wire, code) in [
        ("stale_snapshot", StockCountConflict::StaleSnapshot),
        (
            "reservation_conflict",
            StockCountConflict::ReservationConflict,
        ),
        ("replay_conflict", StockCountConflict::ReplayConflict),
        ("inactive_position", StockCountConflict::InactivePosition),
        ("no_discrepancy", StockCountConflict::NoDiscrepancy),
    ] {
        let mut calls = 0;
        let mut client = Client::new(scope(), |selected, request: Request| {
            calls += 1;
            assert_eq!(selected, scope());
            assert_eq!(request.method, Method::Post);
            assert_eq!(
                request.path,
                format!("/v1/inventory/warehouses/{WAREHOUSE}/stock-counts")
            );
            assert_eq!(request.body, Some(serde_json::to_value(&command).unwrap()));
            assert!(request.query.is_none());
            response(409, &json!({"code": wire}))
        })
        .unwrap();
        assert!(matches!(
            client.record_stock_count(WAREHOUSE, &command),
            Err(ClientError::Owner(OwnerError::StockCountConflict(actual))) if actual == code
        ));
        assert_eq!(calls, 1);
    }

    let large = format!(
        r#"{{"code":"stale_snapshot","diagnostic":"{}"}}"#,
        "x".repeat(1024)
    );
    for body in [
        "",
        r#"{"code":"unknown","diagnostic":"private"}"#,
        r#"{"code":"stale_snapshot","code":"replay_conflict"}"#,
        &large,
    ] {
        let mut client = Client::new(scope(), |_, _| {
            Ok::<_, ()>(Response {
                status: 409,
                body: body.as_bytes().to_vec(),
            })
        })
        .unwrap();
        let error = client.record_stock_count(WAREHOUSE, &command).unwrap_err();
        assert!(matches!(error, ClientError::InvalidResponse));
        assert_eq!(error.to_string(), "invalid warehouse owner response");
    }

    let mut client = Client::new(scope(), |_, _| {
        response(403, &json!({"code":"stale_snapshot"}))
    })
    .unwrap();
    assert!(matches!(
        client.record_stock_count(WAREHOUSE, &command),
        Err(ClientError::Owner(OwnerError::Forbidden))
    ));

    let mut invalid = command;
    invalid.observed_physical = erp4us_warehouse::Each::new(2_147_483_648).unwrap();
    let mut client = Client::new(scope(), |_, _| -> Result<Response, ()> {
        panic!("no request")
    })
    .unwrap();
    assert!(matches!(
        client.record_stock_count(WAREHOUSE, &invalid),
        Err(ClientError::Input(ValidationError::Quantity))
    ));
}

#[test]
fn count_pages_bind_position_and_scope_and_reject_inconsistent_evidence() {
    let position = count_command().position;
    let browse = StockCountBrowse::new(Some(position), Some(1)).unwrap();
    let mut client = Client::new(scope(), |_, request: Request| {
        assert_eq!(
            request.query,
            Some(json!({"location_id": BIN, "sku": "PART-9", "limit": 1}))
        );
        response(200, &json!({"rows": [count()], "next_after": COUNT}))
    })
    .unwrap();
    let page = client.stock_counts(WAREHOUSE, &browse).unwrap();
    assert_eq!(page.rows[0].variance.get(), -2_147_483_647);
    assert_eq!(page.rows[0].status, StockCountStatus::Discrepancy);
    let next = page.next.unwrap();
    let mut client = Client::new(scope(), |_, request: Request| {
        assert_eq!(request.query.unwrap()["after"], json!(COUNT));
        response(200, &json!({"rows": [count()], "next_after": null}))
    })
    .unwrap();
    assert!(matches!(
        client.stock_counts(WAREHOUSE, &next),
        Err(ClientError::InvalidResponse)
    ));
    assert!(matches!(
        client.stock_counts(OTHER, &next),
        Err(ClientError::WarehouseMismatch)
    ));
    let mut foreign_scope = scope();
    foreign_scope.organization_id = Uuid::from_u128(4);
    let mut foreign = Client::new(foreign_scope, |_, _| -> Result<Response, ()> {
        panic!("no request")
    })
    .unwrap();
    assert!(matches!(
        foreign.stock_counts(WAREHOUSE, &next),
        Err(ClientError::ScopeMismatch)
    ));

    for (key, value) in [
        ("unit", json!("KG")),
        ("expected_physical", json!(2147483647)),
        ("observed_physical", json!("00")),
        ("expected_reserved", json!("2147483648")),
        ("variance", json!("-2147483646")),
        ("recorded_at", json!("2026-12-13")),
        ("status", json!("reconciled")),
        ("warehouse_id", json!(OTHER)),
    ] {
        let mut bad = count();
        bad[key] = value;
        let mut client = Client::new(scope(), |_, _| response(200, &bad)).unwrap();
        assert!(
            matches!(
                client.stock_count(WAREHOUSE, COUNT),
                Err(ClientError::InvalidResponse)
            ),
            "{key}"
        );
    }
}

#[test]
fn snapshot_is_opt_in_and_the_original_stock_contract_is_unchanged() {
    let position: StockCountPosition = count_command().position;
    let quantities = json!({"physical": "0", "reserved": "0", "available": "0"});
    let mut stock = json!({
        "warehouse_id": WAREHOUSE, "location_id": BIN, "sku": "PART-9", "revision": null,
        "unit": "EA", "total": quantities,
        "buckets": [{"location_id": BIN, "physical": "0", "reserved": "0", "available": "0"}]
    });
    let mut client = Client::new(scope(), |_, _| response(200, &stock)).unwrap();
    assert!(
        client
            .stock_for_count(WAREHOUSE, &position)
            .unwrap()
            .count_snapshot
            .is_none()
    );
    stock["count_snapshot"] = json!({"warehouse_revision": 5, "stock_revision": 2147483647});
    let mut client = Client::new(scope(), |_, _| response(200, &stock)).unwrap();
    assert_eq!(
        client
            .stock_for_count(WAREHOUSE, &position)
            .unwrap()
            .count_snapshot
            .unwrap()
            .stock_revision
            .get(),
        i32::MAX
    );
    stock["count_snapshot"]["stock_revision"] = json!(-1);
    let mut client = Client::new(scope(), |_, _| response(200, &stock)).unwrap();
    assert!(matches!(
        client.stock_for_count(WAREHOUSE, &position),
        Err(ClientError::InvalidResponse)
    ));
    let selection = erp4us_warehouse::StockSelection {
        item: position.item,
        location_id: Some(BIN),
    };
    assert_eq!(
        client
            .stock(WAREHOUSE, &selection)
            .unwrap()
            .total
            .unwrap()
            .available
            .get(),
        0
    );
}

fn transfer() -> Value {
    json!({
        "movement_id": MOVEMENT, "sku": "PART-9", "revision": "A.2", "unit": "EA", "quantity": "7",
        "source": {"warehouse_id": WAREHOUSE, "location_id": BIN, "warehouse_revision": 5},
        "destination": {"warehouse_id": OTHER, "location_id": BIN, "warehouse_revision": 2},
        "business_reference": "MOVE-7", "reason": "Stock relocation",
        "actor": Uuid::from_u128(3), "recorded_at": "2026-12-13T10:00:00Z",
        "reconciliation": {
            "source": {
                "before": {"stock_revision": 3, "physical": "20", "reserved": "5", "available": "15"},
                "after": {"stock_revision": 4, "physical": "13", "reserved": "5", "available": "8"}
            },
            "destination": {
                "before": null,
                "after": {"stock_revision": 1, "physical": "7", "reserved": "0", "available": "7"}
            }
        }
    })
}

#[test]
fn transfer_readback_requires_consistent_paired_evidence_and_accepts_explicit_legacy_null() {
    let modern = transfer();
    let mut client = Client::new(scope(), |_, _| response(200, &modern)).unwrap();
    let source = client
        .inter_warehouse_transfer(WAREHOUSE, MOVEMENT)
        .unwrap();
    assert_eq!(
        source,
        client.inter_warehouse_transfer(OTHER, MOVEMENT).unwrap()
    );
    assert!(source.reconciliation.unwrap().destination.before.is_none());
    assert!(matches!(
        client.inter_warehouse_transfer(Uuid::from_u128(20), MOVEMENT),
        Err(ClientError::InvalidResponse)
    ));
    let mut legacy = transfer();
    legacy["reconciliation"] = Value::Null;
    legacy["reason"] = Value::Null;
    let mut client = Client::new(scope(), |_, _| response(200, &legacy)).unwrap();
    assert!(
        client
            .inter_warehouse_transfer(OTHER, MOVEMENT)
            .unwrap()
            .reconciliation
            .is_none()
    );

    let mut missing = legacy;
    missing.as_object_mut().unwrap().remove("reconciliation");
    let mut lost_holds = transfer();
    lost_holds["reconciliation"]["source"]["after"]["reserved"] = json!("0");
    lost_holds["reconciliation"]["source"]["after"]["available"] = json!("13");
    let mut skipped_revision = transfer();
    skipped_revision["reconciliation"]["source"]["after"]["stock_revision"] = json!(5);
    let mut oversized = transfer();
    oversized["extension"] = json!("x".repeat(8 * 1024));
    for bad in [missing, lost_holds, skipped_revision, oversized] {
        let mut client = Client::new(scope(), |_, _| response(200, &bad)).unwrap();
        assert!(matches!(
            client.inter_warehouse_transfer(WAREHOUSE, MOVEMENT),
            Err(ClientError::InvalidResponse)
        ));
    }
}
