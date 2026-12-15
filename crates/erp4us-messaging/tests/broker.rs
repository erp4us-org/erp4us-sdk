use erp4us_messaging::{
    ConnectOptions, Connection, Contract, Delivery, Envelope, Error, Kind, Layer, Route, Scope,
    Version,
};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::time::Duration;

#[derive(Deserialize, Serialize)]
struct Settings<const PROTOCOL: u64, const SCHEMA: u64> {
    key: String,
}

impl<const PROTOCOL: u64, const SCHEMA: u64> Contract for Settings<PROTOCOL, SCHEMA> {
    const ROUTE: Route<'static> = Route {
        layer: Layer::Config,
        domain: "messaging-test",
        kind: Kind::Query,
        resource: "settings",
        action: "get",
    };
    const SCHEMA_VERSION: &'static str = if SCHEMA == 1 { "1.0.0" } else { "2.0.0" };
    const PROTOCOL_SUPPORT: &'static str = if PROTOCOL == 1 { "=1.0.0" } else { "=2.0.0" };
    const SCHEMA_SUPPORT: &'static str = Self::SCHEMA_VERSION;
    const DELIVERY: Delivery = Delivery::Core;
}

#[tokio::test]
#[ignore = "requires the isolated NATS container from tests/integration/messaging.sh"]
async fn request_reply_and_version_routes_on_real_broker() {
    let url = std::env::var("NATS_TEST_URL").expect("NATS_TEST_URL");
    let connection = Connection::connect(&url, ConnectOptions::new())
        .await
        .unwrap();
    let mut v1 = connection
        .subscribe::<Settings<1, 1>>(1, Scope::System, 1)
        .await
        .unwrap();
    let mut schema2 = connection
        .subscribe::<Settings<1, 2>>(1, Scope::System, 2)
        .await
        .unwrap();
    let mut protocol2 = connection
        .subscribe::<Settings<2, 1>>(2, Scope::System, 1)
        .await
        .unwrap();
    round_trip::<1, 1>(&connection, &mut v1).await;
    assert!(
        tokio::time::timeout(Duration::from_millis(100), schema2.next())
            .await
            .is_err()
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(100), protocol2.next())
            .await
            .is_err()
    );
    round_trip::<1, 2>(&connection, &mut schema2).await;
    round_trip::<2, 1>(&connection, &mut protocol2).await;
    v1.unsubscribe().await.unwrap();
    assert!(matches!(
        connection
            .request(&message::<1, 1>(), Duration::from_secs(1))
            .await,
        Err(Error::Request(_))
    ));
    connection.drain().await.unwrap();
}

fn message<const PROTOCOL: u64, const SCHEMA: u64>() -> Envelope<Settings<PROTOCOL, SCHEMA>> {
    Envelope::system(
        Settings {
            key: "synthetic".into(),
        },
        Version::new(PROTOCOL, 0, 0),
        "erp4us.messaging-test",
        Version::new(0, 1, 0),
    )
    .unwrap()
}

async fn round_trip<const PROTOCOL: u64, const SCHEMA: u64>(
    connection: &Connection,
    subscription: &mut erp4us_messaging::Subscriber,
) {
    let request = message::<PROTOCOL, SCHEMA>();
    let reply = json!({"result": {"revision": 1}});
    let serve = async {
        let message = tokio::time::timeout(Duration::from_secs(3), subscription.next())
            .await
            .unwrap()
            .unwrap();
        let envelope = Envelope::<Settings<PROTOCOL, SCHEMA>>::decode(
            message.subject.as_str(),
            message.headers.as_ref().unwrap(),
            &message.payload,
        )
        .unwrap();
        assert_eq!(envelope.payload.key, "synthetic");
        connection.reply(&message, &reply).await.unwrap();
    };
    let (_, response) = tokio::join!(serve, connection.request(&request, Duration::from_secs(3)));
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&response.unwrap().payload).unwrap(),
        reply
    );
    assert!(matches!(
        connection.publish(&request).await,
        Err(Error::WrongTransport)
    ));
}

const WORKER_STREAM: &str = "SDK_WORKER_TEST";

#[derive(Debug, Deserialize, Serialize)]
struct Job {
    mode: String,
}

impl Contract for Job {
    const ROUTE: Route<'static> = Route {
        layer: Layer::Business,
        domain: "messaging-test",
        kind: Kind::Event,
        resource: "job",
        action: "queued",
    };
    const SCHEMA_VERSION: &'static str = "1.0.0";
    const PROTOCOL_SUPPORT: &'static str = "=1.0.0";
    const SCHEMA_SUPPORT: &'static str = "=1.0.0";
    const DELIVERY: Delivery = Delivery::JetStream(WORKER_STREAM);
}

#[tokio::test]
#[ignore = "requires the isolated NATS container from tests/integration/messaging.sh"]
async fn worker_settles_decoded_invalid_retried_and_quarantined_deliveries() {
    use erp4us_messaging::{
        Actor, Outcome, Quarantine, TenantScope, Worker, consumer, stream as js_stream,
    };
    use std::cell::RefCell;
    use uuid::Uuid;

    let url = std::env::var("NATS_TEST_URL").expect("NATS_TEST_URL");
    let connection = Connection::connect(&url, ConnectOptions::new())
        .await
        .unwrap();
    let jetstream = connection.jetstream(Duration::from_secs(3));
    let tenant = Uuid::new_v4();
    let scope = TenantScope {
        tenant_id: tenant,
        organization_id: Some(Uuid::new_v4()),
        actor: Actor::user(Uuid::new_v4()),
    };
    let subject = Job::ROUTE.subject(1, Scope::Tenant(tenant), 1).unwrap();
    let operations = jetstream.operations();
    let stream = operations
        .create_stream(js_stream::Config {
            name: WORKER_STREAM.into(),
            subjects: vec![subject.clone()],
            ..Default::default()
        })
        .await
        .unwrap();
    stream
        .create_consumer(consumer::pull::Config {
            durable_name: Some("worker-test".into()),
            ack_policy: consumer::AckPolicy::Explicit,
            max_ack_pending: 1,
            max_deliver: -1,
            ..Default::default()
        })
        .await
        .unwrap();

    let job = |mode: &str| {
        Envelope::tenant(
            Job { mode: mode.into() },
            scope.clone(),
            Version::new(1, 0, 0),
            "erp4us.messaging-test",
            Version::new(0, 1, 0),
        )
        .unwrap()
    };
    let first = job("ok");
    assert_eq!(first.message_type, subject);
    assert_eq!(first.tenant_id, Some(tenant));
    let caused = job("flaky").caused_by(&first);
    assert_eq!(caused.correlation_id, first.correlation_id);
    assert_eq!(caused.causation_id, Some(first.message_id));
    jetstream.publish(&first).await.unwrap(); // 1
    jetstream.publish(&caused).await.unwrap(); // 2
    operations
        .publish(subject.clone(), "not an envelope".into())
        .await
        .unwrap()
        .await
        .unwrap(); // 3
    jetstream.publish(&job("conflict")).await.unwrap(); // 4
    jetstream.publish(&job("down")).await.unwrap(); // 5

    let backoff = [Duration::from_millis(20), Duration::from_millis(20)];
    let worker = Worker::new(WORKER_STREAM, "worker-test", &backoff)
        .invalid_reason("invalid-test-envelope")
        .quarantine_retry(Duration::from_millis(20))
        .double_ack();
    let handled = RefCell::new(Vec::new());
    let quarantined = RefCell::new(Vec::new());
    let refused_once = RefCell::new(false);
    let run = worker.run::<Job>(
        &jetstream,
        async |received| {
            let mode = received.envelope.payload.mode.clone();
            handled
                .borrow_mut()
                .push((received.stream_sequence, received.delivered));
            match mode.as_str() {
                "ok" => Outcome::Ack,
                "flaky" if received.delivered < 2 => Outcome::Retry,
                "flaky" => Outcome::Ack,
                "conflict" => Outcome::Quarantine("conflict"),
                _ => Outcome::Retry,
            }
        },
        async |record: Quarantine<'_>| {
            assert_eq!(record.stream, WORKER_STREAM);
            if record.reason == "conflict" && !refused_once.replace(true) {
                return false;
            }
            quarantined.borrow_mut().push((
                record.stream_sequence,
                record.delivered,
                record.reason,
            ));
            true
        },
    );
    let drained = async {
        loop {
            let info = stream.consumer_info("worker-test").await.unwrap();
            if info.ack_floor.stream_sequence == 5 && info.num_ack_pending == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::select! {
        error = run => panic!("worker stopped: {error}"),
        result = tokio::time::timeout(Duration::from_secs(15), drained) => result.unwrap(),
    }
    assert_eq!(
        *handled.borrow(),
        [
            (1, 1),
            (2, 1),
            (2, 2),
            (4, 1),
            (4, 2),
            (5, 1),
            (5, 2),
            (5, 3)
        ]
    );
    assert_eq!(
        *quarantined.borrow(),
        [
            (3, 1, "invalid-test-envelope"),
            (4, 2, "conflict"),
            (5, 3, Worker::RETRY_EXHAUSTED)
        ]
    );
    operations.delete_stream(WORKER_STREAM).await.unwrap();
}
