//! Focused real-socket proof using the Hyper HTTP/1 setup from Inventory.
use axum::{
    body::Bytes,
    http::{HeaderName, HeaderValue, Request, StatusCode, header},
};
use erp4us_owner_http::{
    AsyncScopedTransport, MetadataError, Method, Request as OwnerRequest, Response,
    ResponseMetadata, ResponseWithMetadata, Scope,
};
use erp4us_procurement::{self as procurement, PurchaseLineKey};
use erp4us_sales as sales;
use http_body_util::{BodyExt, Empty, LengthLimitError, Limited};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use std::{io, net::SocketAddr, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::{JoinHandle, JoinSet},
    time::timeout,
};
use uuid::Uuid;

#[derive(Debug, PartialEq, Eq)]
enum TransportError {
    Request,
    Connection,
    Body,
    TooLarge,
    Timeout,
}

#[derive(Clone, Copy)]
struct Peer<'a> {
    address: &'a str,
    host: &'a str,
    bearer: &'a HeaderValue,
    deadline: Duration,
}

impl Peer<'_> {
    async fn get(
        self,
        scope: Scope,
        request: OwnerRequest,
        max_bytes: usize,
    ) -> Result<ResponseWithMetadata, TransportError> {
        if request.method != Method::Get
            || request.query.is_some()
            || request.body.is_some()
            || !request.path.starts_with('/')
            || request.path.starts_with("//")
        {
            return Err(TransportError::Request);
        }
        let mut bearer = self.bearer.clone();
        bearer.set_sensitive(true);
        let mut wire = Request::get(request.path)
            .header(header::HOST, self.host)
            .header(header::CONNECTION, "close")
            .header(header::AUTHORIZATION, bearer)
            .header(header::ACCEPT, "application/json");
        for (name, value) in scope.headers() {
            wire = wire.header(name, value);
        }
        let wire = wire
            .body(Empty::<Bytes>::new())
            .map_err(|_| TransportError::Request)?;
        timeout(self.deadline, async {
            let socket = TcpStream::connect(self.address)
                .await
                .map_err(|_| TransportError::Connection)?;
            let (mut client, connection) =
                hyper::client::conn::http1::handshake(TokioIo::new(socket))
                    .await
                    .map_err(|_| TransportError::Connection)?;
            // Like Inventory, abort the HTTP driver on timeout or caller drop.
            let mut connection_task = JoinSet::new();
            connection_task.spawn(connection);
            let (parts, body) = client
                .send_request(wire)
                .await
                .map_err(|_| TransportError::Connection)?
                .into_parts();
            let values = |name: HeaderName| {
                parts
                    .headers
                    .get_all(name)
                    .iter()
                    .map(|value| value.as_bytes().to_vec())
                    .collect()
            };
            let metadata = ResponseMetadata {
                content_type: values(header::CONTENT_TYPE),
                cache_control: values(header::CACHE_CONTROL),
            };
            let body = if parts.status == StatusCode::OK {
                Limited::new(body, max_bytes)
                    .collect()
                    .await
                    .map_err(|error| {
                        if error.is::<LengthLimitError>() {
                            TransportError::TooLarge
                        } else {
                            TransportError::Body
                        }
                    })?
                    .to_bytes()
                    .to_vec()
            } else {
                Vec::new()
            };
            Ok(ResponseWithMetadata {
                response: Response {
                    status: parts.status.as_u16(),
                    location: None,
                    body,
                },
                metadata,
            })
        })
        .await
        .map_err(|_| TransportError::Timeout)?
    }
}

const ORDER: Uuid = Uuid::from_u128(10);
const LINE: Uuid = Uuid::from_u128(11);
const PLAN: Uuid = Uuid::from_u128(12);
const SCOPE: Scope = Scope {
    tenant_id: Uuid::from_u128(1),
    organization_id: Uuid::from_u128(2),
};
const BEARER: &str = "Bearer synthetic-verified-caller";
static BEARER_VALUE: HeaderValue = HeaderValue::from_static(BEARER);
const HOST: &str = "fixture-owner";
const JSON: &str = "CoNtEnT-TyPe: application/json\r\n";
const NO_STORE: &str = "cAcHe-CoNtRoL: no-store\r\n";
const FIXTURE_DEADLINE: Duration = Duration::from_secs(3);

fn sales_body() -> Value {
    let address =
        json!({"street":"Fixture 1","postal_code":"00000","city":"Example","country":"DE"});
    json!({
        "id": ORDER, "status": "confirmed", "revision": 2, "created_at": "2026-12-11T09:00:00Z",
        "confirmed_at": "2026-12-11T10:00:00Z", "confirmation_event_id": Uuid::from_u128(3),
        "customer": {"id":Uuid::from_u128(4), "revision":5, "code":"CUS-FIXTURE", "name":"Fixture",
            "profile": {"contact":"Fixture", "payment_days":30, "currency":"EUR", "language":"de",
                "address":address, "delivery_address":address}},
        "line":{"id":LINE, "sku":"SKU-1", "product_revision":"A", "name":"Fixture part",
            "unit":"EA", "pieces":"10", "unit_price":"100.01"},
        "currency":"EUR", "total":"1000.10"
    })
}

fn source_body() -> Value {
    json!({"plan_id":PLAN,"lines":[{"purchase_order_id":ORDER,"purchase_line_id":LINE,
        "sku":"SKU-1","revision":null,"unit":"EA","ordered_pieces":"12"}]})
}

fn order_path() -> String {
    format!("/v1/sales/orders/{ORDER}")
}

fn source_path() -> String {
    format!("/v1/procurement/proposals/by-plan/{PLAN}/purchase-orders/receipt-source")
}

fn reply(status: &str, headers: &str, body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

async fn request_from(listener: TcpListener, path: String, scope: Scope) -> TcpStream {
    let (mut stream, _) = listener.accept().await.unwrap();
    let mut request = Vec::new();
    while !request.ends_with(b"\r\n\r\n") {
        let mut chunk = [0; 1024];
        let n = stream.read(&mut chunk).await.unwrap();
        assert!(n > 0 && request.len() + n <= 8192);
        request.extend_from_slice(&chunk[..n]);
    }
    let request = String::from_utf8(request).unwrap();
    let mut lines = request.lines();
    assert_eq!(lines.next(), Some(format!("GET {path} HTTP/1.1").as_str()));
    let headers: Vec<_> = lines.filter_map(|line| line.split_once(": ")).collect();
    let mut expected = Vec::from(scope.headers());
    expected.extend([
        ("authorization", BEARER.into()),
        ("host", HOST.into()),
        ("connection", "close".into()),
        ("accept", "application/json".into()),
    ]);
    assert_eq!(headers.len(), expected.len());
    for (name, value) in expected {
        let matches: Vec<_> = headers
            .iter()
            .filter(|(actual, _)| actual.eq_ignore_ascii_case(name))
            .map(|(_, value)| *value)
            .collect();
        assert_eq!(matches, [value]);
    }
    stream
}

async fn owner(path: String, wire: Vec<u8>, scope: Scope) -> (String, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let task = tokio::spawn(async move {
        timeout(FIXTURE_DEADLINE, async {
            let mut stream = request_from(listener, path, scope).await;
            stream.write_all(&wire).await.unwrap();
            assert_peer_closed(&mut stream).await;
        })
        .await
        .unwrap();
    });
    (address, task)
}

async fn assert_peer_closed(stream: &mut TcpStream) {
    match stream.read(&mut [0]).await {
        Ok(0) => (),
        Err(error) if error.kind() == io::ErrorKind::ConnectionReset => (),
        result => panic!("expected the adapter to close the exchange: {result:?}"),
    }
}

fn fixture_peer(address: &str, deadline: Duration) -> Peer<'_> {
    Peer {
        address,
        host: HOST,
        bearer: &BEARER_VALUE,
        deadline,
    }
}

async fn read_order(
    address: &str,
    scope: Scope,
    deadline: Duration,
) -> Result<sales::Order, sales::Error<TransportError>> {
    let peer = fixture_peer(address, deadline);
    let transport =
        AsyncScopedTransport::new(scope, |scope, request, cap| peer.get(scope, request, cap));
    sales::AsyncClient::with_transport(transport)
        .order(ORDER)
        .await
}

async fn read_source(
    address: &str,
) -> Result<procurement::PurchaseReceiptSource, procurement::Error<TransportError>> {
    let peer = fixture_peer(address, FIXTURE_DEADLINE);
    let transport =
        AsyncScopedTransport::new(SCOPE, |scope, request, cap| peer.get(scope, request, cap));
    procurement::AsyncClient::with_transport(transport)
        .receipt_source(PLAN)
        .await
}

#[tokio::test]
async fn reads_the_exact_sales_order_and_receipt_tuple_over_http() {
    let (peer, task) = owner(
        order_path(),
        reply("200 OK", JSON, &sales_body().to_string()),
        SCOPE,
    )
    .await;
    let order = read_order(&peer, SCOPE, FIXTURE_DEADLINE).await.unwrap();
    assert_eq!(order.id, ORDER);
    assert_eq!(order.line.id, LINE);
    assert_eq!(order.state.revision(), 2);
    task.await.unwrap();

    let (peer, task) = owner(
        source_path(),
        reply(
            "200 OK",
            &format!("{JSON}{NO_STORE}"),
            &source_body().to_string(),
        ),
        SCOPE,
    )
    .await;
    let source = read_source(&peer).await.unwrap();
    assert_eq!(source.plan_id(), PLAN);
    let mut key = PurchaseLineKey {
        purchase_order_id: ORDER,
        purchase_line_id: LINE,
    };
    assert_eq!(source.line(key).unwrap().ordered_pieces.get(), 12);
    key.purchase_order_id = PLAN;
    assert!(source.line(key).is_none());
    task.await.unwrap();
}

#[tokio::test]
async fn rejects_wrong_metadata_and_wrong_owner_identities() {
    use MetadataError::*;
    for (headers, expected) in [
        (NO_STORE.into(), MissingContentType),
        (format!("{JSON}{JSON}{NO_STORE}"), InvalidContentType),
        (
            format!("Content-Type: text/html\r\n{NO_STORE}"),
            InvalidContentType,
        ),
        (JSON.into(), MissingCacheControl),
        (
            format!("{JSON}Cache-Control: public\r\n"),
            InvalidCacheControl,
        ),
        (
            format!("{JSON}Cache-Control: no-store, private\r\n"),
            InvalidCacheControl,
        ),
        (
            format!("{JSON}{NO_STORE}Cache-Control: no-store\r\n"),
            InvalidCacheControl,
        ),
        (
            format!("{JSON}Cache-Control: \u{ff}\r\n"),
            InvalidCacheControl,
        ),
    ] {
        let (peer, task) = owner(
            source_path(),
            reply("200 OK", &headers, &source_body().to_string()),
            SCOPE,
        )
        .await;
        let error = read_source(&peer).await.unwrap_err();
        assert!(
            matches!(error, procurement::Error::Read(procurement::ReadError::ResponseMetadata(actual)) if actual == expected)
        );
        assert!(!format!("{error:?}").contains("synthetic-verified-caller"));
        task.await.unwrap();
    }
    let mut wrong_plan = source_body();
    wrong_plan["plan_id"] = json!(ORDER);
    let (peer, task) = owner(
        source_path(),
        reply(
            "200 OK",
            &format!("{JSON}{NO_STORE}"),
            &wrong_plan.to_string(),
        ),
        SCOPE,
    )
    .await;
    assert!(matches!(
        read_source(&peer).await,
        Err(procurement::Error::Read(
            procurement::ReadError::InvalidResponse
        ))
    ));
    task.await.unwrap();

    let mut wrong_order = sales_body();
    wrong_order["id"] = json!(PLAN);
    let (peer, task) = owner(
        order_path(),
        reply("200 OK", JSON, &wrong_order.to_string()),
        SCOPE,
    )
    .await;
    assert!(matches!(
        read_order(&peer, SCOPE, FIXTURE_DEADLINE).await,
        Err(sales::Error::InvalidResponse)
    ));
    task.await.unwrap();
}

#[tokio::test]
async fn forwards_scope_without_fallback_and_never_follows_location() {
    for foreign in [
        Scope {
            tenant_id: PLAN,
            ..SCOPE
        },
        Scope {
            organization_id: PLAN,
            ..SCOPE
        },
    ] {
        let (peer, task) = owner(
            order_path(),
            reply("403 Forbidden", "", "private failure body"),
            foreign,
        )
        .await;
        assert!(matches!(
            read_order(&peer, foreign, FIXTURE_DEADLINE).await,
            Err(sales::Error::Forbidden)
        ));
        task.await.unwrap();
    }
    let (peer, task) = owner(
        source_path(),
        reply("404 Not Found", "", "private failure body"),
        SCOPE,
    )
    .await;
    assert!(matches!(
        read_source(&peer).await,
        Err(procurement::Error::Read(procurement::ReadError::Owner(
            procurement::OwnerError::NotFound
        )))
    ));
    task.await.unwrap();

    let trap = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let location = format!(
        "Location: http://{}/receipt-source\r\n",
        trap.local_addr().unwrap()
    );
    let (peer, task) = owner(
        source_path(),
        reply("307 Temporary Redirect", &location, ""),
        SCOPE,
    )
    .await;
    assert!(matches!(
        read_source(&peer).await,
        Err(procurement::Error::Read(procurement::ReadError::Owner(
            procurement::OwnerError::UnexpectedStatus(307)
        )))
    ));
    task.await.unwrap();
    assert!(
        timeout(Duration::from_millis(100), trap.accept())
            .await
            .is_err()
    );
}

fn incomplete_chunked(headers: &str, size: usize) -> Vec<u8> {
    // Send one complete data chunk but keep the message and connection open.
    let mut wire =
        format!("HTTP/1.1 200 OK\r\n{headers}Transfer-Encoding: chunked\r\n\r\n{size:x}\r\n")
            .into_bytes();
    wire.extend(std::iter::repeat_n(b' ', size));
    wire.extend(b"\r\n");
    wire
}

#[tokio::test]
async fn caps_chunked_bodies_before_eof_and_times_out_stalled_collection() {
    let (peer, task) = owner(order_path(), incomplete_chunked(JSON, 32 * 1024 + 1), SCOPE).await;
    assert!(matches!(
        read_order(&peer, SCOPE, FIXTURE_DEADLINE).await,
        Err(sales::Error::Transport(TransportError::TooLarge))
    ));
    task.await.unwrap();
    let (peer, task) = owner(
        source_path(),
        incomplete_chunked(&format!("{JSON}{NO_STORE}"), 16 * 1024 + 1),
        SCOPE,
    )
    .await;
    let error = read_source(&peer).await.unwrap_err();
    assert!(matches!(
        error,
        procurement::Error::Transport(TransportError::TooLarge)
    ));
    assert_eq!(error.to_string(), "Procurement transport failed");
    task.await.unwrap();
    for stalled in [Vec::new(), incomplete_chunked(JSON, 1)] {
        let (peer, task) = owner(order_path(), stalled, SCOPE).await;
        assert!(matches!(
            read_order(&peer, SCOPE, Duration::from_millis(300)).await,
            Err(sales::Error::Transport(TransportError::Timeout))
        ));
        task.await.unwrap();
    }
}

#[tokio::test]
async fn cancelling_the_awaitable_read_closes_the_socket() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address: SocketAddr = listener.local_addr().unwrap();
    let pending =
        tokio::spawn(
            async move { read_order(&address.to_string(), SCOPE, FIXTURE_DEADLINE).await },
        );
    timeout(FIXTURE_DEADLINE, async {
        let mut stream = request_from(listener, order_path(), SCOPE).await;
        stream
            .write_all(&incomplete_chunked(JSON, 1))
            .await
            .unwrap();
        pending.abort();
        assert!(pending.await.unwrap_err().is_cancelled());
        assert_peer_closed(&mut stream).await;
    })
    .await
    .unwrap();
}
