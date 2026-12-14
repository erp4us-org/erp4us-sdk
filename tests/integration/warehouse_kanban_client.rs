use erp4us_owner_http::{
    AsyncScopedTransport, Scope,
    hyper_transport::{HeaderValue, Peer},
};
use erp4us_warehouse::{
    AsyncClient, FulfillKanbanRequest, KanbanRequestBrowse, KanbanStatus, SetupKanbanPoint,
    SignalKanbanEmpty, StockCountPosition,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{io, process::ExitCode, time::Duration};
use uuid::Uuid;

#[derive(Deserialize)]
struct Operation {
    scope: Scope,
    address: String,
    bearer: String,
    #[serde(flatten)]
    action: Action,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum Action {
    KanbanPoint {
        point_id: Uuid,
    },
    SetupKanbanPoint {
        point_id: Uuid,
        command: SetupKanbanPoint,
    },
    SignalKanbanEmpty {
        command: SignalKanbanEmpty,
    },
    KanbanRequests {
        point_id: Option<Uuid>,
        status: Option<KanbanStatus>,
        limit: Option<u8>,
    },
    KanbanRequest {
        request_id: Uuid,
    },
    FulfillKanbanRequest {
        request_id: Uuid,
        command: FulfillKanbanRequest,
    },
    StockForCount {
        warehouse_id: Uuid,
        position: StockCountPosition,
    },
    Location {
        warehouse_id: Uuid,
        location_id: Uuid,
    },
}

async fn run(input: Operation) -> Result<Value, Box<dyn std::error::Error>> {
    let peer = Peer::new(&input.address, &input.address, Duration::from_secs(12))?;
    let bearer = HeaderValue::from_str(&input.bearer).map_err(|_| "invalid fixture bearer")?;
    let transport = AsyncScopedTransport::new(input.scope, |scope, request, max_bytes| {
        peer.send(&bearer, scope, request, max_bytes, &[200, 201])
    });
    let client = AsyncClient::with_transport(transport)?;
    let result = match input.action {
        Action::KanbanPoint { point_id } => json!(client.kanban_point(point_id).await?),
        Action::SetupKanbanPoint { point_id, command } => {
            json!(client.setup_kanban_point(point_id, &command).await?)
        }
        Action::SignalKanbanEmpty { command } => json!(client.signal_kanban_empty(&command).await?),
        Action::KanbanRequests {
            point_id,
            status,
            limit,
        } => {
            let first = client
                .kanban_requests(&KanbanRequestBrowse::new(point_id, status, limit)?)
                .await?;
            let mut rows = first.rows;
            let mut next = first.next;
            if let Some(browse) = next {
                let second = client.kanban_requests(&browse).await?;
                rows.extend(second.rows);
                next = second.next;
            }
            json!({"rows": rows, "has_more": next.is_some()})
        }
        Action::KanbanRequest { request_id } => json!(client.kanban_request(request_id).await?),
        Action::FulfillKanbanRequest {
            request_id,
            command,
        } => {
            json!(client.fulfill_kanban_request(request_id, &command).await?)
        }
        Action::StockForCount {
            warehouse_id,
            position,
        } => {
            json!(client.stock_for_count(warehouse_id, &position).await?)
        }
        Action::Location {
            warehouse_id,
            location_id,
        } => {
            json!(client.location(warehouse_id, location_id).await?)
        }
    };
    Ok(result)
}

fn main() -> ExitCode {
    let Ok(input) = serde_json::from_reader(io::stdin().lock()) else {
        eprintln!("invalid fixture input");
        return ExitCode::FAILURE;
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("fixture runtime");
    match runtime.block_on(run(input)) {
        Ok(result) => {
            println!("{result}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
