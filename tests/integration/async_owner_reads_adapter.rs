//! Real-socket proof of the SDK adapter with Inventory's pinned HTTP dependencies.
use axum::http::HeaderValue;
use erp4us_manufacturing::{
    self as manufacturing, DirectoryCursor, DirectoryQuery, ExplosionQuery,
};
use erp4us_owner_http::{
    AsyncScopedTransport, MetadataError, Method, Request, Scope,
    hyper_transport::{Error as TransportError, Peer},
};
use erp4us_procurement::{self as procurement, PurchaseLineKey};
use erp4us_sales as sales;
use serde_json::{Value, json};
use std::{io, net::SocketAddr, num::NonZeroU64, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
    time::timeout,
};
use uuid::Uuid;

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
const READ_BODY: &[u16] = &[200];
const BOM_BODIES: &[u16] = &[200, 400, 409, 422];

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
    wire_request(&listener, &path, scope, None).await
}

async fn wire_request(
    listener: &TcpListener,
    path: &str,
    scope: Scope,
    body: Option<&[u8]>,
) -> TcpStream {
    let (mut stream, _) = listener.accept().await.unwrap();
    let mut request = Vec::new();
    let mut reader = BufReader::new(&mut stream);
    while !request.ends_with(b"\r\n\r\n") {
        assert!(reader.read_until(b'\n', &mut request).await.unwrap() > 0);
        assert!(request.len() <= 8192);
    }
    let request = String::from_utf8(request).unwrap();
    let mut lines = request.lines();
    let method = if body.is_some() { "POST" } else { "GET" };
    assert_eq!(
        lines.next(),
        Some(format!("{method} {path} HTTP/1.1").as_str())
    );
    let headers: Vec<_> = lines.filter_map(|line| line.split_once(": ")).collect();
    let mut expected = Vec::from(scope.headers());
    expected.extend([
        ("authorization", BEARER.into()),
        ("host", HOST.into()),
        ("connection", "close".into()),
    ]);
    if let Some(body) = body {
        expected.push(("content-type", "application/json".into()));
        expected.push(("content-length", body.len().to_string()));
        let mut actual = vec![0; body.len()];
        reader.read_exact(&mut actual).await.unwrap();
        assert_eq!(actual, body);
    } else {
        expected.push(("accept", "application/json".into()));
    }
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

#[tokio::test]
async fn sales_dispatch_reopens_after_lost_reply_and_replays_only_on_explicit_post() {
    let example: Value =
        serde_json::from_str(include_str!("fixtures/novamotion-ship-complete-v1.json")).unwrap();
    let order_id = serde_json::from_value(example["accepted"]["order_id"].clone()).unwrap();
    let line_id = serde_json::from_value(example["accepted"]["line_id"].clone()).unwrap();
    let command = serde_json::from_value(example["request"].clone()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let task = tokio::spawn(async move {
        timeout(FIXTURE_DEADLINE, async {
            let path = format!("/v1/sales/orders/{order_id}/lines/{line_id}/dispatch");
            let expected = example["request"].to_string();
            let headers = format!("{JSON}{NO_STORE}");
            // Read the complete POST, then drop the socket without any reply.
            drop(wire_request(&listener, &path, SCOPE, Some(expected.as_bytes())).await);
            for (body, state) in [
                (None, &example["accepted"]),
                (Some(expected.as_bytes()), &example["shipped"]),
            ] {
                let mut stream = wire_request(&listener, &path, SCOPE, body).await;
                let wire = reply("200 OK", &headers, &state.to_string());
                stream.write_all(&wire).await.unwrap();
                assert_peer_closed(&mut stream).await;
            }
        })
        .await
        .unwrap();
    });

    let peer = Peer::new(&address, HOST, FIXTURE_DEADLINE).unwrap();
    let transport = AsyncScopedTransport::new(SCOPE, |scope, request, cap| {
        peer.send(&BEARER_VALUE, scope, request, cap, &[200, 202, 409])
    });
    let sales = sales::AsyncClient::with_transport(transport);
    assert!(matches!(
        sales.request_dispatch(order_id, line_id, &command).await,
        Err(sales::Error::DispatchOutcomeUnknown(error))
            if matches!(*error, sales::Error::Transport(TransportError::Exchange))
    ));
    let recovered = sales.dispatch(order_id, line_id).await.unwrap();
    assert_eq!(recovered.state, sales::DispatchState::Pending);
    let sales::DispatchRequestOutcome::Replayed(replayed) = sales
        .request_dispatch(order_id, line_id, &command)
        .await
        .unwrap()
    else {
        panic!("expected a replay of the saved dispatch");
    };
    assert_eq!(replayed.snapshot, recovered.snapshot);
    assert!(matches!(
        replayed.state,
        sales::DispatchState::Shipped { .. }
    ));
    task.await.unwrap();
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

async fn read_order(
    address: &str,
    scope: Scope,
    deadline: Duration,
) -> Result<sales::Order, sales::Error<TransportError>> {
    let peer = Peer::new(address, HOST, deadline).unwrap();
    let transport = AsyncScopedTransport::new(scope, |scope, request, cap| {
        peer.send(&BEARER_VALUE, scope, request, cap, READ_BODY)
    });
    sales::AsyncClient::with_transport(transport)
        .order(ORDER)
        .await
}

async fn read_source(
    address: &str,
) -> Result<procurement::PurchaseReceiptSource, procurement::Error<TransportError>> {
    let peer = Peer::new(address, HOST, FIXTURE_DEADLINE).unwrap();
    let transport = AsyncScopedTransport::new(SCOPE, |scope, request, cap| {
        peer.send(&BEARER_VALUE, scope, request, cap, READ_BODY)
    });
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
async fn keeps_initial_metadata_occurrences_separate_and_ignores_trailers() {
    let response = format!(
        "HTTP/1.1 200 OK\r\n{JSON}{NO_STORE}\
         content-type: application/problem+json\r\nCache-Control: private, max-age=0\r\n\
         Transfer-Encoding: chunked\r\nTrailer: Cache-Control\r\n\r\n\
         2\r\n{{}}\r\n0\r\nCache-Control: public\r\n\r\n"
    );
    let (address, task) = owner(order_path(), response.into_bytes(), SCOPE).await;
    let peer = Peer::new(&address, HOST, FIXTURE_DEADLINE).unwrap();
    let request = Request::encode(Method::Get, order_path(), None::<&Value>).unwrap();
    let response = peer
        .send(&BEARER_VALUE, SCOPE, request, 2, READ_BODY)
        .await
        .unwrap();
    assert_eq!(response.response.body, b"{}");
    assert_eq!(
        response.metadata.content_type,
        [
            b"application/json".to_vec(),
            b"application/problem+json".to_vec(),
        ]
    );
    assert_eq!(
        response.metadata.cache_control,
        [b"no-store".to_vec(), b"private, max-age=0".to_vec()]
    );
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
            b"HTTP/1.1 403 Forbidden\r\nContent-Length: 90000\r\n\r\n".to_vec(),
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
    let advertised = format!("HTTP/1.1 200 OK\r\n{JSON}Content-Length: 32769\r\n\r\n");
    let (peer, task) = owner(order_path(), advertised.into_bytes(), SCOPE).await;
    assert!(matches!(
        read_order(&peer, SCOPE, FIXTURE_DEADLINE).await,
        Err(sales::Error::Transport(TransportError::ResponseTooLarge))
    ));
    task.await.unwrap();

    let (peer, task) = owner(order_path(), incomplete_chunked(JSON, 32 * 1024 + 1), SCOPE).await;
    assert!(matches!(
        read_order(&peer, SCOPE, FIXTURE_DEADLINE).await,
        Err(sales::Error::Transport(TransportError::ResponseTooLarge))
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
        procurement::Error::Transport(TransportError::ResponseTooLarge)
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

#[tokio::test]
async fn bom_preserves_the_directory_cursor_and_ambiguity_problem() {
    let filters = DirectoryQuery {
        q: Some("Drive + gear".into()),
        limit: Some(5),
        ..Default::default()
    };
    let cursor = DirectoryCursor {
        key: "a +/%2F?&=ä".into(),
        sku: "DRIVE".into(),
        revision: "A.2".into(),
    };
    let path = "/v1/manufacturing/boms?after_key=a+%2B%2F%252F%3F%26%3D%C3%A4\
                &after_revision=A.2&after_sku=DRIVE&limit=5&q=Drive+%2B+gear";
    let (address, task) = owner(
        path.into(),
        reply("200 OK", JSON, r#"{"items":[],"next_after":null}"#),
        SCOPE,
    )
    .await;
    let peer = Peer::new(&address, HOST, FIXTURE_DEADLINE).unwrap();
    let transport = AsyncScopedTransport::new(SCOPE, |scope, request, cap| {
        peer.send(&BEARER_VALUE, scope, request, cap, BOM_BODIES)
    });
    let bom = manufacturing::AsyncClient::with_transport(transport);
    let page = bom.directory(&filters, Some(&cursor)).await.unwrap();
    assert!(page.items.is_empty() && page.next_after.is_none());
    task.await.unwrap();

    let (address, task) = owner(
        "/v1/manufacturing/explosions?sku=DRIVE".into(),
        reply(
            "409 Conflict",
            "Content-Type: application/problem+json\r\n",
            &json!({
                "status": 409, "code": "ambiguous_revision", "detail": BEARER,
                "issues": [{
                    "severity": "error", "code": "candidate_revision",
                    "sku": "DRIVE", "revision": "A.2", "detail": BEARER,
                }]
            })
            .to_string(),
        ),
        SCOPE,
    )
    .await;
    let peer = Peer::new(&address, HOST, FIXTURE_DEADLINE).unwrap();
    let transport = AsyncScopedTransport::new(SCOPE, |scope, request, cap| {
        peer.send(&BEARER_VALUE, scope, request, cap, BOM_BODIES)
    });
    let bom = manufacturing::AsyncClient::with_transport(transport);
    let error = bom
        .explode(&ExplosionQuery {
            sku: "DRIVE".into(),
            revision: None,
            quantity: None,
            view: None,
            as_of: None,
        })
        .await
        .unwrap_err();
    assert!(!format!("{error:?} {error}").contains(BEARER));
    let manufacturing::Error::Conflict(Some(problem)) = error else {
        panic!("expected structured conflict: {error:?}");
    };
    assert_eq!(problem.code, manufacturing::ProblemCode::AmbiguousRevision);
    assert_eq!(problem.issues[0].revision.as_deref(), Some("A.2"));
    task.await.unwrap();
}

#[tokio::test]
async fn posts_inventory_preview_and_redacts_response_diagnostics() {
    use manufacturing::{GROSS_REQUIREMENTS_PATH, GrossRequirementsDemand, WholeEa};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let reply_body = BEARER;
    let task = tokio::spawn(async move {
        timeout(FIXTURE_DEADLINE, async {
            let mut stream = wire_request(
                &listener,
                GROSS_REQUIREMENTS_PATH,
                SCOPE,
                Some(br#"{"pieces":"2","revision":"R1","sku":"DRIVE"}"#),
            )
            .await;
            let headers = format!("{JSON}Cache-Control: {BEARER}\r\n");
            let wire = reply("200 OK", &headers, reply_body);
            stream.write_all(&wire).await.unwrap();
            assert_peer_closed(&mut stream).await;
        })
        .await
        .unwrap();
    });
    let quantity = WholeEa::new(NonZeroU64::new(2).unwrap());
    let demand = GrossRequirementsDemand::new("DRIVE", "R1", quantity).unwrap();
    let request =
        Request::encode(Method::Post, GROSS_REQUIREMENTS_PATH.into(), Some(&demand)).unwrap();
    let peer = Peer::new(&address, HOST, FIXTURE_DEADLINE).unwrap();
    let response = peer
        .send(&BEARER_VALUE, SCOPE, request, reply_body.len(), READ_BODY)
        .await
        .unwrap();
    assert_eq!(response.response.status, 200);
    assert_eq!(response.response.body, reply_body.as_bytes());
    assert_eq!(
        response.metadata.cache_control,
        [BEARER.as_bytes().to_vec()]
    );
    assert!(!format!("{response:?}").contains(BEARER));
    task.await.unwrap();

    let (address, task) = owner(
        order_path(),
        format!("not HTTP: {BEARER}\r\n").into_bytes(),
        SCOPE,
    )
    .await;
    let peer = Peer::new(&address, HOST, FIXTURE_DEADLINE).unwrap();
    let error = peer
        .send(
            &BEARER_VALUE,
            SCOPE,
            Request {
                method: Method::Get,
                path: order_path(),
                body: None,
                query: None,
            },
            1024,
            READ_BODY,
        )
        .await
        .unwrap_err();
    assert_eq!(error, TransportError::Exchange);
    assert!(std::error::Error::source(&error).is_none());
    assert!(!format!("{error:?} {error}").contains(BEARER));
    task.await.unwrap();
}
