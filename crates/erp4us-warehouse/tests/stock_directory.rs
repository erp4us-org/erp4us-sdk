use erp4us_owner_http::{Response, Scope, ScopedTransport};
use erp4us_warehouse::{
    Client, ClientError, CrossWarehouseTransfer, ExtendedMovementKind, JournalBrowse, Method,
    MovementKind, MovementOutcome, OwnerError, Request, StockDirectoryBrowse, StockDirectoryQuery,
    StockPlacement, ValidationError,
};
use serde_json::{Value, json};
use std::{cell::Cell, convert::Infallible};
use uuid::Uuid;

const NORTH: Uuid = Uuid::from_u128(101);
const SOUTH: Uuid = Uuid::from_u128(102);
const AISLE: Uuid = Uuid::from_u128(103);
const DOCK: Uuid = Uuid::from_u128(104);
const MOVEMENT: Uuid = Uuid::from_u128(105);
const SCOPE: Scope = Scope {
    tenant_id: Uuid::from_u128(1),
    organization_id: Uuid::from_u128(2),
};
const CURSOR: &str = "0012abcdef";

fn reply(status: u16, value: &Value) -> Result<Response, Infallible> {
    Ok(Response {
        status,
        location: None,
        body: serde_json::to_vec(value).unwrap(),
    })
}

fn legacy_pool() -> Value {
    json!({
        "warehouse_id": NORTH, "warehouse_code": null, "warehouse_name": null,
        "location_id": null, "location_code": null, "location_name": null, "location_path": null,
        "sku": "NUT-8", "revision": null, "unit": "EA",
        "physical": null, "reserved": null, "available": "5"
    })
}

#[test]
fn directory_retains_filters_and_opaque_cursor_in_one_scope() {
    let query = json!({
        "sku_prefix": "NUT", "warehouse_id": NORTH, "placement": "pool", "include_empty": true,
        "sort": "available", "order": "desc", "limit": 1
    });
    let browse = StockDirectoryBrowse::new(serde_json::from_value(query.clone()).unwrap()).unwrap();
    let calls = Cell::new(0);
    let mut transport = ScopedTransport::new(SCOPE, |scope, request: Request| {
        assert_eq!(scope, SCOPE);
        assert_eq!(request.method, Method::Get);
        assert_eq!(request.path, "/v1/inventory/stock");
        assert!(request.body.is_none());
        let call = calls.replace(calls.get() + 1);
        let mut expected = query.clone();
        if call == 0 {
            assert_eq!(request.query, Some(expected));
            reply(200, &json!({"rows": [legacy_pool()], "next_after": CURSOR}))
        } else {
            expected["after"] = json!(CURSOR);
            assert_eq!(request.query, Some(expected));
            reply(200, &json!({"rows": [], "next_after": null}))
        }
    });
    let mut client = Client::with_transport(&mut transport).unwrap();
    let page = client.stock_directory(&browse).unwrap();
    let row = &page.rows[0];
    assert_eq!(row.quantities.physical, None);
    assert_eq!(row.quantities.reserved, None);
    assert_eq!(row.quantities.available.get(), 5);
    assert_eq!(serde_json::to_value(row).unwrap(), legacy_pool());
    let next = page.next.unwrap();

    for foreign in [
        Scope {
            tenant_id: SOUTH,
            ..SCOPE
        },
        Scope {
            organization_id: SOUTH,
            ..SCOPE
        },
    ] {
        let mut foreign = ScopedTransport::new(foreign, |_, _| -> Result<Response, Infallible> {
            panic!("foreign stock cursor reached the transport")
        });
        assert!(matches!(
            Client::with_transport(&mut foreign)
                .unwrap()
                .stock_directory(&next),
            Err(ClientError::ScopeMismatch)
        ));
    }

    let last = client.stock_directory(&next).unwrap();
    assert!(last.rows.is_empty() && last.next.is_none());
    assert_eq!(calls.get(), 2);
}

#[test]
fn directory_rejects_bad_filters_pages_and_missing_unknowns() {
    for query in [
        StockDirectoryQuery {
            revision: Some("A".into()),
            ..Default::default()
        },
        StockDirectoryQuery {
            sku: Some("NUT-8".into()),
            sku_prefix: Some("NUT".into()),
            ..Default::default()
        },
        StockDirectoryQuery {
            location_id: Some(AISLE),
            placement: Some(StockPlacement::Pool),
            ..Default::default()
        },
    ] {
        assert!(matches!(
            StockDirectoryBrowse::new(query),
            Err(ValidationError::StockDirectoryFilters)
        ));
    }
    for limit in [0, 51] {
        assert!(matches!(
            StockDirectoryBrowse::new(StockDirectoryQuery {
                limit: Some(limit),
                ..Default::default()
            }),
            Err(ValidationError::Limit)
        ));
    }
    let browse = StockDirectoryBrowse::new(StockDirectoryQuery {
        warehouse_id: Some(NORTH),
        limit: Some(1),
        ..Default::default()
    })
    .unwrap();
    let read = |value: &Value| {
        let mut transport = ScopedTransport::new(SCOPE, |_, _| reply(200, value));
        Client::with_transport(&mut transport)
            .unwrap()
            .stock_directory(&browse)
    };
    for field in [
        "physical",
        "reserved",
        "location_path",
        "warehouse_name",
        "revision",
    ] {
        let mut row = legacy_pool();
        row.as_object_mut().unwrap().remove(field);
        assert!(
            matches!(
                read(&json!({"rows": [row], "next_after": null})),
                Err(ClientError::InvalidResponse)
            ),
            "accepted missing {field}"
        );
    }
    let mut foreign_row = legacy_pool();
    foreign_row["warehouse_id"] = json!(SOUTH);
    let mut bad_quantity = legacy_pool();
    bad_quantity["physical"] = json!("0");
    let mut oversized_quantity = legacy_pool();
    oversized_quantity["available"] = json!("10000000000");
    for body in [
        json!({"rows": []}),
        json!({"rows": [], "next_after": CURSOR}),
        json!({"rows": [legacy_pool()], "next_after": "0012ABCDEF"}),
        json!({"rows": [foreign_row], "next_after": null}),
        json!({"rows": [bad_quantity], "next_after": null}),
        json!({"rows": [oversized_quantity], "next_after": null}),
    ] {
        assert!(matches!(read(&body), Err(ClientError::InvalidResponse)));
    }
}

#[test]
fn directory_reports_owner_errors_without_decoding_or_retrying() {
    for (status, error) in [
        (400, OwnerError::InvalidRequest),
        (401, OwnerError::Unauthorized),
        (403, OwnerError::Forbidden),
        (503, OwnerError::Unavailable),
    ] {
        let mut calls = 0;
        let mut transport = ScopedTransport::new(SCOPE, |_, _| {
            calls += 1;
            Ok::<_, Infallible>(Response {
                status,
                location: None,
                body: b"redacted".to_vec(),
            })
        });
        let result = Client::with_transport(&mut transport)
            .unwrap()
            .stock_directory(&StockDirectoryBrowse::default());
        assert!(matches!(result, Err(ClientError::Owner(value)) if value == error));
        assert_eq!(calls, 1);
    }
}

fn cross_warehouse_command() -> Value {
    json!({
        "movement_id": MOVEMENT, "source_location_id": AISLE, "destination_location_id": DOCK,
        "expected_revision": 5, "destination_warehouse_id": SOUTH, "destination_expected_revision": 2,
        "sku": "BOLT-8", "revision": "A", "quantity": "30", "business_reference": "REBALANCE"
    })
}

#[test]
fn crossing_sends_both_revisions_and_replays_only_on_explicit_call() {
    let wire = cross_warehouse_command();
    for missing in ["destination_warehouse_id", "destination_expected_revision"] {
        let mut incomplete = wire.clone();
        incomplete.as_object_mut().unwrap().remove(missing);
        assert!(serde_json::from_value::<CrossWarehouseTransfer>(incomplete).is_err());
    }
    let command: CrossWarehouseTransfer = serde_json::from_value(wire.clone()).unwrap();
    let calls = Cell::new(0);
    let mut transport = ScopedTransport::new(SCOPE, |scope, request: Request| {
        assert_eq!(scope, SCOPE);
        assert_eq!(request.method, Method::Post);
        assert_eq!(
            request.path,
            format!("/v1/inventory/warehouses/{NORTH}/stock-transfers")
        );
        assert_eq!(request.body.as_ref(), Some(&wire));
        assert!(request.query.is_none());
        let call = calls.replace(calls.get() + 1);
        let (status, id) = match call {
            0 => return Err("adapter exchange failed"),
            1 => (200, MOVEMENT),
            2 => (201, MOVEMENT),
            3 => (201, SOUTH),
            4 => (404, MOVEMENT),
            5 => (409, MOVEMENT),
            _ => panic!("unexpected send"),
        };
        Ok(reply(status, &json!({"movement_id": id})).unwrap())
    });
    let mut client = Client::with_transport(&mut transport).unwrap();
    let invalid = CrossWarehouseTransfer {
        destination_warehouse_id: NORTH,
        ..command.clone()
    };
    assert!(matches!(
        client.transfer_between_warehouses(NORTH, &invalid),
        Err(ClientError::Input(ValidationError::SameWarehouse))
    ));
    assert_eq!(calls.get(), 0);

    assert!(matches!(
        client.transfer_between_warehouses(NORTH, &command),
        Err(ClientError::Transport(_))
    ));
    assert_eq!(calls.get(), 1);
    assert_eq!(
        client.transfer_between_warehouses(NORTH, &command).unwrap(),
        MovementOutcome::Replayed {
            movement_id: MOVEMENT
        },
    );
    assert_eq!(
        client.transfer_between_warehouses(NORTH, &command).unwrap(),
        MovementOutcome::Committed {
            movement_id: MOVEMENT
        },
    );
    assert!(matches!(
        client.transfer_between_warehouses(NORTH, &command),
        Err(ClientError::InvalidResponse)
    ));
    assert!(matches!(
        client.transfer_between_warehouses(NORTH, &command),
        Err(ClientError::Owner(OwnerError::NotFound))
    ));
    assert!(matches!(
        client.transfer_between_warehouses(NORTH, &command),
        Err(ClientError::Owner(OwnerError::Conflict))
    ));
    assert_eq!(calls.get(), 6);
}

#[test]
fn crossing_journal_keeps_both_endpoints_and_validates_the_signed_side() {
    let issue = json!({
        "kind": "location-transfer", "recorded_at": "2026-01-03T00:00:00Z",
        "actor": "fixture-actor", "item": {"sku": "BOLT-8", "revision": "A"}, "unit": "EA",
        "quantity": "30", "warehouse_delta": "-30",
        "source": {"location_id": AISLE, "warehouse_id": NORTH},
        "destination": {"location_id": DOCK, "warehouse_id": SOUTH},
        "references": {"movement_id": MOVEMENT, "business_reference": "REBALANCE"}
    });
    let mut receipt = issue.clone();
    receipt["kind"] = json!("location-transfer-receipt");
    receipt["warehouse_delta"] = json!("30");
    let read = |warehouse, row: &Value| {
        let mut transport = ScopedTransport::new(SCOPE, |_, _| {
            reply(200, &json!({"rows": [row], "next_after": null}))
        });
        Client::with_transport(&mut transport)
            .unwrap()
            .extended_journal(warehouse, &JournalBrowse::default())
    };
    let outgoing = read(NORTH, &issue).unwrap().rows.remove(0);
    let incoming = read(SOUTH, &receipt).unwrap().rows.remove(0);
    assert_eq!(
        outgoing.kind,
        ExtendedMovementKind::Standard(MovementKind::LocationTransfer)
    );
    assert_eq!(incoming.kind, ExtendedMovementKind::LocationTransferReceipt);
    assert_eq!(incoming.source.unwrap().warehouse_id, Some(NORTH));
    assert_eq!(incoming.destination.unwrap().warehouse_id, Some(SOUTH));
    assert_eq!(incoming.references.movement_id, Some(MOVEMENT));
    assert_eq!(serde_json::to_value(outgoing).unwrap(), issue);
    assert_eq!(serde_json::to_value(incoming).unwrap(), receipt);
    assert!(matches!(
        read(NORTH, &receipt),
        Err(ClientError::InvalidResponse)
    ));
    assert!(matches!(
        read(SOUTH, &issue),
        Err(ClientError::InvalidResponse)
    ));
    for (field, invalid) in [
        ("source", json!({"location_id": AISLE})),
        (
            "destination",
            json!({"location_id": DOCK, "warehouse_id": NORTH}),
        ),
        ("warehouse_delta", json!("0")),
    ] {
        let mut invalid_issue = issue.clone();
        invalid_issue[field] = invalid;
        assert!(matches!(
            read(NORTH, &invalid_issue),
            Err(ClientError::InvalidResponse)
        ));
    }

    let mut same_warehouse = issue.clone();
    same_warehouse["source"] = json!({"location_id": AISLE});
    same_warehouse["destination"] = json!({"location_id": DOCK});
    same_warehouse["warehouse_delta"] = json!("0");
    same_warehouse["references"]["movement_id"] = json!(Uuid::from_u128(106));
    for (warehouse, crossing) in [(NORTH, issue), (SOUTH, receipt)] {
        let rows = json!([same_warehouse, crossing]);
        let mut transport = ScopedTransport::new(SCOPE, |_, _| {
            reply(200, &json!({"rows": rows, "next_after": CURSOR}))
        });
        let mut client = Client::with_transport(&mut transport).unwrap();
        let browse = JournalBrowse::new(Some(2)).unwrap();
        assert!(matches!(
            client.journal(warehouse, &browse),
            Err(ClientError::UnsupportedJournalMovement)
        ));
        let page = client.extended_journal(warehouse, &browse).unwrap();
        assert_eq!(serde_json::to_value(page.rows).unwrap(), rows);
        assert!(page.next.is_some());
    }
}
