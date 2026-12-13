#![cfg(feature = "hyper-transport")]

use erp4us_notifications::{
    Category, Severity,
    inbox::{Client, Code, Count, Cursor, Error, HeaderValue, Page, Peer, PersonalState, Scope},
};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    time::timeout,
};
use uuid::Uuid;

const SCOPE: Scope = Scope {
    tenant_id: Uuid::from_u128(1),
    organization_id: Uuid::from_u128(2),
};
const BEARER: &str = "bEaReR synthetic-inbox-planner";
const DEADLINE: Duration = Duration::from_secs(3);
const LIST: &str = "GET /v1/workspace/notifications?limit=1 HTTP/1.1";
const COUNT: &str = "GET /v1/workspace/notifications/count HTTP/1.1";
const UPDATE: &str =
    "PUT /v1/workspace/notifications/00000000-0000-0000-0000-00000000000a/state HTTP/1.1";

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/registry-inbox-v1.json")).unwrap()
}

fn ok(body: &Value) -> String {
    let body = body.to_string();
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nCache-Control: no-store\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

fn request_parts(line: &str) -> (&str, Vec<&str>, &str) {
    let (method_and_target, version) = line.rsplit_once(' ').unwrap();
    let (path, mut query) = match method_and_target.split_once('?') {
        Some((path, query)) => (path, query.split('&').collect::<Vec<_>>()),
        None => (method_and_target, Vec::new()),
    };
    // Keep percent-encoding exact; parameter order depends on Cargo feature unification.
    query.sort_unstable();
    (path, query, version)
}

async fn exchange<T>(
    scope: Scope,
    request_line: &str,
    request_body: Option<&Value>,
    reply: String,
    call: impl AsyncFnOnce(Client<'_>) -> T,
) -> T {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let peer = Peer::new(
        &listener.local_addr().unwrap().to_string(),
        "fixture-registry",
        DEADLINE,
    )
    .unwrap();
    let server = async {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut reader = BufReader::new(&mut stream);
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            assert!(reader.read_until(b'\n', &mut head).await.unwrap() > 0);
            assert!(head.len() < 4096);
        }
        let head = String::from_utf8(head).unwrap();
        let mut lines = head.lines();
        assert_eq!(
            request_parts(lines.next().unwrap()),
            request_parts(request_line)
        );
        let headers = lines
            .filter_map(|line| line.split_once(": "))
            .collect::<Vec<_>>();
        let values = |name: &str| {
            headers
                .iter()
                .filter(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| *value)
                .collect::<Vec<_>>()
        };
        assert_eq!(values("Host"), ["fixture-registry"]);
        assert_eq!(values("Authorization"), [BEARER]);
        for (name, value) in scope.headers() {
            assert_eq!(values(name), [value.as_str()]);
        }
        assert!(values("Transfer-Encoding").is_empty());
        match request_body {
            Some(body) => {
                let expected = body.to_string();
                assert_eq!(values("Content-Type"), ["application/json"]);
                assert_eq!(values("Content-Length"), [expected.len().to_string()]);
                let mut bytes = vec![0; expected.len()];
                reader.read_exact(&mut bytes).await.unwrap();
                assert_eq!(bytes, expected.as_bytes());
            }
            None => {
                assert_eq!(values("Accept"), ["application/json"]);
                assert!(values("Content-Type").is_empty());
                assert!(values("Content-Length").iter().all(|length| *length == "0"));
            }
        }
        assert!(reader.buffer().is_empty());
        stream.write_all(reply.as_bytes()).await.unwrap();
    };
    let bearer = HeaderValue::from_static(BEARER);
    let ((), result) = timeout(DEADLINE * 2, async {
        tokio::join!(server, call(Client::new(&peer, &bearer, scope)))
    })
    .await
    .expect("fixture exchange timed out");
    result
}

#[tokio::test]
async fn typed_page_preserves_the_frozen_evidence_and_passes_the_cursor_back() {
    let data = fixture();
    let first = exchange(SCOPE, LIST, None, ok(&data["page"]), async |client| {
        client.list(1, None).await
    })
    .await
    .unwrap();
    let [item] = first.items.as_slice() else {
        panic!("expected one alert");
    };
    assert_eq!(item.id, Uuid::from_u128(10));
    assert_eq!(item.correlation_id, Uuid::from_u128(11));
    assert_eq!(item.code, Code::InventoryMaterialShortage);
    assert_eq!(item.category, Category::BusinessAlert);
    assert_eq!(item.severity, Severity::Warning);
    assert_eq!(item.occurred_at.millisecond(), 123);
    assert_eq!(item.parameters.uncovered_materials, 12);
    assert_eq!(item.state, PersonalState::Unread);
    assert_eq!(item.evidence.order_id(), Uuid::from_u128(12));
    assert_eq!(item.evidence.line_id(), Uuid::from_u128(13));
    assert_eq!(item.evidence.plan_id(), Uuid::from_u128(14));
    assert_eq!(
        item.evidence.path(),
        data["page"]["items"][0]["evidence"]["path"]
            .as_str()
            .unwrap()
    );

    let cursor = first.next_cursor.unwrap();
    assert_eq!(
        cursor.as_str(),
        data["page"]["nextCursor"].as_str().unwrap()
    );
    let tail = exchange(
        SCOPE,
        "GET /v1/workspace/notifications?cursor=1799749470123%3A00000000-0000-0000-0000-00000000000a&limit=1 HTTP/1.1",
        None,
        ok(&data["emptyPage"]),
        async |client| { client.list(1, Some(&cursor)).await },
    )
    .await
    .unwrap();
    assert!(tail.items.is_empty() && tail.next_cursor.is_none());
}

#[tokio::test]
async fn forwards_opaque_cursors_without_interpreting_or_double_encoding_them() {
    let cursor = Cursor::try_from("A%2f+ ä".to_owned()).unwrap();
    exchange(
        SCOPE,
        "GET /v1/workspace/notifications?cursor=A%252f%2B+%C3%A4&limit=50 HTTP/1.1",
        None,
        ok(&fixture()["emptyPage"]),
        async |client| client.list(50, Some(&cursor)).await,
    )
    .await
    .unwrap();
    for invalid in [String::new(), "a".repeat(65), "ä".repeat(33)] {
        assert_eq!(Cursor::try_from(invalid), Err(Error::InvalidCursor));
    }
    assert!(Cursor::try_from("a".repeat(64)).is_ok());
}

#[tokio::test]
async fn distinguishes_empty_truncated_and_unavailable_counts() {
    let data = fixture();
    for (name, expected) in [
        (
            "emptyCount",
            Count {
                total: 0,
                unread: 0,
                truncated: false,
            },
        ),
        (
            "truncatedCount",
            Count {
                total: 1000,
                unread: 23,
                truncated: true,
            },
        ),
    ] {
        let actual = exchange(SCOPE, COUNT, None, ok(&data[name]), async |client| {
            client.count().await
        })
        .await;
        assert_eq!(actual, Ok(expected));
    }
    let unavailable = "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n";
    let actual = exchange(SCOPE, COUNT, None, unavailable.into(), async |client| {
        client.count().await
    })
    .await;
    assert_eq!(actual, Err(Error::Unavailable));
}

#[tokio::test]
async fn read_and_acknowledge_are_distinct_explicit_puts() {
    let data = fixture();
    let no_content = "HTTP/1.1 204 No Content\r\nCache-Control: no-store\r\n\r\n";
    let id = Uuid::from_u128(10);
    exchange(
        SCOPE,
        UPDATE,
        Some(&data["read"]),
        no_content.into(),
        async |client| client.mark_read(id).await,
    )
    .await
    .unwrap();
    exchange(
        SCOPE,
        UPDATE,
        Some(&data["acknowledge"]),
        no_content.into(),
        async |client| client.acknowledge(id).await,
    )
    .await
    .unwrap();

    for (write, expected) in [
        ("read", PersonalState::Read),
        ("acknowledge", PersonalState::Acknowledged),
    ] {
        let mut reply = data["page"].clone();
        reply["items"][0]["state"] = data[write]["state"].clone();
        let page = exchange(SCOPE, LIST, None, ok(&reply), async |client| {
            client.list(1, None).await
        })
        .await
        .unwrap();
        assert_eq!(page.items[0].state, expected);
    }
}

#[tokio::test]
async fn keeps_denials_and_other_read_errors_separate_from_an_empty_page() {
    let foreign_tenant = Scope {
        tenant_id: Uuid::from_u128(3),
        ..SCOPE
    };
    let foreign_org = Scope {
        organization_id: Uuid::from_u128(4),
        ..SCOPE
    };
    for (scope, status, expected) in [
        (SCOPE, "400 Bad Request", Error::InvalidRequest),
        (SCOPE, "401 Unauthorized", Error::Unauthorized),
        (foreign_tenant, "403 Forbidden", Error::Forbidden),
        (foreign_org, "403 Forbidden", Error::Forbidden),
        (SCOPE, "429 Too Many Requests", Error::Busy),
        (SCOPE, "503 Service Unavailable", Error::Unavailable),
        (SCOPE, "404 Not Found", Error::UnexpectedStatus(404)),
        (SCOPE, "302 Found", Error::UnexpectedStatus(302)),
        (SCOPE, "204 No Content", Error::UnexpectedStatus(204)),
    ] {
        let reply = format!(
            "HTTP/1.1 {status}\r\nLocation: /wrong-target\r\nContent-Length: 131072\r\n\r\nsynthetic-owner-canary"
        );
        let error = exchange(scope, LIST, None, reply, async |client| {
            client.list(1, None).await
        })
        .await
        .unwrap_err();
        assert_eq!(error, expected);
        assert!(!format!("{error} {error:?}").contains("synthetic-"));
    }
}

#[tokio::test]
async fn preserves_state_write_errors_and_requires_204() {
    for (status, expected) in [
        ("400 Bad Request", Error::InvalidRequest),
        ("401 Unauthorized", Error::Unauthorized),
        ("403 Forbidden", Error::Forbidden),
        ("404 Not Found", Error::NotFound),
        ("408 Request Timeout", Error::RequestTimeout),
        ("413 Content Too Large", Error::RequestTooLarge),
        ("415 Unsupported Media Type", Error::UnsupportedMediaType),
        ("422 Unprocessable Content", Error::RejectedState),
        ("429 Too Many Requests", Error::Busy),
        ("503 Service Unavailable", Error::Unavailable),
        ("200 OK", Error::UnexpectedStatus(200)),
    ] {
        let reply = format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\n\r\n");
        let actual = exchange(
            SCOPE,
            UPDATE,
            Some(&fixture()["read"]),
            reply,
            async |client| client.mark_read(Uuid::from_u128(10)).await,
        )
        .await;
        assert_eq!(actual, Err(expected));
    }
}

#[tokio::test]
async fn invalid_limits_and_nil_update_id_do_not_send_requests() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let peer = Peer::new(
        &listener.local_addr().unwrap().to_string(),
        "fixture-registry",
        DEADLINE,
    )
    .unwrap();
    let bearer = HeaderValue::from_static(BEARER);
    let client = Client::new(&peer, &bearer, SCOPE);
    for limit in [0, 51] {
        assert_eq!(
            client.list(limit, None).await.unwrap_err(),
            Error::InvalidLimit
        );
    }
    assert_eq!(client.mark_read(Uuid::nil()).await, Err(Error::InvalidId));
}

#[tokio::test]
async fn caps_read_bodies_and_checks_success_metadata_and_page_limit() {
    let data = fixture();
    let oversized = " ".repeat(64 * 1024 + 1);
    let two_items =
        json!({"items": [data["page"]["items"][0], data["page"]["items"][0]], "nextCursor": null});
    for (reply, expected) in [
        (ok(&json!(oversized)), Error::ResponseTooLarge),
        (
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nCache-Control: no-store\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{oversized}\r\n0\r\n\r\n",
                oversized.len()
            ),
            Error::ResponseTooLarge,
        ),
        (
            ok(&data["emptyPage"]).replace("Cache-Control: no-store\r\n", ""),
            Error::InvalidResponse,
        ),
        (
            ok(&data["emptyPage"]).replace("Content-Type: application/json\r\n", ""),
            Error::InvalidResponse,
        ),
        (ok(&two_items), Error::InvalidResponse),
    ] {
        let actual = exchange(SCOPE, LIST, None, reply, async |client| {
            client.list(1, None).await
        })
        .await;
        assert_eq!(actual.unwrap_err(), expected);
    }
    let count = exchange(
        SCOPE,
        COUNT,
        None,
        ok(&json!(" ".repeat(1025))),
        async |client| client.count().await,
    )
    .await;
    assert_eq!(count, Err(Error::ResponseTooLarge));
}

#[test]
fn malformed_evidence_and_out_of_contract_notification_fields_are_rejected() {
    for (pointer, value) in [
        ("/evidence/kind", json!("live-material-shortages")),
        (
            "/evidence/orderId",
            json!("00000000-0000-0000-0000-00000000000C"),
        ),
        ("/evidence/lineId", json!(Uuid::nil())),
        ("/evidence/planId", json!(Uuid::from_u128(99))),
        ("/evidence/path", json!("https://example.invalid/shortages")),
        ("/evidence/path", json!("//example.invalid/shortages")),
        ("/evidence/path", json!("synthetic-owner-canary")),
        ("/id", json!(Uuid::nil())),
        ("/category", json!("task")),
        ("/severity", json!("critical")),
        ("/code", json!("inventory.other")),
        ("/state", json!("resolved")),
        ("/occurredAt", json!("2026-12-13")),
        ("/parameters/uncoveredMaterials", json!(0)),
        ("/parameters/uncoveredMaterials", json!(257)),
    ] {
        let mut page = fixture()["page"].clone();
        *page["items"][0].pointer_mut(pointer).unwrap() = value;
        let error = serde_json::from_value::<Page>(page).unwrap_err();
        assert!(!error.to_string().contains("synthetic-owner-canary"));
    }
    let mut page = fixture()["page"].clone();
    page["items"][0]["extraOptionalField"] = json!(true);
    assert!(serde_json::from_value::<Page>(page).is_ok());
}

#[test]
fn required_nullable_cursor_and_count_bounds_are_checked() {
    for page in [
        json!({"items": []}),
        json!({"items": [], "nextCursor": ""}),
        json!({"items": [], "nextCursor": "a".repeat(65)}),
    ] {
        assert!(serde_json::from_value::<Page>(page).is_err());
    }
    for count in [
        json!({"total": 1001, "unread": 0, "truncated": true}),
        json!({"total": 1, "unread": 2, "truncated": false}),
        json!({"total": 0, "unread": 0}),
    ] {
        assert!(serde_json::from_value::<Count>(count).is_err());
    }
}
