//! Capture-only adapter for the pinned Inventory checkpoint fixtures.

use super::*;
use crate::receipt::{
    application::Owner,
    http,
    source::{fixture_auth, fixture_headers},
};
use axum::{
    Json, Router,
    http::{HeaderMap, Method, StatusCode},
    routing::get,
};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{Request, body::Bytes, client::conn::http1};
use hyper_util::rt::TokioIo;
use std::{net::SocketAddr, path::PathBuf};
use tokio::{net::TcpListener, task::JoinSet};

tokio::task_local! {
    pub(super) static NAME: &'static str;
}

pub(super) fn save(name: &str, status: StatusCode, headers: &HeaderMap, bytes: &[u8]) {
    assert_eq!(headers["cache-control"], "no-store");
    if status.is_success() {
        assert_eq!(headers["content-type"], "application/json");
    }
    let directory = PathBuf::from(std::env::var_os("SDK_TIMING_CAPTURE").unwrap());
    std::fs::write(directory.join(format!("{name}.status")), status.as_str()).unwrap();
    std::fs::write(directory.join(format!("{name}.body")), bytes).unwrap();
}

pub(super) struct Capture {
    address: SocketAddr,
    path: String,
    _servers: JoinSet<std::io::Result<()>>,
}

impl Capture {
    pub(super) async fn start(store: Store, ordered: u32) -> Self {
        const READ: &str = "inventory.purchase-receipt.read";
        const POST: &str = "inventory.purchase-receipt.post";
        const SOURCE: &str = "procurement.purchase-order.receipt-source.read";
        let auth = fixture_auth(SCOPE, None, &[SOURCE]);
        let peer_route = Router::new().route(
            &format!("/v1/procurement/proposals/by-plan/{PLAN}/purchase-orders/receipt-source"),
            get(move |headers: HeaderMap| {
                let auth = auth.clone();
                async move {
                    let scope = crate::query::authorize(&auth, &headers, SOURCE)?;
                    if (scope.tenant, scope.organization, scope.actor)
                        != (SCOPE.tenant, SCOPE.organization, SCOPE.actor)
                    {
                        return Err(StatusCode::FORBIDDEN);
                    }
                    Ok(Json(json!({
                        "plan_id": PLAN, "lines": [{
                            "purchase_order_id": PURCHASE.order, "purchase_line_id": PURCHASE.line,
                            "sku": "NM-ENDPLATE", "revision": null, "unit": "EA",
                            "ordered_pieces": ordered.to_string()
                        }]
                    })))
                }
            }),
        );
        let mut servers = JoinSet::new();
        let peer = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let owner = Owner::Loopback(peer.local_addr().unwrap());
        servers.spawn(async move { axum::serve(peer, peer_route).await });
        let routes = http::router(store, fixture_auth(SCOPE, None, &[READ, POST]), owner);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        servers.spawn(async move { axum::serve(listener, routes).await });
        Self {
            address,
            path: format!(
                "/v1/inventory/reservations/{ORDER}/{LINE}/material-plan/purchase-orders/{}/lines/{}/receipts",
                PURCHASE.order, PURCHASE.line
            ),
            _servers: servers,
        }
    }

    async fn request(
        &self,
        method: Method,
        suffix: &str,
        data: Option<Value>,
    ) -> (StatusCode, HeaderMap, Bytes) {
        timeout(Duration::from_secs(10), async {
            let mut request = Request::builder()
                .method(method)
                .uri(format!("{}{suffix}", self.path))
                .body(Full::new(Bytes::from(
                    data.map_or_else(Vec::new, |value| serde_json::to_vec(&value).unwrap()),
                )))
                .unwrap();
            *request.headers_mut() = fixture_headers(SCOPE);
            for (name, value) in [
                ("host", "inventory"),
                ("content-type", "application/json"),
                ("connection", "close"),
            ] {
                request.headers_mut().insert(name, value.parse().unwrap());
            }
            let stream = tokio::net::TcpStream::connect(self.address).await.unwrap();
            let (mut client, driver) = http1::handshake(TokioIo::new(stream)).await.unwrap();
            let mut tasks = JoinSet::new();
            tasks.spawn(driver);
            let (parts, body) = client.send_request(request).await.unwrap().into_parts();
            let bytes = Limited::new(body, 16 * 1024)
                .collect()
                .await
                .unwrap()
                .to_bytes();
            (parts.status, parts.headers, bytes)
        })
        .await
        .unwrap()
    }

    pub(super) async fn read(&self, name: &str) {
        let (status, headers, bytes) = self.request(Method::GET, "/timing", None).await;
        save(name, status, &headers, &bytes);
    }

    pub(super) async fn post_without_acceptance(&self, previous: Uuid) {
        let (status, _, body) = self
            .request(
                Method::POST,
                "/intent",
                Some(json!({"pieces": "4", "acknowledged_receipt_id": previous})),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED);
        let prepared: Value = serde_json::from_slice(&body).unwrap();
        let (status, headers, body) = self
            .request(
                Method::POST,
                "",
                Some(json!({"receipt_id": prepared["receipt_id"], "pieces": "4"})),
            )
            .await;
        save("omitted_post", status, &headers, &body);
    }
}
