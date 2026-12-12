use super::*;
use erp4us_messaging::{AckKind, Envelope, HeaderMap, StreamMessage};
use erp4us_notifications::{Error, Notification};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const BASE: &str =
    include_str!("../../../../contracts/examples/nats/inventory-shortage-notification-v1.json");
const CASES: &str =
    include_str!("../../../../contracts/examples/nats/scoped-notification-v1-cases.json");
const FOREIGN: Uuid = uuid!("847afe67-a7b1-4128-ab14-dec450c74b05");
const CANARY: &str = "synthetic-secret-canary";

#[test]
fn shared_wire_cases() {
    let binding = Binding::<Inventory>::new(IDENTITY).unwrap();
    let base: Value = serde_json::from_str(BASE).unwrap();
    let cases: Value = serde_json::from_str(CASES).unwrap();
    for case in cases["cases"].as_array().unwrap() {
        let subject = case["subject"]
            .as_str()
            .unwrap_or(base["subject"].as_str().unwrap());
        let mut body = base["envelope"].clone();
        let mut headers = base["headers"].clone();
        overlay(&mut body, &case["envelope"]);
        overlay(&mut body["payload"], &case["payload"]);
        overlay(&mut headers, &case["headers"]);
        let mut wire_headers = HeaderMap::new();
        for (name, value) in headers.as_object().unwrap() {
            wire_headers.insert(name.as_str(), value.as_str().unwrap());
        }
        let decoded = binding.decode(subject, &wire_headers, &serde_json::to_vec(&body).unwrap());
        let outcome = match decoded {
            Ok(envelope) => {
                assert_eq!(envelope.payload.details().deduplication_key, PLAN);
                assert_eq!(serde_json::to_value(envelope).unwrap(), body);
                "accepted"
            }
            Err(error) => {
                assert_redacted(&error);
                match error {
                    Error::UnsupportedProtocol => "unsupportedProtocol",
                    Error::UnsupportedSchema => "unsupportedSchema",
                    Error::ScopeDenied => "scopeDenied",
                    Error::ProducerDenied => "producerDenied",
                    Error::InvalidCorrelation => "invalidCorrelation",
                    Error::InvalidWire => "invalidWire",
                    other => panic!("unexpected fixture error category: {other}"),
                }
            }
        };
        assert_eq!(outcome, case["expected"], "{}", case["name"]);
    }
}

fn overlay(base: &mut Value, changes: &Value) {
    if let Some(changes) = changes.as_object() {
        base.as_object_mut().unwrap().extend(changes.clone());
    }
}

#[test]
fn validates_channel_scope_and_causation_on_construction() {
    struct Diagnostics;
    impl Producer for Diagnostics {
        const DOMAIN: &'static str = "diagnostics";
        const CHANNEL: Channel = Channel::CriticalDiagnostics;

        fn accepts(details: &Details) -> bool {
            details.code == "diagnostics.worker-stopped"
        }
    }

    struct ExampleTasks;
    impl Producer for ExampleTasks {
        const DOMAIN: &'static str = "example-tasks";
        const CHANNEL: Channel = Channel::Business;

        fn accepts(details: &Details) -> bool {
            details.code == "example-tasks.review"
        }
    }

    let diagnostics = Binding::<Diagnostics>::new(IDENTITY).unwrap();
    let task_binding = Binding::<ExampleTasks>::new(IDENTITY).unwrap();
    let timestamp = OffsetDateTime::UNIX_EPOCH;
    let version = Version::new(0, 1, 0);
    let mut details = shortage();
    details.code = "diagnostics.worker-stopped".into();
    details.category = Category::TechnicalAlert;
    assert_eq!(
        diagnostics
            .prepare(details, timestamp, version.clone(), Correlation::Root)
            .err(),
        Some(Error::InvalidWire)
    );
    let mut details = shortage();
    details.code = "diagnostics.worker-stopped".into();
    details.category = Category::TechnicalAlert;
    details.severity = Severity::Critical;
    let incident = diagnostics
        .prepare(details, timestamp, version.clone(), Correlation::Root)
        .unwrap();
    assert!(
        incident
            .message_type
            .ends_with(".diagnostics.event.notification.critical.v1")
    );
    assert_eq!(incident.correlation_id, incident.message_id);
    assert!(incident.causation_id.is_none());
    let mut details = shortage();
    details.code = "example-tasks.review".into();
    details.category = Category::Task;
    let task = task_binding
        .prepare(
            details,
            timestamp,
            version,
            Correlation::CausedBy {
                correlation_id: incident.correlation_id,
                message_id: incident.message_id,
            },
        )
        .unwrap();
    assert_eq!(task.correlation_id, incident.correlation_id);
    assert_eq!(task.causation_id, Some(incident.message_id));
    assert_ne!(task.message_id, incident.message_id);
    for bad_scope in [
        Scope {
            tenant: Uuid::nil(),
            ..IDENTITY
        },
        Scope {
            organization: Uuid::nil(),
            ..IDENTITY
        },
        Scope {
            actor: Uuid::nil(),
            ..IDENTITY
        },
    ] {
        assert_eq!(
            Binding::<Inventory>::new(bad_scope).err(),
            Some(Error::InvalidBinding)
        );
    }
    let oversized = vec![b'x'; 7169];
    assert_eq!(
        task_binding
            .decode(task_binding.subject(), &HeaderMap::new(), &oversized)
            .err(),
        Some(Error::BodyTooLarge)
    );
}

#[tokio::test]
#[ignore = "requires tests/integration/notifications.sh"]
async fn scoped_publish_redelivery_replay_and_safe_rejection() {
    let binding = Binding::<Inventory>::new(IDENTITY).unwrap();
    let foreign = Binding::<Inventory>::new(Scope {
        organization: FOREIGN,
        ..IDENTITY
    })
    .unwrap();
    let admin = fixture_role("fixture-admin", "NOTIFICATION_TEST_ADMIN_PASSWORD")
        .await
        .unwrap();
    let publisher = fixture_role("fixture-publisher", "NOTIFICATION_TEST_PUBLISHER_PASSWORD")
        .await
        .unwrap();
    let reader = fixture_role("fixture-reader", "NOTIFICATION_TEST_READER_PASSWORD")
        .await
        .unwrap();
    let prepare = |binding: &Binding<Inventory>| {
        binding
            .prepare(
                shortage(),
                OffsetDateTime::UNIX_EPOCH,
                Version::new(0, 1, 0),
                Correlation::Root,
            )
            .unwrap()
    };
    let pending = prepare(&binding);
    // Missing stream leaves publication unconfirmed. Keep the same stored envelope for retry.
    assert_eq!(
        binding.publish(&publisher, &pending).await.err(),
        Some(Error::UnconfirmedPublication)
    );
    let mut stream = provision(&admin, binding.subject()).await.unwrap();
    let mut receiver = bind_reader(&reader).await.unwrap();
    assert_eq!(
        binding.publish(&reader, &pending).await.err(),
        Some(Error::UnconfirmedPublication)
    );
    assert_eq!(
        binding.publish(&publisher, &prepare(&foreign)).await.err(),
        Some(Error::ScopeDenied)
    );
    assert_eq!(stream.info().await.unwrap().state.messages, 0);

    let first = binding.publish(&publisher, &pending).await.unwrap();
    assert!(!first.duplicate);
    let retry = binding.publish(&publisher, &pending).await.unwrap();
    assert!(retry.duplicate);
    assert_eq!(retry.sequence, first.sequence);

    let stored = stream.get_raw_message(first.sequence).await.unwrap();
    assert_eq!(
        foreign.replay(&publisher, &stored).await.err(),
        Some(Error::ScopeDenied)
    );
    let replay = binding.replay(&publisher, &stored).await.unwrap();
    assert!(!replay.duplicate);
    let repeated_replay = binding.replay(&publisher, &stored).await.unwrap();
    assert!(repeated_replay.duplicate);
    assert_eq!(repeated_replay.sequence, replay.sequence);
    let replayed = stream.get_raw_message(replay.sequence).await.unwrap();
    assert_eq!(replayed.payload, stored.payload);
    assert_eq!(
        replayed.headers.get("Nats-Msg-Id").unwrap().as_str(),
        format!("replay-{}-{}", first.sequence, pending.message_id)
    );
    let second_id = prepare(&binding);
    let second = binding.publish(&publisher, &second_id).await.unwrap();
    assert_ne!(second_id.message_id, pending.message_id);
    assert!(!second.duplicate);

    // These synthetic records emulate a malformed or misrouted publication that
    // already got past the broker. The reader must still reject it before any effect.
    let foreign_sequence = inject(&admin, &stored, |body, headers| {
        body["organizationId"] = json!(FOREIGN);
        headers.insert("Erp4us-Organization-Id", FOREIGN.to_string());
    })
    .await;
    let redaction_sequence = inject(&admin, &stored, |body, _| {
        body["payload"]["parameters"][0]["value"] = json!(CANARY);
    })
    .await;

    let mut effects = BTreeMap::new();
    for (sequence, delivery, id, ack) in [
        (first.sequence, 1, pending.message_id, false),
        (first.sequence, 2, pending.message_id, true),
        (replay.sequence, 1, pending.message_id, true),
        (second.sequence, 1, second_id.message_id, true),
    ] {
        let message = pull(&receiver)
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap();
        let info = message.info().unwrap();
        assert_eq!((info.stream_sequence, info.delivered), (sequence, delivery));
        let accepted = binding
            .decode(
                message.subject.as_str(),
                message.headers.as_ref().unwrap(),
                &message.payload,
            )
            .unwrap();
        assert_eq!(accepted.message_id, id);
        apply_once(&mut effects, &accepted);
        // Simulate a lost ACK after the first effect commit.
        if ack {
            message.double_ack().await.unwrap();
        }
    }

    let mut quarantine = Vec::new();
    for (sequence, reason) in [
        (foreign_sequence, Error::ScopeDenied),
        (redaction_sequence, Error::InvalidWire),
    ] {
        let message = pull(&receiver)
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(message.info().unwrap().stream_sequence, sequence);
        let denied = binding
            .decode(
                message.subject.as_str(),
                message.headers.as_ref().unwrap(),
                &message.payload,
            )
            .err()
            .unwrap();
        assert_eq!(denied, reason);
        assert_redacted(&denied);
        // Fixture quarantine retains no body, headers, or address.
        quarantine.push((sequence, denied));
        message.double_ack_with(AckKind::Term).await.unwrap();
    }
    assert_eq!(quarantine.len(), 2);
    assert_eq!(effects.len(), 1);
    let info = receiver.info().await.unwrap();
    assert_eq!((info.num_ack_pending, info.num_pending), (0, 0));
}

fn apply_once(effects: &mut BTreeMap<Uuid, Value>, accepted: &Envelope<Notification<Inventory>>) {
    // The test has one fixed (tenant, organization, source, code). Real consumers
    // include those dimensions in their logical key and use a durable transaction.
    let payload = serde_json::to_value(accepted.payload.details()).unwrap();
    let recorded = effects
        .entry(accepted.payload.details().deduplication_key)
        .or_insert_with(|| payload.clone());
    assert_eq!(
        *recorded, payload,
        "logical key repeated with different content"
    );
}

async fn inject(
    admin: &JetStream,
    original: &StreamMessage,
    mutate: impl FnOnce(&mut Value, &mut HeaderMap),
) -> u64 {
    let mut body: Value = serde_json::from_slice(&original.payload).unwrap();
    let mut headers = original.headers.clone();
    let id = Uuid::new_v4();
    body["messageId"] = json!(id);
    body["correlationId"] = json!(id);
    for name in ["Erp4us-Message-Id", "Erp4us-Correlation-Id", "Nats-Msg-Id"] {
        headers.insert(name, id.to_string());
    }
    mutate(&mut body, &mut headers);
    admin
        .operations()
        .publish_with_headers(
            original.subject.clone(),
            headers,
            serde_json::to_vec(&body).unwrap().into(),
        )
        .await
        .unwrap()
        .await
        .unwrap()
        .sequence
}

fn assert_redacted(error: &Error) {
    assert!(!format!("{error} {error:?}").contains(CANARY));
    assert!(std::error::Error::source(error).is_none());
}
