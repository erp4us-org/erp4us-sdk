//! Fixture reader: read one synthetic bearer token per stdin line from a private peer.
use erp4us_workspace_session::{Client, Error, HeaderValue, Peer, VerifiedSession};
use serde_json::{Value, json};
use std::{env, io, time::Duration};

fn projection(session: VerifiedSession) -> Value {
    let grants: Vec<_> = session
        .grants
        .into_iter()
        .map(|grant| {
            let mut item = json!({
                "tenant_id": grant.scope.tenant_id,
                "organization_id": grant.scope.organization_id,
                "permissions": grant.permissions,
            });
            if let Some(name) = grant.labels.tenant_name {
                item["tenant_name"] = name.into();
            }
            if let Some(name) = grant.labels.organization_name {
                item["organization_name"] = name.into();
            }
            item
        })
        .collect();
    let mut result = json!({"actor_id": session.actor.actor_id, "grants": grants});
    if let Some(name) = session.actor.display_name {
        result["display_name"] = name.into();
    }
    if !session.platform_permissions.is_empty() {
        result["platform_permissions"] = json!(session.platform_permissions);
    }
    result
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let address = env::args()
        .nth(1)
        .ok_or("expected configured owner address")?;
    let peer = Peer::new(&address, &address, Duration::from_secs(5))?;
    let client = Client::new(&peer);
    for token in io::stdin().lines() {
        let token = token?;
        let mut bearer = match HeaderValue::try_from(format!("Bearer {token}")) {
            Ok(value) if !token.is_empty() && token.len() <= 8192 => value,
            _ => {
                println!("{}", json!({"error": "invalid credential input"}));
                continue;
            }
        };
        bearer.set_sensitive(true);
        let result = match client.read(&bearer).await {
            Ok(session) => json!({"session": projection(session)}),
            Err(error) => json!({"error": match error {
                Error::Unauthenticated => "unauthenticated",
                Error::Forbidden => "forbidden",
                Error::Unavailable => "unavailable",
                _ => "session read failed",
            }}),
        };
        println!("{result}");
    }
    Ok(())
}
