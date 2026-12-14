//! Runs the Git-pinned SDK as a downstream client of the live Sales owner.
use erp4us_owner_http::{
    AsyncScopedTransport, Request, ResponseWithMetadata, Scope,
    hyper_transport::{Error as TransportError, HeaderValue, Peer},
};
use erp4us_sales::{
    AsyncClient, COMBINED_DIRECTORY_PATH, CombinedDirectoryEntry, CombinedDirectoryQuery,
    DirectoryFilter, Error, OrderNumber,
};
use serde::Deserialize;
use serde_json::json;
use std::{io, time::Duration};

#[derive(Deserialize)]
struct Fixture {
    address: String,
    scope: Scope,
    bearer: String,
    operation: Operation,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Operation {
    List {
        filter: Option<DirectoryFilter>,
        count: usize,
    },
    Lookup {
        number: OrderNumber,
        expected: Outcome,
    },
}

#[derive(Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Missing,
    Legacy,
    PartialDelivery,
    Unauthorized,
    Forbidden,
    Ambiguous,
    Unavailable,
}

async fn exchange(
    peer: &Peer,
    bearer: &HeaderValue,
    scope: Scope,
    request: Request,
    cap: usize,
) -> Result<ResponseWithMetadata, TransportError> {
    assert_eq!(request.path, COMBINED_DIRECTORY_PATH);
    let reply = peer.send(bearer, scope, request, cap, &[200, 409]).await?;
    // Let the independent contract checker validate the exact HTTP body
    // passed to the SDK, with no fixture-only transformations.
    println!(
        "{}",
        json!({
            "status": reply.response.status,
            "body": std::str::from_utf8(&reply.response.body).unwrap(),
        })
    );
    Ok(reply)
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let fixture: Fixture = serde_json::from_reader(io::stdin().lock()).expect("synthetic setup");
    assert!(fixture.address.starts_with("127.0.0.1:"));
    let peer = &Peer::new(&fixture.address, &fixture.address, Duration::from_secs(12)).unwrap();
    let bearer = &HeaderValue::from_str(&fixture.bearer).expect("fixture bearer");
    let sales = AsyncClient::with_transport(AsyncScopedTransport::new(
        fixture.scope,
        |scope, request, cap| exchange(peer, bearer, scope, request, cap),
    ));
    match fixture.operation {
        Operation::Lookup { number, expected } => {
            let actual = match sales.lookup_order_number(&number).await {
                Ok(None) => Outcome::Missing,
                Ok(Some(CombinedDirectoryEntry::Legacy { .. })) => Outcome::Legacy,
                Ok(Some(CombinedDirectoryEntry::PartialDelivery { .. })) => {
                    Outcome::PartialDelivery
                }
                Err(Error::Unauthorized) => Outcome::Unauthorized,
                Err(Error::Forbidden) => Outcome::Forbidden,
                Err(Error::AmbiguousOrderNumber) => Outcome::Ambiguous,
                Err(Error::Unavailable) => Outcome::Unavailable,
                Err(error) => panic!("unexpected lookup result: {error}"),
            };
            assert_eq!(actual, expected);
        }
        Operation::List { filter, count } => {
            let query = CombinedDirectoryQuery::new(filter, Some(1)).unwrap();
            let mut page = sales.combined_directory(&query).await.unwrap();
            for index in 0..count {
                assert_eq!(page.items().len(), 1);
                if index + 1 < count {
                    page = sales.next_combined_page(&page).await.unwrap().unwrap();
                }
            }
            if count == 0 {
                assert!(page.items().is_empty());
            }
            assert!(sales.next_combined_page(&page).await.unwrap().is_none());
        }
    }
}
