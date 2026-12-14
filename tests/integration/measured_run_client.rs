use erp4us_manufacturing::{
    AsyncClient as Manufacturing, Error, MeasuredDefinition, MeasuredItem, MeasuredRunActuals,
    MeasuredRunCompletion, ProductionRunError, ReleaseMeasuredDefinition, RunConflict,
    RunWriteOutcome,
};
use erp4us_owner_http::{
    AsyncScopedTransport, Scope,
    hyper_transport::{HeaderValue, Peer},
};
use erp4us_warehouse::{AsyncClient as Warehouse, ClientError, OwnerError, ReservationOutcome};
use serde::{Deserialize, Serialize};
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
    Release {
        sku: String,
        revision: String,
        intent: ReleaseMeasuredDefinition,
    },
    Definition {
        sku: String,
        revision: String,
    },
    Record {
        run: Uuid,
        definition: MeasuredDefinition,
        actuals: MeasuredRunActuals,
    },
    Completion {
        run: Uuid,
    },
    Post {
        run: Uuid,
        completion: Option<MeasuredRunCompletion>,
        discard_reply: bool,
    },
    Posting {
        run: Uuid,
    },
    Balance {
        warehouse: Uuid,
        item: MeasuredItem,
    },
}

type Reply = Result<Value, Box<dyn std::error::Error>>;

fn manufacturing_error<E: 'static>(error: Error<E>) -> Reply {
    let status = match error {
        Error::Forbidden => 403,
        Error::NotFound => 404,
        Error::Rejected(_) => 422,
        Error::InvalidInput(field) => return Ok(json!({"invalid": format!("{field:?}")})),
        _ => return Err(Box::new(error)),
    };
    Ok(json!({"status": status}))
}

fn manufacturing_write<T: Serialize, E: 'static>(
    outcome: Result<RunWriteOutcome<T>, ProductionRunError<E>>,
) -> Reply {
    match outcome {
        Ok(RunWriteOutcome::Created(result)) => Ok(json!({"status": 201, "body": result})),
        Ok(RunWriteOutcome::Replayed(result)) => Ok(json!({"status": 200, "body": result})),
        Err(ProductionRunError::Conflict(Some(RunConflict::MeasuredRecordExists))) => {
            Ok(json!({"status": 409}))
        }
        Err(ProductionRunError::Request(error)) => manufacturing_error(error),
        Err(error) => Err(Box::new(error)),
    }
}

fn warehouse_error<E: 'static>(error: ClientError<E>) -> Reply {
    let status = match error {
        ClientError::Owner(OwnerError::Forbidden) => 403,
        ClientError::Owner(OwnerError::NotFound) => 404,
        ClientError::Owner(OwnerError::Conflict) => 409,
        _ => return Err(Box::new(error)),
    };
    Ok(json!({"status": status}))
}

async fn run(input: Operation) -> Reply {
    let peer = Peer::new(&input.address, &input.address, Duration::from_secs(12))?;
    let bearer = HeaderValue::from_str(&input.bearer).map_err(|_| "invalid fixture bearer")?;
    let discard = matches!(
        &input.action,
        Action::Post {
            discard_reply: true,
            ..
        }
    );
    let manufacturing = Manufacturing::with_transport(AsyncScopedTransport::new(
        input.scope,
        |scope, request, max_bytes| peer.send(&bearer, scope, request, max_bytes, &[200, 201, 409]),
    ));
    let warehouse = Warehouse::with_transport(AsyncScopedTransport::new(
        input.scope,
        |scope, request: erp4us_warehouse::Request, max_bytes| {
            let peer = &peer;
            let bearer = &bearer;
            async move {
                let method = request.method.into();
                let response = peer
                    .send_scoped(
                        bearer,
                        scope,
                        request.with_method(method),
                        max_bytes,
                        &[200, 201],
                    )
                    .await
                    .map_err(|_| "fixture exchange failed")?;
                if discard && response.response.status == 201 {
                    return Err("fixture discarded committed response");
                }
                Ok(response)
            }
        },
    ))?;

    match input.action {
        Action::Release {
            sku,
            revision,
            intent,
        } => manufacturing_write(
            manufacturing
                .release_measured_definition(&sku, &revision, &intent)
                .await,
        ),
        Action::Definition { sku, revision } => {
            match manufacturing.measured_definition(&sku, &revision).await {
                Ok(body) => Ok(json!({"status": 200, "body": body})),
                Err(error) => manufacturing_error(error),
            }
        }
        Action::Record {
            run,
            definition,
            actuals,
        } => manufacturing_write(
            manufacturing
                .record_measured_run_completion(run, &definition, &actuals)
                .await,
        ),
        Action::Completion { run } => match manufacturing.measured_run_completion(run).await {
            Ok(body) => Ok(json!({"status": 200, "body": body})),
            Err(error) => manufacturing_error(error),
        },
        Action::Post {
            run, completion, ..
        } => {
            let (status, posting) = match warehouse.post_measured_run(run).await {
                Ok(ReservationOutcome::Committed(posting)) => (201, posting),
                Ok(ReservationOutcome::Replayed(posting)) => (200, posting),
                Err(ClientError::StockRunOutcomeUnknown(error))
                    if discard
                        && matches!(
                            *error,
                            ClientError::Transport("fixture discarded committed response")
                        ) =>
                {
                    return Ok(json!({"uncertain": true}));
                }
                Err(error) => return warehouse_error(error),
                _ => return Err("unexpected measured posting outcome".into()),
            };
            if completion
                .as_ref()
                .is_some_and(|expected| !posting.matches_completion(expected))
            {
                return Err("posting differs from the Manufacturing completion".into());
            }
            Ok(json!({"status": status, "body": posting}))
        }
        Action::Posting { run } => match warehouse.measured_run_posting(run).await {
            Ok(body) => Ok(json!({"status": 200, "body": body})),
            Err(error) => warehouse_error(error),
        },
        Action::Balance {
            warehouse: id,
            item,
        } => match warehouse.exact_pool_balance(id, &item).await {
            Ok(body) => Ok(json!({"status": 200, "body": body})),
            Err(error) => warehouse_error(error),
        },
    }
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
