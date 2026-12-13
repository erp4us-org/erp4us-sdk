//! Disposable Backend consumer built with exact Git SDK dependencies.
use erp4us_owner_http::{
    AsyncScopedTransport, Method, Request, ResponseWithMetadata, Scope,
    hyper_transport::{HeaderValue, Peer},
};
use erp4us_sales::{
    AsyncClient as Sales, ConfirmOrder, CreatePartialOrder, Error as SalesError, PartialDelivery,
    PartialLineInput, PartialOrderState,
};
use erp4us_warehouse::{
    AdmitOrderLine, AsyncClient as Inventory, ClientError, DispatchPieces, FulfillmentCommand,
    FulfillmentPosition, FulfillmentRequest, FulfillmentRevision, LayoutRevision, OrderLine,
    OwnerError, ReservationOutcome,
};
use serde::Deserialize;
use serde_json::json;
use std::{cell::Cell, io, num::NonZeroU32, time::Duration};
use uuid::Uuid;

#[derive(Deserialize)]
struct Site {
    warehouse: Uuid,
    revision: LayoutRevision,
    bin: Uuid,
}

#[derive(Deserialize)]
struct Fixture {
    sales: String,
    inventory: String,
    scope: Scope,
    foreign_scopes: [Scope; 2],
    writer: String,
    operator: String,
    operator_actor: Uuid,
    customer: Uuid,
    shipping: Site,
    source: Site,
}

async fn exchange(
    peer: &Peer,
    bearer: &HeaderValue,
    lose_reply: &Cell<bool>,
    scope: Scope,
    request: Request,
    max: usize,
) -> Result<ResponseWithMetadata, &'static str> {
    let reply = peer
        .send(bearer, scope, request, max, &[200, 201])
        .await
        .map_err(|_| "owner transport failed")?;
    if lose_reply.replace(false) {
        assert_eq!(reply.response.status, 201);
        return Err("simulated lost reply after commit");
    }
    Ok(reply)
}

fn position(position: &FulfillmentPosition) -> (i32, u64, u64, u64) {
    (
        position.revision.get(),
        position.shipped.get(),
        position.held.get(),
        position.backordered.get(),
    )
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let fixture: Fixture = serde_json::from_reader(io::stdin().lock()).expect("synthetic setup");
    let peer = |address: &str| {
        assert!(address.starts_with("127.0.0.1:"));
        Peer::new(address, address, Duration::from_secs(8)).unwrap()
    };
    let sales_peer = peer(&fixture.sales);
    let inventory_peer = peer(&fixture.inventory);
    let writer = HeaderValue::from_str(&fixture.writer).expect("fixture bearer");
    let operator = HeaderValue::from_str(&fixture.operator).expect("fixture bearer");
    let lose = Cell::new(false);
    let transport = |peer, bearer, scope| {
        let lose = &lose;
        AsyncScopedTransport::new(scope, move |scope, request, max| {
            exchange(peer, bearer, lose, scope, request, max)
        })
    };
    let scope = fixture.scope;
    let sales = Sales::with_transport(transport(&sales_peer, &writer, scope));
    let inventory =
        Inventory::with_transport(transport(&inventory_peer, &operator, scope)).unwrap();
    let create = CreatePartialOrder {
        id: Uuid::new_v4(),
        customer_id: fixture.customer,
        shipment_terms: PartialDelivery::Allowed,
        lines: [("NM-1000", "10"), ("NM-2000", "3")]
            .into_iter()
            .map(|(sku, pieces)| PartialLineInput {
                sku: sku.into(),
                product_revision: "A".into(),
                pieces: pieces.parse().unwrap(),
            })
            .collect(),
    };
    let draft = sales.create_partial_order(&create).await.unwrap();
    assert_eq!(draft.state, PartialOrderState::Draft);
    assert_eq!(sales.create_partial_order(&create).await.unwrap(), draft);
    let lines: Vec<_> = draft
        .lines
        .iter()
        .map(|line| OrderLine {
            order_id: draft.id,
            line_id: line.id,
        })
        .collect();
    let [first, second] = lines.as_slice() else {
        panic!("expected two Sales lines")
    };
    let confirm = ConfirmOrder {
        command_id: Uuid::new_v4(),
        expected_revision: NonZeroU32::MIN,
    };
    let confirmed = sales
        .confirm_partial_order(draft.id, &confirm)
        .await
        .unwrap();
    let PartialOrderState::Confirmed { order_number, .. } = &confirmed.state else {
        panic!("Sales did not return a numbered confirmation");
    };
    assert_eq!(confirmed.lines, draft.lines);
    assert_eq!(
        sales
            .confirm_partial_order(draft.id, &confirm)
            .await
            .unwrap(),
        confirmed
    );
    assert_eq!(sales.partial_order(draft.id).await.unwrap(), confirmed);

    let admission_command = AdmitOrderLine {
        warehouse_id: fixture.shipping.warehouse,
        expected_warehouse_revision: fixture.shipping.revision,
        expected_order_revision: NonZeroU32::new(2).unwrap(),
    };
    for (line, requested, held) in [(*first, 10, 6), (*second, 3, 3)] {
        let fact = sales
            .confirmed_partial_line(line.order_id, line.line_id)
            .await
            .unwrap();
        let ReservationOutcome::Committed(admitted) = inventory
            .admit_partial_order_line(line, &admission_command)
            .await
            .unwrap()
        else {
            panic!("expected a new partial admission");
        };
        assert_eq!(admitted.confirmation_event_id, fact.confirmation_event_id);
        assert_eq!(admitted.requested.get(), requested);
        assert_eq!(admitted.allocated.get(), held);
        assert_eq!(
            inventory
                .admit_partial_order_line(line, &admission_command)
                .await
                .unwrap(),
            ReservationOutcome::Replayed(admitted)
        );
        assert_eq!(
            position(&inventory.fulfillment_status(line).await.unwrap().position),
            (1, 0, held, requested - held)
        );
    }
    let command = |line, command| FulfillmentRequest {
        scope,
        line,
        command,
        command_id: Uuid::new_v4(),
        actor: fixture.operator_actor,
    };
    let dispatch = |line, revision, pieces| {
        command(
            line,
            FulfillmentCommand::Dispatch {
                expected_revision: FulfillmentRevision::new(revision).unwrap(),
                expected_warehouse_revision: fixture.shipping.revision,
                pieces: DispatchPieces::new(pieces).unwrap(),
            },
        )
    };
    let first_post = dispatch(*first, 1, 6);
    let denied = Inventory::with_transport(transport(&inventory_peer, &writer, scope)).unwrap();
    assert!(matches!(
        denied.apply_fulfillment(&first_post).await,
        Err(ClientError::Owner(OwnerError::Forbidden))
    ));
    for selected in fixture.foreign_scopes {
        let other_sales = Sales::with_transport(transport(&sales_peer, &operator, selected));
        assert!(matches!(
            other_sales.partial_order(draft.id).await,
            Err(SalesError::NotFound)
        ));
        let other_inventory =
            Inventory::with_transport(transport(&inventory_peer, &operator, selected)).unwrap();
        assert!(matches!(
            other_inventory.fulfillment_status(*first).await,
            Err(ClientError::Owner(OwnerError::NotFound))
        ));
        assert!(matches!(
            other_inventory.apply_fulfillment(&first_post).await,
            Err(ClientError::ScopeMismatch)
        ));
        assert!(matches!(
            other_inventory
                .apply_fulfillment(&FulfillmentRequest {
                    scope: selected,
                    ..first_post.clone()
                })
                .await,
            Err(ClientError::Owner(OwnerError::NotFound))
        ));
    }
    assert!(matches!(
        inventory.apply_fulfillment(&dispatch(*first, 2, 6)).await,
        Err(ClientError::Owner(OwnerError::Conflict))
    ));
    lose.set(true);
    assert!(matches!(
        inventory.apply_fulfillment(&first_post).await,
        Err(ClientError::FulfillmentOutcomeUnknown(_))
    ));
    let original = inventory
        .fulfillment_entry(*first, first_post.command_id)
        .await
        .unwrap();
    assert_eq!(original.intent, first_post.command);
    assert_eq!(position(&original.position), (2, 6, 0, 4));
    assert_eq!(original.effects[0].physical_delta.get(), -6);
    for selected in fixture.foreign_scopes {
        let other =
            Inventory::with_transport(transport(&inventory_peer, &operator, selected)).unwrap();
        assert!(matches!(
            other.fulfillment_entry(*first, first_post.command_id).await,
            Err(ClientError::Owner(OwnerError::NotFound))
        ));
    }
    let allocate = command(
        *first,
        FulfillmentCommand::Allocate {
            expected_revision: FulfillmentRevision::new(2).unwrap(),
            expected_warehouse_revision: fixture.shipping.revision,
        },
    );
    assert!(matches!(
        inventory.apply_fulfillment(&allocate).await,
        Err(ClientError::Owner(OwnerError::Conflict))
    ));

    // Reuse the owner's internal stock-transfer contract to replenish 4 EA.
    let transfer = Request::encode(Method::Post,
        format!("/v1/inventory/warehouses/{}/stock-transfers", fixture.source.warehouse),
        Some(&json!({
            "movement_id": Uuid::new_v4(), "sku": "NM-1000", "revision": "A", "unit": "EA",
            "quantity": "4", "business_reference": order_number.as_str(), "reason": "Synthetic replenishment",
            "source_location_id": fixture.source.bin, "expected_revision": fixture.source.revision,
            "destination_location_id": fixture.shipping.bin,
            "destination_warehouse_id": fixture.shipping.warehouse,
            "destination_expected_revision": fixture.shipping.revision,
        })),
    ).unwrap();
    let receipt = inventory_peer
        .send(&operator, scope, transfer, 16384, &[201])
        .await
        .unwrap();
    assert_eq!(receipt.response.status, 201);
    assert_eq!(
        position(&inventory.fulfillment_status(*first).await.unwrap().position),
        (2, 6, 0, 4)
    );
    let ReservationOutcome::Committed(allocated) =
        inventory.apply_fulfillment(&allocate).await.unwrap()
    else {
        panic!("expected new allocation");
    };
    assert_eq!(position(&allocated.position), (3, 6, 4, 0));
    assert_eq!(allocated.effects[0].held_delta.get(), 4);
    for (post, expected) in [
        (dispatch(*first, 3, 4), (4, 10, 0, 0)),
        (dispatch(*second, 1, 3), (2, 3, 0, 0)),
    ] {
        let ReservationOutcome::Committed(result) =
            inventory.apply_fulfillment(&post).await.unwrap()
        else {
            panic!("expected new dispatch");
        };
        assert_eq!(position(&result.position), expected);
        assert_eq!(
            inventory
                .fulfillment_status(post.line)
                .await
                .unwrap()
                .position,
            result.position
        );
    }
    assert_eq!(
        inventory.apply_fulfillment(&first_post).await.unwrap(),
        ReservationOutcome::Replayed(original.clone())
    );
    assert_eq!(
        inventory
            .fulfillment_entry(*first, first_post.command_id)
            .await
            .unwrap(),
        original
    );
    println!(
        "Exact Git clients reconciled Sales confirmation and Inventory postings against the live owners."
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use erp4us_owner_http::{Response, ResponseMetadata};
    use serde_json::Value;
    use std::future::{Ready, ready};

    type Reply = Ready<Result<ResponseWithMetadata, ()>>;

    fn response(status: u16, body: &Value) -> Reply {
        ready(Ok(ResponseWithMetadata {
            response: Response {
                status,
                location: None,
                body: serde_json::to_vec(body).unwrap(),
            },
            metadata: ResponseMetadata {
                content_type: vec![b"application/json".to_vec()],
                cache_control: vec![b"no-store".to_vec()],
            },
        }))
    }

    fn fixture() -> Value {
        serde_json::from_str(include_str!("partial-fulfillment-v1.json")).unwrap()
    }

    fn scope() -> Scope {
        Scope {
            tenant_id: Uuid::new_v4(),
            organization_id: Uuid::new_v4(),
        }
    }

    #[tokio::test]
    async fn sales_checks_exact_tuple_lifecycle_and_bound_without_replay() {
        let scope = scope();
        let fixtures = fixture();
        let id = serde_json::from_value(fixtures["confirmed_order"]["id"].clone()).unwrap();
        let confirm = serde_json::from_value(fixtures["confirmation_request"].clone()).unwrap();
        let line: OrderLine = serde_json::from_value(fixtures["confirmed_line"].clone()).unwrap();
        let count = Cell::new(0);
        let sales = Sales::with_transport(AsyncScopedTransport::new(
            scope,
            |selected, request: Request, max| {
                count.set(count.get() + 1);
                assert_eq!(scope, selected);
                assert!(max < 100_000);
                match request.method {
                    Method::Post => {
                        assert_eq!(
                            request.path,
                            format!("/v1/sales/partial-orders/{id}/confirmation")
                        );
                        assert_eq!(request.body.unwrap(), fixtures["confirmation_request"]);
                        let mut bad = fixtures["confirmed_order"].clone();
                        bad["revision"] = json!(1);
                        response(200, &bad)
                    }
                    Method::Get => {
                        assert_eq!(
                            request.path,
                            format!("/v1/sales/partial-orders/{id}/lines/{}", line.line_id)
                        );
                        let mut bad = fixtures["confirmed_line"].clone();
                        bad["line_id"] = json!(Uuid::new_v4());
                        response(200, &bad)
                    }
                    _ => panic!("unexpected Sales method"),
                }
            },
        ));
        assert!(matches!(
            sales.confirm_partial_order(id, &confirm).await,
            Err(SalesError::PartialOrderOutcomeUnknown(_))
        ));
        assert_eq!(count.get(), 1);
        assert!(matches!(
            sales.confirmed_partial_line(id, line.line_id).await,
            Err(SalesError::InvalidResponse)
        ));
        let create =
            serde_json::from_value::<CreatePartialOrder>(fixtures["draft_request"].clone())
                .unwrap();
        assert_eq!(
            serde_json::to_value(&create).unwrap(),
            fixtures["draft_request"]
        );
        let oversize = Sales::with_transport(AsyncScopedTransport::new(scope, |_, _, max| {
            let mut large = fixtures["confirmed_order"].clone();
            large["unknown_addition"] = json!("x".repeat(max));
            response(200, &large)
        }));
        assert!(matches!(
            oversize.partial_order(id).await,
            Err(SalesError::InvalidResponse)
        ));
        let cached = Sales::with_transport(AsyncScopedTransport::new(scope, |_, _, _| {
            ready(Ok::<_, ()>(ResponseWithMetadata {
                response: Response {
                    status: 200,
                    location: None,
                    body: serde_json::to_vec(&fixtures["confirmed_line"]).unwrap(),
                },
                metadata: ResponseMetadata {
                    content_type: vec![b"application/json".to_vec()],
                    cache_control: vec![],
                },
            }))
        }));
        assert!(matches!(
            cached.confirmed_partial_line(id, line.line_id).await,
            Err(SalesError::ResponseMetadata(_))
        ));
    }

    #[tokio::test]
    async fn inventory_distinguishes_current_position_saved_result_and_uncertain_write() {
        let scope = scope();
        let fixtures = fixture();
        let line = serde_json::from_value(fixtures["confirmed_line"].clone()).unwrap();
        let dispatch = &fixtures["dispatch_entry"];
        let mut command = FulfillmentRequest {
            scope,
            line,
            command_id: serde_json::from_value(dispatch["command_id"].clone()).unwrap(),
            actor: serde_json::from_value(dispatch["actor"].clone()).unwrap(),
            command: serde_json::from_value(dispatch["intent"].clone()).unwrap(),
        };
        let calls = Cell::new(0);
        let inventory = Inventory::with_transport(AsyncScopedTransport::new(
            scope,
            |selected, request: Request, _| {
                assert_eq!(scope, selected);
                calls.set(calls.get() + 1);
                let path = format!(
                    "/v1/inventory/order-admissions/{}/{}/fulfillment",
                    line.order_id, line.line_id
                );
                if request.path == path {
                    assert_eq!(request.method, Method::Get);
                    return response(200, &fixtures["current_status"]);
                }
                assert_eq!(
                    request.path,
                    format!("{path}/{}", dispatch["command_id"].as_str().unwrap())
                );
                if request.method == Method::Put {
                    assert_eq!(request.body.unwrap(), dispatch["intent"]);
                    return response(503, &Value::Null);
                }
                response(200, dispatch)
            },
        ))
        .unwrap();
        command.scope.organization_id = Uuid::new_v4();
        assert!(matches!(
            inventory.apply_fulfillment(&command).await,
            Err(ClientError::ScopeMismatch)
        ));
        assert_eq!(calls.get(), 0);
        command.scope = scope;
        assert!(matches!(
            inventory.apply_fulfillment(&command).await,
            Err(ClientError::FulfillmentOutcomeUnknown(_))
        ));
        assert_eq!(calls.get(), 1);
        assert_eq!(
            position(&inventory.fulfillment_status(line).await.unwrap().position),
            (4, 10, 0, 0)
        );
        assert_eq!(
            position(
                &inventory
                    .fulfillment_entry(line, command.command_id)
                    .await
                    .unwrap()
                    .position
            ),
            (2, 6, 0, 4)
        );
        let bad = Inventory::with_transport(AsyncScopedTransport::new(scope, |_, _, _| {
            let mut body = dispatch.clone();
            body["effects"][0]["physical_delta"] = json!("-5");
            response(200, &body)
        }))
        .unwrap();
        assert!(matches!(
            bad.fulfillment_entry(line, command.command_id).await,
            Err(ClientError::InvalidResponse)
        ));
        for invalid in [
            Value::Null,
            json!(6),
            json!("6.0"),
            json!("1001"),
            json!("06"),
            json!("0"),
        ] {
            let mut intent = dispatch["intent"].clone();
            intent["pieces"] = invalid;
            assert!(serde_json::from_value::<FulfillmentCommand>(intent).is_err());
        }
        let mut allocation = fixtures["allocation_entry"]["intent"].clone();
        let typed: FulfillmentCommand = serde_json::from_value(allocation.clone()).unwrap();
        assert_eq!(serde_json::to_value(typed).unwrap(), allocation);
        allocation["pieces"] = Value::Null;
        assert!(serde_json::from_value::<FulfillmentCommand>(allocation).is_err());
    }
}
