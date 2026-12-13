//! Example for a disposable Registry with synthetic actors (see the crate README).

use erp4us_notifications::inbox::{Client, Error, HeaderValue, Page, Peer, Scope};
use std::{env, io, time::Duration};

const USAGE: &str =
    "registry_inbox <host:port> <tenant-id> <organization-id> [read|acknowledge <notification-id>]";

#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = run().await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args().skip(1).collect();
    let (address, tenant, organization, action) = match args.as_slice() {
        [address, tenant, organization, action @ ..] => (address, tenant, organization, action),
        _ => return Err(USAGE.into()),
    };
    let peer = Peer::new(address, address, Duration::from_secs(5))?;
    let scope = Scope {
        tenant_id: tenant.parse()?,
        organization_id: organization.parse()?,
    };
    // The calling application forwards its verified actor's original header.
    // The example takes the synthetic value from stdin so it is absent from argv.
    let mut authorization = String::new();
    io::stdin().read_line(&mut authorization)?;
    let bearer = HeaderValue::from_str(authorization.trim_end_matches(['\r', '\n']))?;
    let client = Client::new(&peer, &bearer, scope);
    match action {
        [] => read_inbox(&client).await?,
        [action, id] if action == "read" => client.mark_read(id.parse()?).await?,
        [action, id] if action == "acknowledge" => client.acknowledge(id.parse()?).await?,
        _ => return Err(USAGE.into()),
    }
    Ok(())
}

async fn read_inbox(client: &Client<'_>) -> Result<(), Error> {
    let count = client.count().await?;
    println!(
        "{} unread of {} observed (truncated={})",
        count.unread, count.total, count.truncated
    );
    let first = client.list(25, None).await?;
    print_page(&first);
    if let Some(cursor) = &first.next_cursor {
        print_page(&client.list(25, Some(cursor)).await?);
    }
    Ok(())
}

fn print_page(page: &Page) {
    for item in &page.items {
        println!("{} {:?}: {}", item.id, item.state, item.evidence.path());
    }
}
