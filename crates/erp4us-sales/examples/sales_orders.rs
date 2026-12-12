//! JSON-lines bridge for the disposable owner fixture. The adapter runs outside
//! this process; bearer tokens and endpoint URLs never enter the codec.

use erp4us_sales::{
    Client, ConfirmOrder, CreateDraft, DirectoryFilter, DirectoryQuery, Request, Response,
    SalesResponse, Scope,
};
use serde::{Deserialize, Serialize};
use std::io::{self, BufRead, Write};
use uuid::Uuid;

#[derive(Deserialize)]
struct Operation {
    scope: Scope,
    #[serde(flatten)]
    action: Action,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum Action {
    Create {
        command: CreateDraft,
    },
    Read {
        id: Uuid,
    },
    Confirm {
        id: Uuid,
        command: ConfirmOrder,
    },
    Directory {
        filter: Option<DirectoryFilter>,
        limit: Option<u8>,
    },
}

#[derive(Deserialize)]
struct Reply {
    status: u16,
    body: String,
    order_number_headers: Vec<String>,
}

fn read<T: serde::de::DeserializeOwned>(input: &mut impl BufRead) -> Result<T, &'static str> {
    let mut line = String::new();
    input
        .read_line(&mut line)
        .map_err(|_| "fixture read failed")?;
    serde_json::from_str(&line).map_err(|_| "invalid fixture input")
}

fn write(output: &mut impl Write, value: &impl Serialize) -> Result<(), &'static str> {
    serde_json::to_writer(&mut *output, value).map_err(|_| "fixture encode failed")?;
    writeln!(output)
        .and_then(|()| output.flush())
        .map_err(|_| "fixture write failed")
}

fn run() -> Result<(), String> {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let operation: Operation = read(&mut input)?;
    let mut client = Client::new(operation.scope, |scope: Scope, request: Request| {
        write(
            &mut output,
            &serde_json::json!({"headers":scope.headers(),"request":request}),
        )?;
        let reply: Reply = read(&mut input)?;
        Ok::<_, &'static str>(SalesResponse {
            response: Response {
                status: reply.status,
                location: None,
                body: reply.body.into_bytes(),
            },
            order_number_headers: reply
                .order_number_headers
                .into_iter()
                .map(String::into_bytes)
                .collect(),
        })
    });
    let result = match operation.action {
        Action::Create { command } => {
            serde_json::to_value(client.create_draft(&command).map_err(|e| e.to_string())?)
        }
        Action::Read { id } => serde_json::to_value(client.order(id).map_err(|e| e.to_string())?),
        Action::Confirm { id, command } => {
            serde_json::to_value(client.confirm(id, &command).map_err(|e| e.to_string())?)
        }
        Action::Directory { filter, limit } => {
            let query = DirectoryQuery::new(filter, limit).map_err(|e| e.to_string())?;
            let mut page = client.directory(&query).map_err(|e| e.to_string())?;
            let mut entries = page.items().to_vec();
            while let Some(next) = client.next_page(&page).map_err(|e| e.to_string())? {
                entries.extend_from_slice(next.items());
                page = next;
            }
            serde_json::to_value(entries)
        }
    }
    .map_err(|_| "fixture result encode failed")?;
    write(&mut output, &serde_json::json!({"result":result}))?;
    Ok(())
}

fn main() -> std::process::ExitCode {
    if let Err(error) = run() {
        eprintln!("{error}");
        return std::process::ExitCode::FAILURE;
    }
    std::process::ExitCode::SUCCESS
}
