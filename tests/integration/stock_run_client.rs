use erp4us_manufacturing::{
    AsyncClient as Manufacturing, ProductionRunError, RunWriteOutcome, StockRunActuals,
};
use erp4us_owner_http::{
    AsyncScopedTransport, Scope,
    hyper_transport::{HeaderValue, Peer},
};
use erp4us_warehouse::{
    AsyncClient as Warehouse, Client, ClientError, JournalBrowse, OwnerError, ReservationOutcome,
    Response,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{io, process::ExitCode, time::Duration};
use tokio::runtime::Runtime;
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
    Completion { run: Uuid },
    Record { run: Uuid, actuals: StockRunActuals },
    Posting { run: Uuid },
    Post { run: Uuid },
    Journal { warehouse: Uuid },
}

fn manufacturing_error<E: 'static>(
    error: erp4us_manufacturing::Error<E>,
) -> Result<Value, Box<dyn std::error::Error>> {
    use erp4us_manufacturing::Error;
    let status = match error {
        Error::Unauthorized => 401,
        Error::Forbidden => 403,
        Error::NotFound => 404,
        Error::Rejected(_) => 422,
        _ => return Err(Box::new(error)),
    };
    Ok(json!({"status": status}))
}

fn warehouse_error<E: 'static>(error: ClientError<E>) -> Result<Value, Box<dyn std::error::Error>> {
    let status = match error {
        ClientError::Owner(OwnerError::Unauthorized) => 401,
        ClientError::Owner(OwnerError::Forbidden) => 403,
        ClientError::Owner(OwnerError::NotFound) => 404,
        ClientError::Owner(OwnerError::Conflict) => 409,
        _ => return Err(Box::new(error)),
    };
    Ok(json!({"status": status}))
}

fn run(runtime: &Runtime, input: Operation) -> Result<Value, Box<dyn std::error::Error>> {
    let peer = Peer::new(&input.address, &input.address, Duration::from_secs(12))?;
    let bearer = HeaderValue::from_str(&input.bearer).map_err(|_| "invalid fixture bearer")?;
    if let Action::Journal { warehouse } = input.action {
        let scope = erp4us_warehouse::Scope {
            tenant_id: input.scope.tenant_id,
            organization_id: input.scope.organization_id,
        };
        let mut client = Client::new(scope, |_, request| {
            runtime
                .block_on(peer.send(&bearer, input.scope, request, 128 * 1024, &[200]))
                .map(|reply| Response {
                    status: reply.response.status,
                    body: reply.response.body,
                })
        })?;
        let journal = client.extended_journal(warehouse, &JournalBrowse::default())?;
        assert!(journal.next.is_none(), "fixture must fit one journal page");
        return Ok(json!({"status": 200, "body": journal.rows}));
    }

    runtime.block_on(async {
        let manufacturing = Manufacturing::with_transport(AsyncScopedTransport::new(
            input.scope,
            |scope, request, max_bytes| {
                peer.send(&bearer, scope, request, max_bytes, &[200, 201, 409])
            },
        ));
        let warehouse = Warehouse::with_transport(AsyncScopedTransport::new(
            input.scope,
            |scope, request, max_bytes| {
                let method = request.method.into();
                peer.send_scoped(
                    &bearer,
                    scope,
                    request.with_method(method),
                    max_bytes,
                    &[200, 201],
                )
            },
        ))?;
        match input.action {
            Action::Record { run, actuals } => match manufacturing
                .record_stock_run_completion(run, &actuals)
                .await
            {
                Ok(RunWriteOutcome::Created(result)) => Ok(json!({"status": 201, "body": result})),
                Ok(RunWriteOutcome::Replayed(result)) => Ok(json!({"status": 200, "body": result})),
                Err(ProductionRunError::Conflict(code)) => {
                    Ok(json!({"status": 409, "conflict": format!("{code:?}")}))
                }
                Err(ProductionRunError::Request(error)) => manufacturing_error(error),
                Err(error) => Err(Box::new(error) as Box<dyn std::error::Error>),
            },
            Action::Completion { run } => match manufacturing.stock_run_completion(run).await {
                Ok(result) => Ok(json!({"status": 200, "body": result})),
                Err(error) => manufacturing_error(error),
            },
            Action::Post { run } => match warehouse.post_stock_run(run).await {
                Ok(ReservationOutcome::Committed(result)) => {
                    Ok(json!({"status": 201, "body": result}))
                }
                Ok(ReservationOutcome::Replayed(result)) => {
                    Ok(json!({"status": 200, "body": result}))
                }
                Err(error) => warehouse_error(error),
                _ => Err("unexpected stock-run outcome".into()),
            },
            Action::Posting { run } => match warehouse.stock_run_posting(run).await {
                Ok(result) => Ok(json!({"status": 200, "body": result})),
                Err(error) => warehouse_error(error),
            },
            Action::Journal { .. } => Err("unexpected async journal action".into()),
        }
    })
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
    match run(&runtime, input) {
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
