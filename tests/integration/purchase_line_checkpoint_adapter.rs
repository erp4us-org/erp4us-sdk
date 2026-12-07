//! Test-only HTTP captures from the pinned Inventory transaction fixture.

use super::*;
use crate::receipt::{
    application::Owner,
    http,
    source::{fixture_auth, fixture_headers},
};
use axum::{
    Json, Router,
    http::{HeaderMap, StatusCode},
    routing::get,
};
use http_body_util::{BodyExt, Empty, Limited};
use hyper::{Request, body::Bytes, client::conn::http1};
use hyper_util::rt::TokioIo;
use std::{net::SocketAddr, path::PathBuf};
use tokio::{net::TcpListener, task::JoinSet};

const READ: &str = "inventory.purchase-receipt.read";
const SOURCE: &str = "procurement.purchase-order.receipt-source.read";

pub(super) struct Capture {
    address: SocketAddr,
    path: String,
    directory: PathBuf,
    tasks: JoinSet<std::io::Result<()>>,
}

impl Capture {
    pub(super) async fn start(store: Store) -> Self {
        let directory = PathBuf::from(std::env::var_os("SDK_LINE_CAPTURE").unwrap());
        let issuance: Value =
            serde_json::from_slice(&std::fs::read(directory.join("issued.json")).unwrap()).unwrap();
        let source = json!({"plan_id": PLAN, "lines": [issuance["source"].clone()]});
        // The published receipt-source shape is served on loopback from the
        // immutable line returned by the actual Procurement fixture.
        let auth = fixture_auth(SCOPE, None, &[SOURCE]);
        let owner_route = Router::new().route(
            &format!("/v1/procurement/proposals/by-plan/{PLAN}/purchase-orders/receipt-source"),
            get(move |headers: HeaderMap| {
                let auth = auth.clone();
                let source = source.clone();
                async move {
                    let verified = crate::query::authorize(&auth, &headers, SOURCE)?;
                    if (verified.tenant, verified.organization, verified.actor)
                        != (SCOPE.tenant, SCOPE.organization, SCOPE.actor)
                    {
                        return Err(StatusCode::FORBIDDEN);
                    }
                    Ok(Json(source))
                }
            }),
        );
        let mut tasks = JoinSet::new();
        let owner = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let peer = Owner::Loopback(owner.local_addr().unwrap());
        tasks.spawn(async move { axum::serve(owner, owner_route).await });

        let route = http::router(store, fixture_auth(SCOPE, None, &[READ]), peer);
        let inventory = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = inventory.local_addr().unwrap();
        tasks.spawn(async move { axum::serve(inventory, route).await });
        Self {
            address,
            path: format!(
                "/v1/inventory/reservations/{ORDER}/{LINE}/material-plan/purchase-orders/{}/lines/{}/receipts/checkpoint",
                PURCHASE.order, PURCHASE.line
            ),
            directory,
            tasks,
        }
    }

    pub(super) async fn read(&self, name: &str) {
        let mut request = Request::get(&self.path)
            .body(Empty::<Bytes>::new())
            .unwrap();
        *request.headers_mut() = fixture_headers(SCOPE);
        request
            .headers_mut()
            .insert("host", "inventory".parse().unwrap());
        let tcp = tokio::net::TcpStream::connect(self.address).await.unwrap();
        let (mut client, connection) = http1::handshake(TokioIo::new(tcp)).await.unwrap();
        let driver = tokio::spawn(connection);
        let response = client.send_request(request).await.unwrap();
        let status = response.status();
        assert_eq!(response.headers()["cache-control"], "no-store");
        let body = Limited::new(response.into_body(), 16 * 1024)
            .collect()
            .await
            .unwrap()
            .to_bytes();
        driver.abort();
        assert_eq!(status, StatusCode::OK);
        std::fs::write(self.directory.join(format!("{name}.json")), body).unwrap();
    }

    pub(super) async fn shutdown(mut self) {
        self.tasks.shutdown().await;
    }
}
