use erp4us_manufacturing::{
    AsyncClient as Manufacturing, Error, KgQuantity, MeasuredDefinition, MeasuredItem,
    MeasuredRunActuals, MeasuredRunCompletion, PlannedYield, ProblemCode, ProductionRunError,
    ReleaseMeasuredDefinition, RunConflict, RunWriteOutcome,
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
    SetYield {
        sku: String,
        revision: String,
        intent: YieldIntent,
        #[serde(default)]
        discard_reply: bool,
    },
    Preview {
        definition: MeasuredDefinition,
        intent: PreviewIntent,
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

#[derive(Deserialize)]
struct YieldIntent {
    planned_yield: String,
}

#[derive(Deserialize)]
struct PreviewIntent {
    target_output: KgQuantity,
}

type Reply = Result<Value, Box<dyn std::error::Error>>;
const DISCARDED_YIELD: &str = "fixture discarded committed yield response";

fn manufacturing_error<E: 'static>(error: Error<E>) -> Reply {
    let (status, problem) = match error {
        Error::Forbidden => (403, None),
        Error::NotFound => (404, None),
        Error::Conflict(problem) => (409, problem),
        Error::Rejected(problem) => (422, problem),
        Error::InvalidInput(field) => return Ok(json!({"invalid": format!("{field:?}")})),
        _ => return Err(Box::new(error)),
    };
    if let Some(code) = problem.and_then(|problem| match problem.code {
        ProblemCode::PlannedYieldNotConfigured => Some("planned_yield_not_configured"),
        ProblemCode::UnsupportedPlannedYield => Some("unsupported_planned_yield"),
        ProblemCode::GrossInputOutOfRange => Some("gross_input_out_of_range"),
        _ => None,
    }) {
        return Ok(json!({"status": status, "code": code}));
    }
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
    let discard_yield = matches!(
        &input.action,
        Action::SetYield {
            discard_reply: true,
            ..
        }
    );
    let manufacturing = Manufacturing::with_transport(AsyncScopedTransport::new(
        input.scope,
        |scope, request, max_bytes| {
            let peer = &peer;
            let bearer = &bearer;
            async move {
                let response = peer
                    .send(bearer, scope, request, max_bytes, &[200, 201, 409, 422])
                    .await
                    .map_err(|_| "fixture Manufacturing exchange failed")?;
                if discard_yield && response.response.status == 201 {
                    return Err(DISCARDED_YIELD);
                }
                Ok(response)
            }
        },
    ));
    let warehouse = || {
        Warehouse::with_transport(AsyncScopedTransport::new(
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
        ))
    };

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
        Action::SetYield {
            sku,
            revision,
            intent,
            ..
        } => {
            let planned_yield = match PlannedYield::parse(&intent.planned_yield) {
                Ok(yield_ratio) => yield_ratio,
                Err(error) => return manufacturing_error::<&str>(Error::InvalidInput(error)),
            };
            let outcome = manufacturing
                .set_measured_planned_yield(&sku, &revision, planned_yield)
                .await;
            match outcome {
                Ok(RunWriteOutcome::Created(value)) => {
                    Ok(json!({"status": 201, "body": {"planned_yield": value}}))
                }
                Ok(RunWriteOutcome::Replayed(value)) => {
                    Ok(json!({"status": 200, "body": {"planned_yield": value}}))
                }
                Err(ProductionRunError::Uncertain(Error::Transport(DISCARDED_YIELD)))
                    if discard_yield =>
                {
                    Ok(json!({"uncertain": true}))
                }
                Err(error) => manufacturing_write::<PlannedYield, _>(Err(error)),
            }
        }
        Action::Preview { definition, intent } => match manufacturing
            .preview_measured_requirements(&definition, intent.target_output)
            .await
        {
            Ok(body) => Ok(json!({"status": 200, "body": body})),
            Err(error) => manufacturing_error(error),
        },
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
            let (status, posting) = match warehouse()?.post_measured_run(run).await {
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
        Action::Posting { run } => match warehouse()?.measured_run_posting(run).await {
            Ok(body) => Ok(json!({"status": 200, "body": body})),
            Err(error) => warehouse_error(error),
        },
        Action::Balance {
            warehouse: id,
            item,
        } => match warehouse()?.exact_pool_balance(id, &item).await {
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
