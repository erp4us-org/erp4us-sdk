use erp4us_workspace_session::{
    Client, Error, HeaderValue, MAX_RESPONSE_BYTES, Peer, TransportError, VerifiedSession,
};
use serde_json::json;
use std::time::Duration;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    time::timeout,
};
use uuid::Uuid;

const JSON: &str = "Content-Type: application/json\r\n";
const NO_STORE: &str = "Cache-Control: no-store\r\n";
const DEADLINE: Duration = Duration::from_secs(3);
const ACTOR: Uuid = Uuid::from_u128(1);
const TENANT: Uuid = Uuid::from_u128(2);
const ORGANIZATION: Uuid = Uuid::from_u128(3);
const OTHER_TENANT: Uuid = Uuid::from_u128(4);
const OTHER_ORGANIZATION: Uuid = Uuid::from_u128(5);

fn reply(status: &str, headers: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

fn ok(body: &str) -> String {
    reply("200 OK", &format!("{JSON}{NO_STORE}"), body)
}

async fn request(listener: &TcpListener, bearer: &str) -> TcpStream {
    let (mut stream, _) = listener.accept().await.unwrap();
    let mut reader = BufReader::new(&mut stream);
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        assert!(reader.read_until(b'\n', &mut head).await.unwrap() > 0);
        assert!(head.len() < 4096);
    }
    assert!(reader.buffer().is_empty());
    let head = String::from_utf8(head).unwrap();
    let mut lines = head.lines();
    assert_eq!(lines.next(), Some("GET /v1/session HTTP/1.1"));
    let mut authorization = Vec::new();
    for (name, value) in lines
        .take_while(|line| !line.is_empty())
        .map(|line| line.split_once(": ").unwrap())
    {
        match name.to_ascii_lowercase().as_str() {
            "authorization" => authorization.push(value),
            "content-length" => assert_eq!(value, "0"),
            "x-erp4us-tenant" | "x-erp4us-organization" | "transfer-encoding" => {
                panic!("unexpected session request header")
            }
            _ => {}
        }
    }
    assert_eq!(authorization, [bearer]);
    stream
}

fn peer(listener: &TcpListener, deadline: Duration) -> Peer {
    Peer::new(
        &listener.local_addr().unwrap().to_string(),
        "fixture-master-data",
        deadline,
    )
    .unwrap()
}

async fn exchange(reply: String) -> Result<VerifiedSession, Error> {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let peer = peer(&listener, DEADLINE);
    let bearer = "bEaReR synthetic-credential";
    let server = async {
        let mut stream = request(&listener, bearer).await;
        stream.write_all(reply.as_bytes()).await.unwrap();
    };
    let client = Client::new(&peer);
    let header = HeaderValue::from_static(bearer);
    let (_, result) = timeout(DEADLINE, async {
        tokio::join!(server, client.read(&header))
    })
    .await
    .unwrap();
    result
}

#[tokio::test]
async fn changing_credentials_on_the_same_client_never_reuses_a_session() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let peer = peer(&listener, DEADLINE);
    let first = HeaderValue::from_static("Bearer synthetic-first");
    let second = HeaderValue::from_static("Bearer synthetic-second");
    let second_actor = Uuid::from_u128(10);
    let named = json!({
        "actor_id": ACTOR,
        "display_name": "Émilie Example",
        "platform_permissions": ["platform.health.read"],
        "future_field": true,
        "grants": [
            {"tenant_id": TENANT, "organization_id": ORGANIZATION, "permissions": ["read"],
             "tenant_name": "Tenant", "organization_name": "Company", "future_field": true},
            {"tenant_id": TENANT, "organization_id": OTHER_ORGANIZATION, "permissions": ["write"],
             "organization_name": "Other company"},
            {"tenant_id": OTHER_TENANT, "organization_id": ORGANIZATION, "permissions": ["read"]},
            {"tenant_id": TENANT, "organization_id": ORGANIZATION, "permissions": ["other"],
             "tenant_name": "Tenant", "organization_name": "Company"},
        ],
    });
    let legacy = json!({
        "actor_id": second_actor,
        "grants": [{"tenant_id": TENANT, "organization_id": ORGANIZATION, "permissions": ["read"]}],
    });
    let server = async {
        for (bearer, response) in [
            (&first, ok(&named.to_string())),
            (&second, ok(&legacy.to_string())),
            (&first, reply("403 Forbidden", "", "")),
        ] {
            let mut socket = request(&listener, bearer.to_str().unwrap()).await;
            socket.write_all(response.as_bytes()).await.unwrap();
        }
    };
    let client = Client::new(&peer);
    let reads = async {
        let result = client.read(&first).await.unwrap();
        assert_eq!(result.actor.actor_id, ACTOR);
        assert_eq!(result.actor.display_name.as_deref(), Some("Émilie Example"));
        assert_eq!(result.platform_permissions, ["platform.health.read"]);
        assert_eq!(result.grants.len(), 4);
        for (grant, (tenant_id, organization_id, permission, tenant_name, organization_name)) in
            result.grants.iter().zip([
                (
                    TENANT,
                    ORGANIZATION,
                    "read",
                    Some("Tenant"),
                    Some("Company"),
                ),
                (
                    TENANT,
                    OTHER_ORGANIZATION,
                    "write",
                    None,
                    Some("Other company"),
                ),
                (OTHER_TENANT, ORGANIZATION, "read", None, None),
                (
                    TENANT,
                    ORGANIZATION,
                    "other",
                    Some("Tenant"),
                    Some("Company"),
                ),
            ])
        {
            assert_eq!(grant.scope.tenant_id, tenant_id);
            assert_eq!(grant.scope.organization_id, organization_id);
            assert_eq!(grant.permissions, [permission]);
            assert_eq!(grant.labels.tenant_name.as_deref(), tenant_name);
            assert_eq!(grant.labels.organization_name.as_deref(), organization_name);
        }
        let result = client.read(&second).await.unwrap();
        assert_eq!(result.actor.actor_id, second_actor);
        assert_eq!(result.actor.display_name, None);
        assert!(result.platform_permissions.is_empty());
        assert_eq!(result.grants.len(), 1);
        assert_eq!(result.grants[0].scope.tenant_id, TENANT);
        assert_eq!(result.grants[0].scope.organization_id, ORGANIZATION);
        assert_eq!(result.grants[0].permissions, ["read"]);
        assert_eq!(result.grants[0].labels.tenant_name, None);
        assert_eq!(result.grants[0].labels.organization_name, None);
        assert_eq!(client.read(&first).await.err(), Some(Error::Forbidden));
    };
    timeout(DEADLINE, async { tokio::join!(server, reads) })
        .await
        .unwrap();
}

#[tokio::test]
async fn reports_denial_and_outage_without_collecting_failure_bodies() {
    for (status, error) in [
        ("401 Unauthorized", Error::Unauthenticated),
        ("403 Forbidden", Error::Forbidden),
        ("503 Service Unavailable", Error::Unavailable),
        ("302 Found", Error::UnexpectedStatus(302)),
    ] {
        // The body is both oversized and incomplete. The status survives either condition.
        let reply = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nLocation: /canary-location\r\n\r\ncanary-body",
            MAX_RESPONSE_BYTES + 1
        );
        let result = exchange(reply).await.err().unwrap();
        assert_eq!(result, error);
        assert!(!format!("{result:?} {result}").contains("canary"));
        assert!(!format!("{result:?} {result}").contains("synthetic-credential"));
    }
}

#[tokio::test]
async fn requires_v1_json_objects_and_non_cacheable_metadata() {
    let legacy = json!({"actor_id": ACTOR, "grants": []}).to_string();
    for headers in [
        JSON.into(),
        NO_STORE.into(),
        format!("{JSON}Cache-Control: public\r\n"),
        format!("{JSON}{NO_STORE}{NO_STORE}"),
    ] {
        assert_eq!(
            exchange(reply("200 OK", &headers, &legacy)).await.err(),
            Some(Error::InvalidResponse)
        );
    }
    for body in [
        format!(r#"["{ACTOR}",[]]"#),
        format!(r#"{{"actor_id":"{ACTOR}","grants":[["{TENANT}","{ORGANIZATION}",[]]]}}"#),
        format!(r#"{{"actor_id":"{ACTOR}","actor_id":"{ACTOR}","grants":[]}}"#),
        format!(
            r#"{{"actor_id":"{ACTOR}","grants":[{{"tenant_id":"{TENANT}","tenant_id":"{OTHER_TENANT}","organization_id":"{ORGANIZATION}","permissions":[]}}]}}"#
        ),
        format!(
            r#"{{"actor_id":"{ACTOR}","grants":[{{"tenant_id":"{TENANT}","organization_id":"{ORGANIZATION}","permissions":[],"tenant_name":"Company","tenant_name":"Other"}}]}}"#
        ),
        format!(
            r#"{{"actor_id":"{ACTOR}","grants":[{{"tenant_id":"{TENANT}","organization_id":"{ORGANIZATION}","permissions":[true]}}]}}"#
        ),
        format!(
            r#"{{"actor_id":"{ACTOR}","grants":[{{"tenant_id":"{TENANT}","permissions":[]}}]}}"#
        ),
        format!(r#"{{"actor_id":"{ACTOR}","display_name":null,"grants":[]}}"#),
        format!(r#"{{"actor_id":"{ACTOR}","display_name":"bad\u202Ename","grants":[]}}"#),
        r#"{"actor_id":"private-owner-canary","grants":[]}"#.into(),
    ] {
        let error = exchange(ok(&body)).await.err().unwrap();
        assert_eq!(error, Error::InvalidResponse);
        assert!(!format!("{error} {error:?}").contains("private-owner-canary"));
    }
}

#[tokio::test]
async fn bounds_fixed_length_and_streamed_success_bodies_and_total_time() {
    let mut at_limit = json!({"actor_id": ACTOR, "grants": []}).to_string();
    at_limit.push_str(&" ".repeat(MAX_RESPONSE_BYTES - at_limit.len()));
    assert!(exchange(ok(&at_limit)).await.is_ok());
    let too_large = format!("{at_limit} ");
    for response in [
        // Advertise a length over the limit without sending that body.
        format!(
            "HTTP/1.1 200 OK\r\n{JSON}{NO_STORE}Content-Length: {}\r\n\r\n",
            too_large.len()
        ),
        format!(
            "HTTP/1.1 200 OK\r\n{JSON}{NO_STORE}Transfer-Encoding: chunked\r\n\r\n{:x}\r\n{too_large}\r\n0\r\n\r\n",
            too_large.len()
        ),
    ] {
        assert_eq!(
            exchange(response).await.err(),
            Some(Error::ResponseTooLarge)
        );
    }

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let peer = peer(&listener, Duration::from_millis(200));
    let bearer = "Bearer synthetic-timeout";
    let server = async {
        let mut stream = request(&listener, bearer).await;
        stream
            .write_all(
                format!("HTTP/1.1 200 OK\r\n{JSON}{NO_STORE}Content-Length: 100\r\n\r\n{{")
                    .as_bytes(),
            )
            .await
            .unwrap();
        stream
    };
    let client = Client::new(&peer);
    let header = HeaderValue::from_static(bearer);
    let (_, result) = timeout(DEADLINE, async {
        tokio::join!(server, client.read(&header))
    })
    .await
    .unwrap();
    assert_eq!(
        result.err(),
        Some(Error::Transport(TransportError::Timeout))
    );
}
