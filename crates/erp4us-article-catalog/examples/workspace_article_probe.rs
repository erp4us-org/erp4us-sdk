//! Synthetic pinned-owner rehearsal driver. Reads fixture inputs from stdin.

use erp4us_article_catalog::{
    Scope,
    workspace::{Client, Coverage, Error, Profile, SearchResult},
};
use erp4us_owner_http::hyper_transport::{HeaderValue, Peer};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{io, net::SocketAddr, time::Duration};

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Mode {
    Search,
    Preview,
}

#[derive(Deserialize)]
struct Fixture {
    address: SocketAddr,
    authorization: String,
    scope: Scope,
    text: String,
    mode: Mode,
}

fn classical(result: SearchResult) -> Value {
    let evidence = result.evidence_path();
    match result {
        SearchResult::NoMatch => json!({
            "kind": "no_match", "source": "deterministic", "evidence": evidence
        }),
        SearchResult::Answer(data) => {
            let matches: Vec<_> = data.matches.into_iter().map(|article| json!({
                "id": article.id, "sku": article.sku, "name": article.name, "revision": article.revision
            })).collect();
            json!({"kind": "answer", "source": "deterministic", "evidence": evidence,
                   "data": {"matches": matches, "truncated": data.truncated}})
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    let fixture: Fixture =
        serde_json::from_str(&line).map_err(|_| "invalid synthetic fixture input")?;
    if !fixture.address.ip().is_loopback() {
        return Err("fixture Registry must be on loopback".into());
    }
    let address = fixture.address.to_string();
    let peer = Peer::new(&address, &address, Duration::from_secs(15))?;
    let authorization = HeaderValue::try_from(fixture.authorization)?;
    let client = Client::new(&peer, &authorization, fixture.scope);
    let result = match fixture.mode {
        Mode::Search => client.search(&fixture.text).await.map(classical),
        Mode::Preview => client.article_evidence_preview(&fixture.text).await.map(|response| {
            let coverage = match response.retrieval.coverage() {
                Coverage::Disabled => "disabled",
                Coverage::Unavailable => "unavailable",
                Coverage::Incomplete => "incomplete",
                Coverage::CompleteWithinBounds => "complete",
            };
            let items: Vec<_> = response.retrieval.items().iter().map(|item| json!({
                "profile": match item.profile() {
                    Profile::Catalog => "catalog",
                    Profile::ServiceParts => "service_parts",
                },
                "article_id": item.article_id(), "revision": item.revision(),
                "source": item.source(), "observed_at_unix_seconds": item.observed_at_unix_seconds(),
            })).collect();
            json!({"kind": "article_evidence", "classical": classical(response.classical),
                   "retrieval": {"coverage": coverage, "items": items}})
        }),
    };
    match result {
        Ok(body) => println!("{}", json!({"status": 200, "body": body})),
        Err(Error::Status(status)) => println!("{}", json!({"status": status})),
        Err(error) => return Err(error.into()),
    }
    Ok(())
}
