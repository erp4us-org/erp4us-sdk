//! Partner workflow with an authorized transport supplied over JSON lines.

use erp4us_partner_catalog::{
    Browse, BrowseOptions, Client, Edit, EditPartner, Partner, Profile, RegisterPartner, Request,
    Response, Role, Scope,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    error::Error,
    io::{self, BufRead, Write},
};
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
    Browse {
        options: BrowseOptions,
    },
    Detail {
        id: Uuid,
    },
    Register {
        code: String,
        name: String,
        roles: Vec<Role>,
        profile: Option<Profile>,
    },
    Edit {
        id: Uuid,
        changes: Edit,
    },
}

#[derive(Deserialize)]
struct Reply {
    status: u16,
    location: Option<String>,
    body: Value,
}

fn main() -> Result<(), Box<dyn Error>> {
    if let Err(error) = run() {
        writeln!(io::stderr().lock(), "{error}")?;
        std::process::exit(1);
    }
    Ok(())
}

fn display(partner: &Partner, output: &mut impl Write) -> io::Result<()> {
    writeln!(
        output,
        "{}\t{}\tr{}\t{}",
        partner.id, partner.code, partner.revision, partner.name
    )
}

fn run() -> Result<(), Box<dyn Error>> {
    let argument = std::env::args()
        .nth(1)
        .ok_or("Usage: partner_workflow OPERATION_JSON")?;
    let operation: Operation = serde_json::from_str(&argument)?;
    let mut replies = io::stdin().lock().lines();
    let mut requests = io::stdout().lock();
    let send = |scope: Scope, request: Request| -> Result<Response, Box<dyn Error>> {
        writeln!(
            requests,
            "{}",
            json!({"headers": scope.headers(), "request": request})
        )?;
        requests.flush()?;
        let line = replies.next().ok_or("missing partner owner response")??;
        let reply: Reply = serde_json::from_str(&line)?;
        Ok(Response {
            status: reply.status,
            location: reply.location,
            body: serde_json::to_vec(&reply.body)?,
        })
    };
    let mut client = Client::new(operation.scope, send);
    let mut output = io::stderr().lock();
    match operation.action {
        Action::Browse { options } => {
            let mut cursor = Some(Browse::new(options)?);
            let mut found = false;
            while let Some(request) = cursor {
                let page = client.browse(&request)?;
                found |= !page.items.is_empty();
                for partner in &page.items {
                    display(partner, &mut output)?;
                }
                cursor = page.next;
            }
            if !found {
                writeln!(output, "No partners found.")?;
            }
        }
        Action::Detail { id } => display(&client.detail(id)?, &mut output)?,
        Action::Register {
            code,
            name,
            roles,
            profile,
        } => {
            let created = client.register(&RegisterPartner::new(code, name, roles, profile)?)?;
            writeln!(output, "Created: {}", created.location)?;
            display(&client.detail(created.partner.id)?, &mut output)?;
        }
        Action::Edit { id, changes } => {
            let current = client.detail(id)?;
            let command = EditPartner::new(&current, changes)?;
            client.edit(&command)?;
            display(&client.detail(id)?, &mut output)?;
        }
    }
    Ok(())
}
