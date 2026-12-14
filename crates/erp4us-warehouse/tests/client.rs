use erp4us_warehouse::{
    Browse, BusinessReference, Client, ClientError, DispatchPosting, Each, ExtendedMovement,
    JournalBrowse, LayoutRevision, Method, Movement, MovementEndpoint, MovementItem, MovementKind,
    MovementOutcome, OwnerError, Page, Placement, PlacementOutcome, Request, ReservationOutcome,
    ReserveStock, Response, ReverseTransfer, Scope, SettleReservation, SettlementAction,
    SettlementReason, StockSelection, Transfer, ValidationError,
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

#[test]
fn located_stock_accepts_holds_and_requires_complete_balances() {
    let mut body = json!({
        "warehouse_id":WAREHOUSE, "location_id":null, "sku":"BOOK-1", "revision":null,
        "unit":"EA", "total":{"physical":"3","reserved":"2","available":"1"},
        "buckets":[{"location_id":BIN,"physical":"3","reserved":"2","available":"1"}],
    });
    assert_eq!(
        read_stock(body.clone()).unwrap().buckets[0]
            .quantities
            .reserved,
        Some(Each::new(2).unwrap())
    );
    body["buckets"][0]["reserved"] = json!("3");
    assert!(matches!(
        read_stock(body.clone()),
        Err(ClientError::InvalidResponse)
    ));
    body["total"] = json!({"physical":null,"reserved":null,"available":"1"});
    body["buckets"][0] = json!({"location_id":BIN,"physical":null,"reserved":null,"available":"1"});
    assert!(matches!(
        read_stock(body),
        Err(ClientError::InvalidResponse)
    ));
}

fn reserve_command() -> Value {
    json!({
        "reservation_id":MOVEMENT, "location_id":BIN, "expected_revision":4,
        "sku":"BOOK-1", "quantity":"3", "business_reference":"PICK-10",
    })
}

fn allocation() -> Value {
    json!({
        "reservation_id":MOVEMENT, "location_id":BIN, "sku":"BOOK-1", "revision":null, "unit":"EA",
        "requested":"3", "allocated":"2", "shortage":"1", "business_reference":"PICK-10",
        "actor":SCOPE.tenant_id, "recorded_at":"2026-01-01T00:00:00Z",
    })
}

fn settlement() -> Value {
    json!({
        "action":"consume", "reason":"Pick used", "quantity":"2", "physical_delta":"-2",
        "actor":SCOPE.organization_id, "recorded_at":"2026-01-02T00:00:00Z",
    })
}

#[test]
fn reservations_use_exact_scoped_routes_and_return_immutable_results() {
    let command = reserve_command();
    let reserve: ReserveStock = serde_json::from_value(command.clone()).unwrap();
    let close = SettleReservation {
        action: SettlementAction::Consume,
        reason: SettlementReason::new("Pick used").unwrap(),
    };
    let collection = format!("/v1/inventory/warehouses/{WAREHOUSE}/stock-reservations");
    let resource = format!("{collection}/{MOVEMENT}");
    let calls = Cell::new(0);
    let mut client = Client::new(SCOPE, |scope, request| {
        assert_eq!(scope, SCOPE);
        assert_eq!(request.query, None);
        let call = calls.get();
        calls.set(call + 1);
        match call {
            0 | 4 => {
                assert_eq!(
                    (request.method, request.path),
                    (Method::Post, collection.clone())
                );
                assert_eq!(request.body, Some(command.clone()));
                response(if call == 0 { 201 } else { 200 }, allocation())
            }
            1 | 3 => {
                assert_eq!(
                    (request.method, request.path),
                    (Method::Get, resource.clone())
                );
                assert_eq!(request.body, None);
                let closed = (call == 3).then(settlement);
                response(200, json!({"allocation":allocation(),"settlement":closed}))
            }
            2 | 5 => {
                assert_eq!(
                    (request.method, request.path),
                    (Method::Put, format!("{resource}/settlement"))
                );
                assert_eq!(
                    request.body,
                    Some(json!({"action":"consume","reason":"Pick used"}))
                );
                response(if call == 2 { 201 } else { 200 }, settlement())
            }
            _ => panic!("unexpected adapter invocation"),
        }
    })
    .unwrap();
    let ReservationOutcome::Committed(original) = client.reserve(WAREHOUSE, &reserve).unwrap()
    else {
        panic!("201 must commit");
    };
    assert_eq!((original.allocated.get(), original.shortage.get()), (2, 1));
    let pending = client.reservation(WAREHOUSE, MOVEMENT).unwrap();
    assert_eq!(pending.allocation, original);
    assert!(pending.settlement.is_none());
    let ReservationOutcome::Committed(closed) = client.settle(WAREHOUSE, MOVEMENT, &close).unwrap()
    else {
        panic!("201 must commit");
    };
    assert_eq!(closed.physical_delta.get(), -2);
    let read = client.reservation(WAREHOUSE, MOVEMENT).unwrap();
    assert_eq!(read.allocation, original);
    assert_eq!(read.settlement.as_ref(), Some(&closed));
    assert_eq!(
        client.reserve(WAREHOUSE, &reserve).unwrap(),
        ReservationOutcome::Replayed(original)
    );
    assert_eq!(
        client.settle(WAREHOUSE, MOVEMENT, &close).unwrap(),
        ReservationOutcome::Replayed(closed)
    );
    assert_eq!(calls.get(), 6);
}

#[test]
fn reservations_validate_commands_before_io_and_redact_errors() {
    for (field, invalid) in [
        ("reservation_id", json!(Uuid::nil())),
        ("expected_revision", json!(0)),
        ("quantity", json!("01")),
        ("quantity", json!(3)),
        ("business_reference", json!(" padded")),
    ] {
        let mut command = reserve_command();
        command[field] = invalid;
        assert!(serde_json::from_value::<ReserveStock>(command).is_err());
    }
    assert!(BusinessReference::new("a".repeat(120)).is_ok());
    assert_eq!(
        BusinessReference::new("a".repeat(121)),
        Err(ValidationError::BusinessReference)
    );
    assert_eq!(SettlementReason::new("a\nb"), Err(ValidationError::Reason));

    let mut command: ReserveStock = serde_json::from_value(reserve_command()).unwrap();
    let mut client = Client::new(SCOPE, |_, _| -> Result<Response, Infallible> {
        panic!("invalid command must not reach the adapter")
    })
    .unwrap();
    for quantity in [0, 1_000_001] {
        command.quantity = Each::new(quantity).unwrap();
        assert!(matches!(
            client.reserve(WAREHOUSE, &command),
            Err(ClientError::Input(ValidationError::Quantity))
        ));
    }
    command.quantity = Each::new(1_000_000).unwrap();
    command.item.revision = Some("invalid revision".into());
    assert!(matches!(
        client.reserve(WAREHOUSE, &command),
        Err(ClientError::Input(ValidationError::Item))
    ));
    command.item.revision = None;
    for status in [401, 403, 404, 409, 503] {
        let calls = Cell::new(0);
        let error = Client::new(SCOPE, |_, _| {
            calls.set(calls.get() + 1);
            response(status, json!({"private":"synthetic private detail"}))
        })
        .unwrap()
        .reserve(WAREHOUSE, &command)
        .unwrap_err();
        assert!(matches!(error, ClientError::Owner(owner) if owner == OwnerError::from(status)));
        assert!(!format!("{error} {error:?}").contains("synthetic private detail"));
        assert_eq!(calls.get(), 1);
    }
    let error = Client::new(SCOPE, |_, _| Err("synthetic adapter detail"))
        .unwrap()
        .reserve(WAREHOUSE, &command)
        .unwrap_err();
    assert!(matches!(error, ClientError::Transport(_)));
    assert!(!format!("{error} {error:?}").contains("synthetic adapter detail"));
}

#[test]
fn reservations_reject_inconsistent_owner_evidence() {
    let reserve: ReserveStock = serde_json::from_value(reserve_command()).unwrap();
    for (field, invalid) in [
        ("reservation_id", json!(BIN)),
        ("location_id", json!(WAREHOUSE)),
        ("requested", json!("0")),
        ("allocated", json!("4")),
        ("shortage", json!("01")),
        ("business_reference", json!("OTHER")),
        ("actor", json!(Uuid::nil())),
        ("unit", json!("KG")),
    ] {
        let mut invalid_allocation = allocation();
        invalid_allocation[field] = invalid;
        let mut client =
            Client::new(SCOPE, |_, _| response(201, invalid_allocation.clone())).unwrap();
        assert!(matches!(
            client.reserve(WAREHOUSE, &reserve),
            Err(ClientError::InvalidResponse)
        ));
    }
    let mut client = Client::new(SCOPE, |_, _| {
        response(200, json!({"allocation":allocation()}))
    })
    .unwrap();
    assert!(matches!(
        client.reservation(WAREHOUSE, MOVEMENT),
        Err(ClientError::InvalidResponse)
    ));
    for (quantity, delta) in [("0", "0"), ("1", "-1"), ("2", "2"), ("2", "-02")] {
        let mut invalid = settlement();
        invalid["quantity"] = json!(quantity);
        invalid["physical_delta"] = json!(delta);
        let mut client = Client::new(SCOPE, |_, _| {
            response(200, json!({"allocation":allocation(),"settlement":invalid}))
        })
        .unwrap();
        assert!(matches!(
            client.reservation(WAREHOUSE, MOVEMENT),
            Err(ClientError::InvalidResponse)
        ));
    }

    let mut zero = allocation();
    zero["allocated"] = json!("0");
    zero["shortage"] = json!("3");
    let mut released = settlement();
    released["action"] = json!("release");
    released["quantity"] = json!("0");
    released["physical_delta"] = json!("0");
    let mut client = Client::new(SCOPE, |_, _| {
        response(200, json!({"allocation":zero,"settlement":released}))
    })
    .unwrap();
    let read = client.reservation(WAREHOUSE, MOVEMENT).unwrap();
    assert_eq!(read.allocation.allocated.get(), 0);
    assert_eq!(read.settlement.unwrap().action, SettlementAction::Release);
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
    let mut foreign = erp4us_owner_http::ScopedTransport::new(
        erp4us_owner_http::Scope {
            tenant_id: SCOPE.tenant_id,
            organization_id: BIN,
        },
        |_, _| -> Result<erp4us_owner_http::Response, Infallible> {
            panic!("foreign cursor reached the transport")
        },
    );
    assert!(matches!(
        Client::with_transport(&mut foreign)
            .unwrap()
            .locations(WAREHOUSE, &second),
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

fn legacy_dispatch() -> Value {
    json!({
        "kind":"dispatch-posting", "recorded_at":"2026-01-02T00:00:00Z",
        "actor":"fixture-actor", "item":{"article_id":BIN}, "unit":"EA",
        "quantity":"-2", "warehouse_delta":"-2", "source":{"location_id":null},
        "destination":null, "references":{"dispatch_id":MOVEMENT}
    })
}

// Downstream-style compile fixture: old endpoint literals, exhaustive kind
// matches, and the original journal return type must remain usable together.
#[test]
fn original_journal_types_are_source_compatible() {
    let response_body = json!({"rows":[legacy_dispatch()], "next_after":null});
    let mut client = Client::new(SCOPE, |_, _| response(200, response_body.clone())).unwrap();
    let page: Page<Movement, JournalBrowse> = client
        .journal(WAREHOUSE, &JournalBrowse::default())
        .unwrap();
    let row = &page.rows[0];
    let is_internal = match row.kind {
        MovementKind::PreviewOpening
        | MovementKind::PurchaseReceipt
        | MovementKind::ProductionPosting
        | MovementKind::DispatchPosting => false,
        MovementKind::LocationPlacement
        | MovementKind::LocationTransfer
        | MovementKind::LocationTransferReversal => true,
    };
    assert!(!is_internal);
    assert_eq!(row.source, Some(MovementEndpoint { location_id: None }));
    assert_eq!(serde_json::to_value(row).unwrap(), legacy_dispatch());
}

#[test]
fn dispatch_posting_matches_only_the_exact_committed_pool_debit() {
    let dispatch = Uuid::from_u128(104);
    let body = json!({
        "kind":"dispatch-posting", "recorded_at":"2026-11-28T10:30:02Z",
        "actor":"fixture-actor", "item":{"sku":"NM-1000","revision":"A"}, "unit":"EA",
        "quantity":"-10", "warehouse_delta":"-10", "source":{"location_id":null},
        "destination":null, "references":{"dispatch_id":dispatch,"posting_id":MOVEMENT}
    });
    let mut client = Client::new(SCOPE, |scope, request| {
        assert_eq!(scope, SCOPE);
        assert_eq!(
            request.path,
            format!("/v1/inventory/warehouses/{WAREHOUSE}/stock-movements")
        );
        response(
            200,
            json!({"rows":[&body, legacy_dispatch()], "next_after":null}),
        )
    })
    .unwrap();
    let page = client
        .extended_journal(WAREHOUSE, &JournalBrowse::default())
        .unwrap();

    let posting = DispatchPosting {
        dispatch_id: dispatch,
        posting_id: MOVEMENT,
        sku: "NM-1000",
        product_revision: "A",
        quantity: Each::new(10).unwrap(),
        posted_at: "2026-11-28T11:30:02+01:00",
    };
    assert!(page.rows[0].matches_dispatch_posting(&posting));
    assert!(!page.rows[1].matches_dispatch_posting(&posting));
    for (field, value) in [
        ("kind", json!("production-posting")),
        ("item", json!({"sku":"NM-1001","revision":"A"})),
        ("item", json!({"sku":"NM-1000","revision":"B"})),
        ("item", json!({"sku":"NM-1000","revision":null})),
        ("source", json!({"location_id":BIN})),
        ("destination", json!({"location_id":null})),
        ("recorded_at", json!("2026-11-28T10:30:03Z")),
        ("quantity", json!("-6")),
        ("warehouse_delta", json!("0")),
        (
            "references",
            json!({"dispatch_id":dispatch,"posting_id":BIN}),
        ),
        (
            "references",
            json!({"dispatch_id":BIN,"posting_id":MOVEMENT}),
        ),
        ("references", json!({"dispatch_id":dispatch})),
    ] {
        let mut altered = body.clone();
        altered[field] = value;
        let movement: ExtendedMovement = serde_json::from_value(altered).unwrap();
        assert!(!movement.matches_dispatch_posting(&posting), "{field}");
    }
}

// Synthetic IDs and time, with the wire shape from the Inventory journal
// serializer and the mixed 4 + 6 located / 10 pool regression in Backend #580
// (89106b1284e75fbacf83c547ddd8410c4f102d3b).
const PRODUCTION_JOURNAL: &str = include_str!("fixtures/production-journal.json");

#[test]
fn original_journal_accepts_standalone_bin_debit_and_credit_without_receipt_refs() {
    let debit = json!({
        "kind":"production-posting", "recorded_at":"2026-12-14T12:00:00Z",
        "actor":"fixture-actor", "item":{"sku":"RAW-BAR","revision":null}, "unit":"EA",
        "quantity":"-10", "warehouse_delta":"-10", "source":{"location_id":BIN},
        "destination":null, "references":{"movement_id":MOVEMENT,"posting_id":Uuid::from_u128(104)}
    });
    let mut credit = debit.clone();
    credit["item"] = json!({"sku":"CUT-BLANK","revision":"A"});
    credit["quantity"] = json!("7");
    credit["warehouse_delta"] = json!("7");
    credit["destination"] = json!({"location_id":BIN});
    credit["source"] = Value::Null;
    credit["references"]["movement_id"] = json!(Uuid::from_u128(105));
    let mut client = Client::new(SCOPE, |_, _| {
        response(200, json!({"rows":[debit, credit], "next_after":null}))
    })
    .unwrap();
    let page = client
        .journal(WAREHOUSE, &JournalBrowse::default())
        .unwrap();
    assert_eq!(page.rows.len(), 2);
    for (row, expected) in page.rows.into_iter().zip([debit, credit.clone()]) {
        assert!(row.production_bin_debit().is_none());
        assert_eq!(serde_json::to_value(row).unwrap(), expected);
    }

    credit["destination"]["warehouse_id"] = json!(WAREHOUSE);
    let mut client = Client::new(SCOPE, |_, _| {
        response(200, json!({"rows":[credit], "next_after":null}))
    })
    .unwrap();
    assert!(matches!(
        client.extended_journal(WAREHOUSE, &JournalBrowse::default()),
        Err(ClientError::InvalidResponse)
    ));
}

#[test]
fn production_journal_preserves_both_receipt_debits_and_the_separate_pool_rows() {
    let expected: Value = serde_json::from_str(PRODUCTION_JOURNAL).unwrap();
    let mut transport = erp4us_owner_http::ScopedTransport::new(
        erp4us_owner_http::Scope {
            tenant_id: SCOPE.tenant_id,
            organization_id: SCOPE.organization_id,
        },
        |scope: erp4us_owner_http::Scope, request: Request| {
            assert_eq!(scope.headers(), SCOPE.headers());
            assert_eq!(request.method, Method::Get);
            assert_eq!(
                request.path,
                format!("/v1/inventory/warehouses/{WAREHOUSE}/stock-movements")
            );
            assert_eq!(request.query, Some(json!({"limit": 4})));
            assert!(request.body.is_none());
            Ok::<_, Infallible>(erp4us_owner_http::Response {
                status: 200,
                location: None,
                body: PRODUCTION_JOURNAL.as_bytes().to_vec(),
            })
        },
    );
    let mut client = Client::with_transport(&mut transport).unwrap();
    let browse = JournalBrowse::new(Some(4)).unwrap();
    let page = client.journal(WAREHOUSE, &browse).unwrap();
    let extended = client.extended_journal(WAREHOUSE, &browse).unwrap();
    assert!(page.next.is_none());
    assert!(extended.next.is_none());
    assert_eq!(serde_json::to_value(&page.rows).unwrap(), expected["rows"]);
    assert_eq!(
        serde_json::to_value(&extended.rows).unwrap(),
        expected["rows"]
    );

    let debits: Vec<_> = page
        .rows
        .iter()
        .map(Movement::production_bin_debit)
        .collect();
    assert!(
        extended
            .rows
            .iter()
            .map(|row| row.production_bin_debit())
            .eq(debits.iter().copied())
    );
    let [Some(first), Some(second), None, None] = debits.as_slice() else {
        panic!("expected two bin debits, a pool debit and a pool output");
    };
    assert_eq!(first.posting_id, MOVEMENT);
    assert_eq!(first.posting_id, second.posting_id);
    assert_eq!(first.plan_id, Uuid::from_u128(107));
    assert_eq!(first.plan_id, second.plan_id);
    assert_eq!(
        (
            first.receipt_id,
            first.source_location_id,
            first.warehouse_delta.get()
        ),
        (Uuid::from_u128(106), Uuid::from_u128(104), -6)
    );
    assert_eq!(
        (
            second.receipt_id,
            second.source_location_id,
            second.warehouse_delta.get()
        ),
        (Uuid::from_u128(105), BIN, -4)
    );
    // The warehouse view counts each input row once, not the projection on
    // top of its row, and keeps the separate output item out of the input sum.
    let input_delta: i64 = page
        .rows
        .iter()
        .filter(|row| row.item == page.rows[0].item)
        .map(|row| row.warehouse_delta.get())
        .sum();
    assert_eq!(input_delta, -20);
}

#[test]
fn production_journal_rejects_inconsistent_bin_evidence_without_returning_a_partial_page() {
    let valid: Value = serde_json::from_str(PRODUCTION_JOURNAL).unwrap();
    let assert_invalid = |body: Value| {
        let mut client = Client::new(SCOPE, |_, _| response(200, body.clone())).unwrap();
        assert!(
            matches!(
                client.extended_journal(WAREHOUSE, &JournalBrowse::default()),
                Err(ClientError::InvalidResponse)
            ),
            "accepted inconsistent row: {}",
            body["rows"][1]
        );
    };
    for (field, invalid) in [
        ("kind", json!("dispatch-posting")),
        ("source", Value::Null),
        (
            "source",
            json!({"location_id": BIN, "warehouse_id": WAREHOUSE}),
        ),
        ("source", json!({"location_id": Uuid::nil()})),
        ("destination", json!({"location_id": null})),
        ("warehouse_delta", json!("-6")),
        ("quantity", Value::Null),
        ("quantity", json!("-06")),
    ] {
        let mut malformed = valid.clone();
        malformed["rows"][1][field] = invalid;
        assert_invalid(malformed);
    }
    for invalid in ["0", "4"] {
        let mut malformed = valid.clone();
        malformed["rows"][1]["quantity"] = json!(invalid);
        malformed["rows"][1]["warehouse_delta"] = json!(invalid);
        assert_invalid(malformed);
    }
    for link in ["receipt_id", "posting_id", "plan_id"] {
        let mut malformed = valid.clone();
        malformed["rows"][1]["references"]
            .as_object_mut()
            .unwrap()
            .remove(link);
        assert_invalid(malformed.clone());
        malformed["rows"][1]["references"][link] = Value::Null;
        assert_invalid(malformed);
    }
}

#[test]
fn journal_cursor_is_opaque_and_bound_to_scope_and_warehouse() {
    let response_body = json!({"rows":[legacy_dispatch()], "next_after":"0012abcdef"});
    let calls = Cell::new(0);
    let mut client = Client::new(SCOPE, |scope, request: Request| {
        assert_eq!(scope, SCOPE);
        assert_eq!(request.method, Method::Get);
        assert_eq!(
            request.path,
            format!("/v1/inventory/warehouses/{WAREHOUSE}/stock-movements")
        );
        assert!(request.body.is_none());
        let query = if calls.replace(calls.get() + 1) == 0 {
            json!({"limit":1})
        } else {
            json!({"limit":1, "after":"0012abcdef"})
        };
        assert_eq!(request.query, Some(query));
        response(200, response_body.clone())
    })
    .unwrap();
    assert!(JournalBrowse::new(Some(0)).is_err());
    assert!(JournalBrowse::new(Some(51)).is_err());
    let page = client
        .journal(WAREHOUSE, &JournalBrowse::new(Some(1)).unwrap())
        .unwrap();
    let row = &page.rows[0];
    assert_eq!(row.kind, MovementKind::DispatchPosting);
    assert_eq!(row.item, MovementItem::Article { article_id: BIN });
    assert_eq!(row.quantity.get(), -2);
    assert_eq!(row.warehouse_delta, row.quantity);
    assert_eq!(row.source.unwrap().location_id, None);
    assert_eq!(row.destination, None);
    assert_eq!(row.references.dispatch_id, Some(MOVEMENT));

    let next = page.next.unwrap();
    assert!(matches!(
        client.journal(BIN, &next),
        Err(ClientError::WarehouseMismatch)
    ));
    for foreign in [
        Scope {
            tenant_id: BIN,
            ..SCOPE
        },
        Scope {
            organization_id: BIN,
            ..SCOPE
        },
    ] {
        let mut foreign = Client::new(foreign, |_, _| -> Result<Response, Infallible> {
            panic!("foreign journal cursor reached the transport")
        })
        .unwrap();
        assert!(matches!(
            foreign.journal(WAREHOUSE, &next),
            Err(ClientError::ScopeMismatch)
        ));
    }
    assert_eq!(calls.get(), 1);
    assert!(matches!(
        client.journal(WAREHOUSE, &next),
        Err(ClientError::InvalidResponse)
    ));
    assert_eq!(calls.get(), 2);
}

#[test]
fn journal_rejects_malformed_pages_and_movement_evidence() {
    let read = |body: Value| {
        Client::new(SCOPE, |_, _| response(200, body.clone()))
            .unwrap()
            .journal(WAREHOUSE, &JournalBrowse::new(Some(1)).unwrap())
    };
    for (field, invalid) in [
        ("kind", json!("reservation")),
        ("kind", json!("stock-count-adjustment")),
        ("unit", json!("KG")),
        ("item", json!({"sku":"BOOK-1"})),
        ("quantity", json!("-02")),
        ("quantity", json!(-2)),
        ("warehouse_delta", json!("0")),
        ("source", Value::Null),
    ] {
        let mut movement = legacy_dispatch();
        movement[field] = invalid;
        assert!(matches!(
            read(json!({"rows":[movement], "next_after":null})),
            Err(ClientError::InvalidResponse)
        ));
    }
    for page in [
        json!({"rows":[]}),
        json!({"rows":[], "next_after":"0012abcdef"}),
        json!({"rows":[legacy_dispatch()], "next_after":"0012ABCDEf"}),
        json!({"rows":[legacy_dispatch(), legacy_dispatch()], "next_after":null}),
    ] {
        assert!(matches!(read(page), Err(ClientError::InvalidResponse)));
    }

    let mut reversal = json!({
        "kind":"location-transfer-reversal", "recorded_at":"2026-01-03T00:00:00Z",
        "actor":"fixture-actor", "item":{"sku":"BOOK-1","revision":null}, "unit":"EA",
        "quantity":"2", "warehouse_delta":"0", "source":{"location_id":BIN},
        "destination":{"location_id":Uuid::from_u128(104)},
        "references":{"movement_id":MOVEMENT,"reverses":Uuid::from_u128(105),
                      "business_reference":"MOVE-1","reason":"Wrong bin"}
    });
    let page = read(json!({"rows":[reversal], "next_after":null})).unwrap();
    assert_eq!(page.rows[0].quantity.get(), 2);
    assert_eq!(page.rows[0].warehouse_delta.get(), 0);
    reversal["references"]
        .as_object_mut()
        .unwrap()
        .remove("reverses");
    assert!(matches!(
        read(json!({"rows":[reversal], "next_after":null})),
        Err(ClientError::InvalidResponse)
    ));
}

#[test]
fn transfers_and_reversals_send_exact_commands_once_and_check_acknowledgment() {
    let destination = Uuid::from_u128(104);
    let reverse_id = Uuid::from_u128(105);
    let transfer_wire = json!({
        "movement_id":MOVEMENT, "source_location_id":BIN, "destination_location_id":destination,
        "expected_revision":5, "sku":"BOOK-1", "quantity":"1000000", "business_reference":"MOVE-1"
    });
    let reverse_wire =
        json!({"movement_id":reverse_id, "expected_revision":6, "reason":"Wrong bin"});
    let transfer: Transfer = serde_json::from_value(transfer_wire.clone()).unwrap();
    let reverse: ReverseTransfer = serde_json::from_value(reverse_wire.clone()).unwrap();
    let calls = Cell::new(0);
    let mut client = Client::new(SCOPE, |_, request: Request| {
        assert_eq!(request.method, Method::Post);
        assert!(request.query.is_none());
        let path = format!("/v1/inventory/warehouses/{WAREHOUSE}/stock-transfers");
        let call = calls.replace(calls.get() + 1);
        if call <= 1 {
            assert_eq!(request.path, path);
            assert_eq!(request.body, Some(transfer_wire.clone()));
        } else {
            assert_eq!(request.path, format!("{path}/{MOVEMENT}/reversals"));
            assert_eq!(request.body, Some(reverse_wire.clone()));
        }
        match call {
            0 => Err("sensitive adapter detail"),
            1 => Ok(response(201, json!({"movement_id":MOVEMENT})).unwrap()),
            2 => Ok(response(200, json!({"movement_id":reverse_id})).unwrap()),
            3 => Ok(response(200, json!({"movement_id":MOVEMENT})).unwrap()),
            _ => panic!("unexpected send"),
        }
    })
    .unwrap();
    let invalid = Transfer {
        destination_location_id: BIN,
        ..transfer.clone()
    };
    assert!(matches!(
        client.transfer(WAREHOUSE, &invalid),
        Err(ClientError::Input(ValidationError::Locations))
    ));
    let invalid = Transfer {
        business_reference: " newline\n".into(),
        ..transfer.clone()
    };
    assert!(matches!(
        client.transfer(WAREHOUSE, &invalid),
        Err(ClientError::Input(ValidationError::BusinessReference))
    ));
    let invalid = ReverseTransfer {
        reason: " ".into(),
        ..reverse.clone()
    };
    assert!(matches!(
        client.reverse_transfer(WAREHOUSE, MOVEMENT, &invalid),
        Err(ClientError::Input(ValidationError::Reason))
    ));
    assert_eq!(calls.get(), 0);

    let error = client.transfer(WAREHOUSE, &transfer).unwrap_err();
    assert!(matches!(error, ClientError::Transport(_)));
    assert_eq!(format!("{error:?}"), "warehouse transport failed");
    assert_eq!(calls.get(), 1);
    assert_eq!(
        client.transfer(WAREHOUSE, &transfer).unwrap(),
        MovementOutcome::Committed {
            movement_id: MOVEMENT
        }
    );
    assert_eq!(
        client
            .reverse_transfer(WAREHOUSE, MOVEMENT, &reverse)
            .unwrap(),
        MovementOutcome::Replayed {
            movement_id: reverse_id
        }
    );
    assert!(matches!(
        client.reverse_transfer(WAREHOUSE, MOVEMENT, &reverse),
        Err(ClientError::InvalidResponse)
    ));
    assert_eq!(calls.get(), 4);
}
