use erp4us_diagnostics::restart::{RestartClient, RestartError, RestartService, RestartState};
use erp4us_diagnostics::{
    ApplicationService, Client, Error, HeaderValue, HeartbeatState, LogCursor, LogLimit, LogPage,
    LogRecord, LogReport, MAX_RESPONSE_BYTES, MongoCollectionState, MongoReadiness,
    NatsObserverConnection, NatsReachability, Peer, Readiness, RuntimeState, ServiceReadiness,
    ServiceState, Unobserved,
};
use std::{
    io::{self, BufRead, BufReader, Write},
    net::TcpListener,
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::time::{Instant, sleep};

mod configured_diagnostics_client;
mod service_metadata;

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
    let [
        health,
        runtime,
        logs,
        nats,
        _,
        tenant,
        expired,
        _,
        services,
        databases,
        ..,
    ] = bearer
    else {
        panic!("expected ten fixture principals");
    };
    for (index, actor) in [
        health, runtime, logs, nats, services, databases, tenant, expired,
    ]
    .into_iter()
    .enumerate()
    {
        let expected = if index == 7 {
            Error::Unauthenticated
        } else {
            Error::Forbidden
        };
        let results = [
            client.application_health(actor).await.err(),
            client.runtime(actor).await.err(),
            client.logs(actor, LogLimit::MAX, None).await.err(),
            client.nats(actor).await.err(),
            client.services(actor).await.err(),
            client.databases(actor).await.err(),
        ];
        for (operation, result) in results.into_iter().enumerate() {
            assert_eq!(result, (operation != index).then_some(expected));
        }
    }
}

async fn catalog(
    client: &Client<'_>,
    services: &HeaderValue,
    databases: &HeaderValue,
    wanted: MongoReadiness,
) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let started = Instant::now();
        let report = client.databases(databases).await.unwrap();
        let sample = report.snapshot_after(started.elapsed()).unwrap();
        assert!(report.snapshot_after(report.window().validity()).is_none());
        if sample.server.readiness != wanted {
            assert!(
                Instant::now() < deadline,
                "MongoDB did not reach {wanted:?}"
            );
            sleep(Duration::from_millis(100)).await;
            continue;
        }
        let [database] = sample.databases.as_slice() else {
            panic!("expected only the allowed database");
        };
        assert_eq!(database.name, "fixture_metrics");
        assert_eq!(database.owner_service, "worker");
        assert_eq!(database.storage_bytes, None);
        let [empty, missing] = database.collections.as_slice() else {
            panic!("expected only the allowed collections");
        };
        assert_eq!(empty.name, "empty");
        assert_eq!(missing.name, "missing");
        assert!(missing.stats.is_none() && missing.indexes.is_none());
        if wanted == MongoReadiness::Ready {
            assert!(
                sample
                    .server
                    .version
                    .as_deref()
                    .unwrap()
                    .starts_with("8.0.")
            );
            assert_eq!(empty.state, MongoCollectionState::Observed);
            assert_eq!(empty.stats.as_ref().unwrap().documents, 0);
            let [primary, withheld] = empty.indexes.as_deref().unwrap() else {
                panic!("expected only the projected index summaries");
            };
            assert_eq!(primary.name.as_deref(), Some("_id_"));
            assert!(primary.unique);
            assert_eq!(withheld.name, None);
            assert_eq!(withheld.key_count, 1);
            assert_eq!(missing.state, MongoCollectionState::Missing);
        } else {
            assert_eq!(sample.server.version, None);
            assert_eq!(empty.state, MongoCollectionState::Unavailable);
            assert!(empty.stats.is_none() && empty.indexes.is_none());
            assert_eq!(missing.state, MongoCollectionState::Unavailable);
        }
        break;
    }

    let started = Instant::now();
    let report = client.services(services).await.unwrap();
    let [diagnostics, mongo, stopped, worker] = report.snapshot_after(started.elapsed()).unwrap()
    else {
        panic!("expected only configured services");
    };
    assert_eq!(diagnostics.id, "diagnostics");
    assert_eq!(diagnostics.readiness, ServiceReadiness::Ready);
    assert!(diagnostics.version.is_some());
    assert_eq!(mongo.display_name, "MongoDB");
    let readiness = match wanted {
        MongoReadiness::Ready => ServiceReadiness::Ready,
        MongoReadiness::Unavailable => ServiceReadiness::Unavailable,
    };
    assert_eq!(mongo.readiness, readiness);
    assert_eq!(stopped.readiness, ServiceReadiness::Unknown);
    assert_eq!(worker.readiness, ServiceReadiness::Unknown);
    assert_eq!(worker.version, None);
    assert!(report.snapshot_after(report.window().validity()).is_none());
}

async fn restart_without_host(peer: &Peer, bearer: &[HeaderValue]) {
    let [health, _, _, _, _, tenant, expired, operator, ..] = bearer else {
        panic!("expected fixture principals");
    };
    for (actor, expected) in [
        (health, RestartError::Forbidden),
        (tenant, RestartError::Forbidden),
        (expired, RestartError::Unauthenticated),
        (operator, RestartError::HostUnavailable),
    ] {
        assert_eq!(
            RestartClient::new(peer, actor)
                .preview(uuid::Uuid::from_u128(42))
                .await
                .err(),
            Some(expected)
        );
    }
}

async fn restart_wire(address: &str, deployment: &str, mode: &str) {
    let peer = Peer::new(address, address, Duration::from_secs(3)).unwrap();
    let bearer = HeaderValue::from_static("Bearer synthetic-restart-fixture");
    let deployment = deployment.parse().unwrap();
    let preview = match RestartClient::new(&peer, &bearer).preview(deployment).await {
        Ok(preview) => preview,
        Err(error) => {
            println!("{error:?}");
            return;
        }
    };
    assert_eq!(preview.deployment_id(), deployment);
    assert_eq!(preview.service_id(), RestartService::Manufacturing);
    assert_eq!(preview.snapshot().state, RestartState::Running);
    assert!(!preview.preview_id().is_nil());
    if mode == "preview" {
        assert!(preview.expires_at_unix_ms() > now_ms());
        println!("Previewed");
        return;
    }
    assert_eq!(mode, "execute");
    match preview.confirm().execute().await {
        Ok(()) => println!("Restarted"),
        Err(error) => println!("{error:?}"),
    }
}

async fn nats_connections(
    client: &Client<'_>,
    bearer: &HeaderValue,
    wanted: NatsReachability,
    after_connection: u64,
) -> u64 {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let started = Instant::now();
        match client.nats(bearer).await {
            Ok(report) => {
                let sample = report.snapshot_after(started.elapsed()).unwrap();
                let connections = sample.server.observer_successful_connections;
                if sample.server.state == wanted && connections > after_connection {
                    if wanted == NatsReachability::Reachable {
                        assert_eq!(
                            sample.server.observer_connection,
                            NatsObserverConnection::Connected
                        );
                        assert_eq!(sample.jetstream.readiness, Readiness::Ready);
                        let storage = sample.jetstream.account_storage.as_ref().unwrap();
                        assert_eq!((storage.memory_bytes, storage.file_bytes), (0, 0));
                    } else {
                        assert_eq!(sample.jetstream.readiness, Readiness::Unreachable);
                        assert!(sample.jetstream.account_storage.is_none());
                    }
                    assert!(sample.jetstream.stream.metrics.is_none());
                    assert!(
                        sample
                            .jetstream
                            .consumers
                            .iter()
                            .all(|consumer| consumer.metrics.is_none())
                    );
                    assert_eq!(sample.unobserved.connections, Unobserved::Unavailable);
                    assert_eq!(sample.unobserved.traffic_rates, Unobserved::Unavailable);
                    assert_eq!(sample.unobserved.quarantine, Unobserved::Unavailable);
                    assert_eq!(
                        sample.unobserved.correlation_history,
                        Unobserved::Unavailable
                    );
                    assert!(report.snapshot_after(report.window().validity()).is_none());
                    return connections;
                }
            }
            Err(Error::Unavailable) => {}
            Err(error) => panic!("NATS read failed: {error}"),
        }
        assert!(Instant::now() < deadline, "NATS did not reach {wanted:?}");
        sleep(Duration::from_millis(100)).await;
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

fn reply_from_loopback(
    request_line: &'static str,
    status: &'static str,
    body: String,
) -> (Peer, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let peer = Peer::new(&address, &address, Duration::from_secs(2)).unwrap();
    let responder = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut lines = BufReader::new(&socket).lines();
        assert_eq!(lines.next().unwrap().unwrap(), request_line);
        let mut auth_count = 0;
        for line in lines {
            let line = line.unwrap().to_ascii_lowercase();
            if line.is_empty() {
                break;
            }
            assert!(
                !line.starts_with("x-erp4us-tenant:")
                    && !line.starts_with("x-erp4us-organization:")
            );
            if line.starts_with("authorization:") {
                assert_eq!(line, "authorization: bearer synthetic-wire-fixture");
                auth_count += 1;
            }
        }
        assert_eq!(auth_count, 1);
        write!(socket, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nCache-Control: no-store\r\nContent-Length: {}\r\n\r\n", body.len()).unwrap();
        // The client may close immediately after seeing the oversized length.
        let _ = socket.write_all(body.as_bytes());
    });
    (peer, responder)
}

async fn reject_log_reply(body: String, expected: Error) {
    let (peer, responder) = reply_from_loopback(
        "GET /v1/admin/diagnostic-logs?limit=1 HTTP/1.1",
        "200 OK",
        body,
    );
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
    for (status, expected) in [
        ("200 OK", Error::ResponseTooLarge),
        ("503 Service Unavailable", Error::Unavailable),
    ] {
        let body = " ".repeat(MAX_RESPONSE_BYTES + 1);
        let (peer, responder) = reply_from_loopback("GET /v1/admin/nats HTTP/1.1", status, body);
        let bearer = HeaderValue::from_static("Bearer synthetic-wire-fixture");
        let result = Client::new(&peer).nats(&bearer).await;
        responder.join().unwrap();
        assert_eq!(result.err(), Some(expected));
    }

    let indexes: Vec<_> = (0..64)
        .map(|number| {
            serde_json::json!({
                "name": format!("index-{number:02}-{}", "x".repeat(71)), "key_count": 1,
                "unique": false, "sparse": false, "hidden": false,
            })
        })
        .collect();
    let collections: Vec<_> = (0..16)
        .map(|number| {
            serde_json::json!({
                "name": format!("collection-{number:02}"), "state": "observed",
                "stats": null, "indexes": indexes,
            })
        })
        .collect();
    let body = serde_json::json!({
        "observed_at_unix_ms": 42, "expires_at_unix_ms": 10_042,
        "server": {"readiness": "ready", "version": null},
        "databases": [{"name": "fixture_db", "owner_service": "worker", "storage_bytes": null,
                       "collections": collections}],
    })
    .to_string();
    assert!(body.len() > MAX_RESPONSE_BYTES);
    let request = "GET /v1/admin/databases HTTP/1.1";
    let bearer = HeaderValue::from_static("Bearer synthetic-wire-fixture");
    let (peer, responder) = reply_from_loopback(request, "200 OK", body);
    let report = Client::new(&peer).databases(&bearer).await.unwrap();
    responder.join().unwrap();
    assert_eq!(
        report.snapshot_at(42).unwrap().databases[0]
            .collections
            .len(),
        16
    );
    let (peer, responder) = reply_from_loopback(request, "200 OK", " ".repeat(256 * 1024 + 1));
    let result = Client::new(&peer).databases(&bearer).await;
    responder.join().unwrap();
    assert_eq!(result.err(), Some(Error::ResponseTooLarge));

    let request = "GET /v2/admin/runtime HTTP/1.1";
    let (peer, responder) = reply_from_loopback(request, "200 OK", " ".repeat(256 * 1024 + 1));
    let result = Client::new(&peer).configured_runtime(&bearer).await;
    responder.join().unwrap();
    assert_eq!(result.err(), Some(Error::ResponseTooLarge));

    let worker = erp4us_diagnostics::configured::CatalogId::try_from("worker".to_owned()).unwrap();
    let request = "GET /v2/admin/diagnostic-logs?limit=1&service=worker HTTP/1.1";
    for (body, expected) in [
        (
            serde_json::json!({
                "id": "another-service", "state": "unsupported", "expires_at_unix_ms": null,
                "gap": null, "started_at_unix_ms": null, "through_unix_ms": null, "page": null,
            })
            .to_string(),
            Error::InvalidResponse,
        ),
        (" ".repeat(MAX_RESPONSE_BYTES + 1), Error::ResponseTooLarge),
    ] {
        let (peer, responder) = reply_from_loopback(request, "200 OK", body);
        let result = Client::new(&peer)
            .configured_logs(&bearer, &worker, LogLimit::new(1).unwrap(), None)
            .await;
        responder.join().unwrap();
        assert_eq!(result.err(), Some(expected));
    }
}

async fn rehearse() {
    let peer = Peer::new("127.0.0.1:8091", "127.0.0.1:8091", Duration::from_secs(4)).unwrap();
    let client = Client::new(&peer);
    let mut input = io::stdin().lines();
    let bearer: Vec<_> = input
        .by_ref()
        .take(12)
        .map(|line| HeaderValue::from_str(&format!("Bearer {}", line.unwrap())).unwrap())
        .collect();
    let [
        health,
        runtime,
        logs,
        nats,
        other_logs,
        _,
        _,
        _,
        services,
        databases,
        ..,
    ] = bearer.as_slice()
    else {
        panic!("expected fixture tokens");
    };
    let mut cursor = None;
    let mut configured_page = None;
    let mut connections = 0;
    for step in input {
        let step = step.unwrap();
        match step.as_str() {
            "initial" => {
                jetstream(&client, health, Readiness::Ready).await;
                denials(&client, &bearer).await;
                restart_without_host(&peer, &bearer).await;
                bounded_replies().await;
                configured_diagnostics_client::step(&step, &client, &bearer, &mut configured_page)
                    .await;
                connections = nats_connections(&client, nats, NatsReachability::Reachable, 0).await;
                catalog(&client, services, databases, MongoReadiness::Ready).await;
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
            "broker-down" => {
                jetstream(&client, health, Readiness::Unreachable).await;
                assert_eq!(
                    nats_connections(&client, nats, NatsReachability::Unavailable, 0).await,
                    connections
                );
            }
            "broker-up" => {
                nats_connections(&client, nats, NatsReachability::Reachable, connections).await;
                jetstream(&client, health, Readiness::Ready).await;
            }
            "mongo-down" => {
                catalog(&client, services, databases, MongoReadiness::Unavailable).await
            }
            "mongo-up" => catalog(&client, services, databases, MongoReadiness::Ready).await,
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
            name if name.starts_with("v2-") => {
                if name == "v2-missing" {
                    jetstream(&client, health, Readiness::Ready).await;
                }
                configured_diagnostics_client::step(name, &client, &bearer, &mut configured_page)
                    .await;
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
        .block_on(async {
            let args: Vec<_> = std::env::args().skip(1).collect();
            match args.as_slice() {
                [flag, address, deployment, mode] if flag == "--restart-wire" => {
                    restart_wire(address, deployment, mode).await;
                }
                [flag] if flag == "--metadata" => service_metadata::main().unwrap(),
                [] => rehearse().await,
                _ => panic!("unknown rehearsal arguments"),
            }
        });
}
