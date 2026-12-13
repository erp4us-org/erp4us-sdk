#![cfg(feature = "hyper-transport")]

use erp4us_registry_models::{
    BudgetState, BudgetUnknownReason, Client, Error, HeaderValue, Peer, Scope, Status,
};
use serde_json::Value;
use std::{io::ErrorKind, time::Duration};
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
const BEARER: &str = "bEaReR synthetic-model-operator";
const JSON: &str = "CoNtEnT-TyPe: application/json\r\n";
const NO_STORE: &str = "CaChE-CoNtRoL: no-store\r\n";
const DEADLINE: Duration = Duration::from_secs(3);

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/status-v1.json")).unwrap()
}

fn reply(status: &str, headers: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

fn ok(body: &Value) -> String {
    reply("200 OK", &format!("{JSON}{NO_STORE}"), &body.to_string())
}

async fn exchange(scope: Scope, bearer: &str, reply: String) -> Result<Status, Error> {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let peer = Peer::new(
        &listener.local_addr().unwrap().to_string(),
        "fixture-registry",
        DEADLINE,
    )
    .unwrap();
    let expected_bearer = bearer.to_owned();
    let server = tokio::spawn(async move {
        timeout(DEADLINE, async {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(&mut stream);
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                assert!(reader.read_until(b'\n', &mut head).await.unwrap() > 0);
                assert!(head.len() < 4096);
            }
            assert!(reader.buffer().is_empty(), "unexpected GET body");

            let head = String::from_utf8(head).unwrap();
            let mut lines = head.lines();
            assert_eq!(
                lines.next(),
                Some("GET /v1/admin/workspace-models HTTP/1.1")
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
            assert_eq!(values("Authorization"), [expected_bearer.as_str()]);
            assert_eq!(values("Accept"), ["application/json"]);
            for (name, value) in scope.headers() {
                assert_eq!(values(name), [value.as_str()]);
            }
            assert!(values("Transfer-Encoding").is_empty());
            assert!(values("Content-Length").iter().all(|length| *length == "0"));
            assert!(values("Content-Type").is_empty());

            stream.write_all(reply.as_bytes()).await.unwrap();
            match stream.read(&mut [0]).await {
                Ok(0) => (),
                Err(error) if error.kind() == ErrorKind::ConnectionReset => (),
                other => panic!("expected Registry exchange to close: {other:?}"),
            }
        })
        .await
        .expect("loopback exchange timed out");
    });
    let bearer = HeaderValue::from_str(bearer).unwrap();
    let result = Client::new(&peer, &bearer, scope).status().await;
    server.await.unwrap();
    result
}

#[tokio::test]
async fn reads_disabled_known_and_unknown_status_over_the_wire() {
    let data = fixture();
    let disabled = exchange(SCOPE, BEARER, ok(&data["no_model"]))
        .await
        .unwrap();
    assert!(disabled.effective.is_none());
    let known = exchange(SCOPE, BEARER, ok(&data["known"])).await.unwrap();
    assert!(matches!(
        known.effective.unwrap().budget.state,
        BudgetState::Known { reserved, .. } if reserved.as_str() == "0.000002"
    ));
    let mut body = data["known"].clone();
    body["effective"]["budget"] = data["unknown_budget"].clone();
    let unknown = exchange(SCOPE, BEARER, ok(&body)).await.unwrap();
    assert_eq!(
        unknown.effective.unwrap().budget.state,
        BudgetState::Unknown {
            reason: BudgetUnknownReason::LedgerUnsettled
        }
    );
    body["effective"]["budget"] = data["not_configured_budget"].clone();
    let unconfigured = exchange(SCOPE, BEARER, ok(&body)).await.unwrap();
    assert_eq!(
        unconfigured.effective.unwrap().budget.state,
        BudgetState::NotConfigured
    );
}

#[tokio::test]
async fn preserves_owner_denials_without_reading_or_disclosing_error_bodies() {
    let foreign_tenant = Scope {
        tenant_id: Uuid::from_u128(3),
        ..SCOPE
    };
    let foreign_organization = Scope {
        organization_id: Uuid::from_u128(4),
        ..SCOPE
    };
    for (scope, bearer, status, expected) in [
        (SCOPE, BEARER, "400 Bad Request", Error::InvalidScope),
        (
            SCOPE,
            "Bearer synthetic-invalid",
            "401 Unauthorized",
            Error::Unauthorized,
        ),
        (
            SCOPE,
            "Bearer synthetic-observer-only",
            "403 Forbidden",
            Error::Forbidden,
        ),
        (foreign_tenant, BEARER, "403 Forbidden", Error::Forbidden),
        (
            foreign_organization,
            BEARER,
            "403 Forbidden",
            Error::Forbidden,
        ),
        (SCOPE, BEARER, "503 Service Unavailable", Error::Unavailable),
    ] {
        // The fixture leaves the oversized body incomplete. Mapping the status
        // cannot depend on collecting it or inspecting its headers as JSON.
        let response =
            format!("HTTP/1.1 {status}\r\nContent-Length: 262144\r\n\r\nsynthetic-owner-canary");
        let error = exchange(scope, bearer, response).await.unwrap_err();
        assert_eq!(error, expected);
        assert!(!format!("{error} {error:?}").contains("synthetic-"));
    }

    let redirect = reply("302 Found", "Location: /not-a-status-read\r\n", "");
    assert_eq!(
        exchange(SCOPE, BEARER, redirect).await,
        Err(Error::UnexpectedStatus(302))
    );
    assert_eq!(
        exchange(SCOPE, BEARER, "HTTP/1.1 204 No Content\r\n\r\n".into()).await,
        Err(Error::UnexpectedStatus(204))
    );
}

#[tokio::test]
async fn accepts_only_exact_singleton_json_and_no_store_metadata() {
    let body = fixture()["no_model"].to_string();
    for headers in [
        JSON.into(),
        NO_STORE.into(),
        format!("{JSON}{NO_STORE}content-type: application/json\r\n"),
        format!("{JSON}{NO_STORE}cache-control: no-store\r\n"),
        format!("Content-Type: application/json; charset=utf-8\r\n{NO_STORE}"),
        format!("{JSON}Cache-Control: no-store, private\r\n"),
    ] {
        assert_eq!(
            exchange(SCOPE, BEARER, reply("200 OK", &headers, &body)).await,
            Err(Error::InvalidResponse),
            "{headers:?}"
        );
    }
}

#[tokio::test]
async fn rejects_malformed_and_oversized_success_bodies() {
    for body in ["{\"synthetic-owner-canary\":", "{}", "null"] {
        let malformed = reply("200 OK", &format!("{JSON}{NO_STORE}"), body);
        let error = exchange(SCOPE, BEARER, malformed).await.unwrap_err();
        assert_eq!(error, Error::InvalidResponse);
        assert!(!format!("{error} {error:?}").contains("synthetic-owner-canary"));
    }

    let limit = 128 * 1024;
    let mut padded = fixture()["no_model"].to_string();
    padded.push_str(&" ".repeat(limit - padded.len()));
    assert!(
        exchange(
            SCOPE,
            BEARER,
            reply("200 OK", &format!("{JSON}{NO_STORE}"), &padded)
        )
        .await
        .is_ok()
    );
    let oversized = format!("{padded} ");
    for response in [
        reply("200 OK", &format!("{JSON}{NO_STORE}"), &oversized),
        format!(
            "HTTP/1.1 200 OK\r\n{JSON}{NO_STORE}Transfer-Encoding: chunked\r\n\r\n{:x}\r\n{oversized}\r\n0\r\n\r\n",
            oversized.len()
        ),
    ] {
        assert_eq!(
            exchange(SCOPE, BEARER, response).await,
            Err(Error::ResponseTooLarge)
        );
    }
}
