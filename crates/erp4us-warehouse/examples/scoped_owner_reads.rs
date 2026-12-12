//! Read one page per owner using one scoped adapter and a JSON-lines HTTP driver.

use erp4us_article_catalog as article;
use erp4us_owner_http::{
    ExchangeError, Method, Request, Response, Scope, ScopedTransport, exchange,
};
use erp4us_partner_catalog as partner;
use erp4us_warehouse as warehouse;
use serde::Deserialize;
use serde_json::json;
use std::{
    error::Error,
    io::{self, BufRead, Write},
    process::ExitCode,
};

#[derive(Deserialize)]
struct Reply {
    status: u16,
    body: String,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let mut input = io::stdin().lock().lines();
    let mut output = io::stdout().lock();
    let scope = input
        .next()
        .and_then(Result::ok)
        .and_then(|line| serde_json::from_str(&line).ok())
        .ok_or("invalid scope input")?;

    // The driver owns HTTP routing, credentials and deadlines. This closure
    // emits one request and waits for one reply; it never follows Location.
    let mut transport = ScopedTransport::new(scope, |scope: Scope, request| {
        writeln!(
            output,
            "{}",
            json!({"headers": scope.headers(), "request": request})
        )?;
        output.flush()?;
        let line = input.next().ok_or("missing reply")??;
        let reply: Reply = serde_json::from_str(&line)?;
        Ok::<_, Box<dyn Error>>(Response {
            status: reply.status,
            location: None,
            body: reply.body.into_bytes(),
        })
    });

    let browse = article::Browse::new(article::BrowseOptions {
        limit: Some(5),
        ..Default::default()
    })?;
    let request = Request::encode(Method::Get, article::BROWSE_PATH.into(), Some(&browse))?;
    let response =
        exchange(|| transport.send(request), &[200]).map_err(|error| -> Box<dyn Error> {
            match error {
                ExchangeError::Status(status) => article::OwnerError::from_status(status).into(),
                error => error.into(),
            }
        })?;
    let articles: article::BrowsePage = response.decode()?;
    browse.next(&articles)?;

    let browse = partner::Browse::new(partner::BrowseOptions {
        limit: Some(5),
        ..Default::default()
    })?;
    let partners = partner::Client::with_transport(&mut transport).browse(&browse)?;
    let warehouses = warehouse::Client::with_transport(&mut transport)?
        .warehouses(&warehouse::Browse::new(None, Some(5))?)?;

    writeln!(
        output,
        "{}",
        json!({
            "article_skus": articles.items.into_iter().map(|row| row.sku).collect::<Vec<_>>(),
            "partner_codes": partners.items.into_iter().map(|row| row.code).collect::<Vec<_>>(),
            "warehouse_codes": warehouses.rows.into_iter().map(|row| row.code).collect::<Vec<_>>(),
        })
    )
    .map_err(|_| "could not display owner reads")?;
    Ok(())
}
