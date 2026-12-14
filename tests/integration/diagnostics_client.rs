use erp4us_diagnostics::{
    ApplicationService, Client, Error, HeaderValue, HeartbeatState, LogCursor, LogLimit, LogPage,
    LogRecord, LogReport, MAX_RESPONSE_BYTES, Peer, Readiness, RuntimeState, ServiceState,
};
use std::{
    io::{self, BufRead, BufReader, Write},
    net::TcpListener,
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::time::{Instant, sleep};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

fn page(report: LogReport) -> LogPage {
    match report {
        LogReport::Available { page } => page,
        LogReport::Unavailable { .. } => panic!("expected an available log page"),
    }
}

fn observed(record: &LogRecord) -> u64 {
    match record {
        LogRecord::Manufacturing {
            observed_at_unix_ms,
            ..
        }
        | LogRecord::ArticleRelay {
            observed_at_unix_ms,
            ..
        } => *observed_at_unix_ms,
    }
}

async fn jetstream(client: &Client<'_>, health: &HeaderValue, wanted: Readiness) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        match client.application_health(health).await {
            Ok(report) => {
                if report.application_checks.iter().any(|check| {
                    check.service == ApplicationService::Jetstream && check.readiness == wanted
                }) {
                    assert!(report.jetstream.stream.is_none());
                    assert!(report.jetstream.consumer.is_none());
                    assert!(report.jetstream.pipeline_consumers.is_some());
                    assert_eq!(
                        report.article_relay_heartbeat.unwrap().state,
                        HeartbeatState::Unavailable
                    );
                    return;
                }
            }
            Err(Error::Unavailable) => {}
            Err(error) => panic!("health read failed: {error}"),
        }
        assert!(
            Instant::now() < deadline,
            "JetStream did not reach {wanted:?}"
        );
        sleep(Duration::from_millis(100)).await;
    }
}

async fn denials(client: &Client<'_>, bearer: &[HeaderValue]) {
    let [health, runtime, logs, _, tenant, expired] = bearer else {
        panic!("expected six fixture principals");
    };
    for (index, actor) in [health, runtime, logs, tenant, expired]
        .into_iter()
        .enumerate()
    {
        let expected = if index == 4 {
            Error::Unauthenticated
        } else {
            Error::Forbidden
        };
        let results = [
            client.application_health(actor).await.err(),
            client.runtime(actor).await.err(),
            client.logs(actor, LogLimit::MAX, None).await.err(),
        ];
        for (operation, result) in results.into_iter().enumerate() {
            assert_eq!(result, (operation != index).then_some(expected));
        }
    }
}

async fn pagination(
    client: &Client<'_>,
    logs: &HeaderValue,
    other_logs: &HeaderValue,
) -> LogCursor {
    let newest = page(client.logs(logs, LogLimit::MAX, None).await.unwrap());
    assert_eq!(newest.records.len(), 100);
    assert!(!newest.gap_before);
    let older = page(
        client
            .logs(
                logs,
                LogLimit::new(2).unwrap(),
                newest.before_cursor.as_ref(),
            )
            .await
            .unwrap(),
    );
    assert_eq!(older.records.len(), 2);
    assert_eq!(
        observed(&older.records[1]) + 1,
        observed(&newest.records[0])
    );
    let next = page(
        client
            .logs(logs, LogLimit::new(2).unwrap(), Some(&older.after_cursor))
            .await
            .unwrap(),
    );
    assert_eq!(next.records, newest.records[..2]);
    let earliest = page(
        client
            .logs(logs, LogLimit::MAX, older.before_cursor.as_ref())
            .await
            .unwrap(),
    );
    assert_eq!(earliest.records.len(), 3);
    assert!(earliest.gap_before && earliest.before_cursor.is_none());
    let empty = page(
        client
            .logs(logs, LogLimit::MAX, Some(&newest.after_cursor))
            .await
            .unwrap(),
    );
    assert!(empty.records.is_empty());
    assert_eq!(
        client
            .logs(other_logs, LogLimit::MAX, Some(&newest.after_cursor))
            .await
            .err(),
        Some(Error::CursorGone)
    );
    newest.after_cursor
}

async fn reject_log_reply(body: String, expected: Error) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let peer = Peer::new(&address, &address, Duration::from_secs(2)).unwrap();
    let responder = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut lines = BufReader::new(&socket).lines();
        assert_eq!(
            lines.next().unwrap().unwrap(),
            "GET /v1/admin/diagnostic-logs?limit=1 HTTP/1.1"
        );
        for line in lines {
            let line = line.unwrap().to_ascii_lowercase();
            if line.is_empty() {
                break;
            }
            assert!(!line.starts_with("x-tenant-id:") && !line.starts_with("x-organization-id:"));
        }
        write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nCache-Control: no-store\r\nContent-Length: {}\r\n\r\n", body.len()).unwrap();
        // The client may close immediately after seeing the oversized length.
        let _ = socket.write_all(body.as_bytes());
    });
    let bearer = HeaderValue::from_static("Bearer synthetic-wire-fixture");
    let result = Client::new(&peer)
        .logs(&bearer, LogLimit::new(1).unwrap(), None)
        .await;
    responder.join().unwrap();
    assert_eq!(result.err(), Some(expected));
}

async fn bounded_replies() {
    let record = serde_json::json!({
        "observed_at_unix_ms": 42, "service": "manufacturing",
        "severity": "info", "code": "manufacturing_listening",
    });
    let report = serde_json::json!({
        "state": "available", "page": {
            "records": [record, record], "before_cursor": null, "after_cursor": "synthetic_cursor",
            "gap_before": false,
        },
    });
    reject_log_reply(report.to_string(), Error::InvalidResponse).await;
    reject_log_reply(" ".repeat(MAX_RESPONSE_BYTES + 1), Error::ResponseTooLarge).await;
}

async fn rehearse() {
    let peer = Peer::new("127.0.0.1:8091", "127.0.0.1:8091", Duration::from_secs(4)).unwrap();
    let client = Client::new(&peer);
    let mut input = io::stdin().lines();
    let bearer: Vec<_> = input
        .by_ref()
        .take(6)
        .map(|line| HeaderValue::from_str(&format!("Bearer {}", line.unwrap())).unwrap())
        .collect();
    let [health, runtime, logs, other_logs, _, _] = bearer.as_slice() else {
        panic!("expected fixture tokens");
    };
    let mut cursor = None;
    for step in input {
        let step = step.unwrap();
        match step.as_str() {
            "initial" => {
                jetstream(&client, health, Readiness::Ready).await;
                denials(&client, &bearer).await;
                bounded_replies().await;
                assert!(matches!(
                    client.runtime(runtime).await.unwrap().state_at(now_ms()),
                    RuntimeState::Unavailable
                ));
            }
            "fresh" => {
                assert!(matches!(
                    client.runtime(runtime).await.unwrap().state_at(now_ms()),
                    RuntimeState::Fresh { services, .. }
                    if services.master_data == ServiceState::PresentRunning
                        && services.manufacturing == ServiceState::PresentExited
                        && services.article_relay == ServiceState::Absent
                ));
                cursor = Some(pagination(&client, logs, other_logs).await);
            }
            "stale" => assert!(matches!(
                client.runtime(runtime).await.unwrap().state_at(now_ms()),
                RuntimeState::Stale { .. }
            )),
            "broker-down" => jetstream(&client, health, Readiness::Unreachable).await,
            "broker-up" => jetstream(&client, health, Readiness::Ready).await,
            "invalid" => assert!(matches!(
                client.runtime(runtime).await.unwrap().state_at(now_ms()),
                RuntimeState::Unavailable
            )),
            "owner-down" => {
                let deadline = Instant::now() + Duration::from_secs(10);
                while !matches!(client.runtime(runtime).await, Err(Error::Unavailable)) {
                    assert!(Instant::now() < deadline, "owner did not stop");
                    sleep(Duration::from_millis(100)).await;
                }
            }
            "owner-up" => {
                jetstream(&client, health, Readiness::Ready).await;
                assert_eq!(
                    client
                        .logs(logs, LogLimit::MAX, Some(cursor.as_ref().unwrap()))
                        .await
                        .err(),
                    Some(Error::CursorGone)
                );
                let recovered = page(
                    client
                        .logs(logs, LogLimit::new(1).unwrap(), None)
                        .await
                        .unwrap(),
                );
                assert_eq!(recovered.records.len(), 1);
                assert!(matches!(
                    client.runtime(runtime).await.unwrap().state_at(now_ms()),
                    RuntimeState::Fresh { services, .. }
                    if services.manufacturing == ServiceState::PresentRunning
                ));
            }
            _ => panic!("unknown rehearsal step"),
        }
        if matches!(step.as_str(), "initial" | "stale" | "invalid") {
            assert!(matches!(
                client.logs(logs, LogLimit::MAX, None).await.unwrap(),
                LogReport::Unavailable { .. }
            ));
        }
        println!("{step}");
        io::stdout().flush().unwrap();
    }
}

fn main() {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(rehearse());
}
