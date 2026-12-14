use erp4us_diagnostics::{
    NatsConsumerName, NatsObserverConnection, NatsReachability, NatsReport, NatsStorage,
    NatsStreamName, NatsSubjectFilter, Readiness, Unobserved,
};
use serde_json::{Value, json};
use std::time::Duration;

const OBSERVED: u64 = 1_797_237_000_000;
const EXPIRES: u64 = OBSERVED + 10_000;

// Example from Backend #612's diagnostics-nats.md, including independent nulls.
fn reachable() -> Value {
    json!({
        "observed_at_unix_ms": OBSERVED,
        "expires_at_unix_ms": EXPIRES,
        "server": {
            "state": "reachable",
            "observer_connection": "connected",
            "observer_successful_connections": 1
        },
        "jetstream": {
            "readiness": "ready",
            "account_storage": { "memory_bytes": 0, "file_bytes": 8960 },
            "stream": {
                "name": "ERP4US_BUSINESS_EVENTS_V1",
                "metrics": {
                    "messages": 24, "bytes": 8960, "storage": "file", "max_bytes": 33554432,
                    "subject_filter": "v1.business.*.*.event.*.*.*", "other_subject_filters": false
                }
            },
            "consumers": [
                { "name": "article-receipts", "metrics": {
                    "pending": 5, "ack_pending": 1, "redelivered": 1,
                    "delivered_consumer_sequence": 20, "ack_floor_consumer_sequence": 18
                } },
                { "name": "inventory-sales-v1", "metrics": null },
                { "name": "procurement-material-plans-v1", "metrics": null }
            ]
        },
        "unobserved": {
            "connections": "unavailable", "traffic_rates": "unavailable",
            "quarantine": "unavailable", "correlation_history": "unavailable"
        }
    })
}

#[test]
fn owner_example_preserves_partial_measurements_and_explicitly_unobserved_signals() {
    let report: NatsReport = serde_json::from_value(reachable()).unwrap();
    assert_eq!(report.window().observed_at_unix_ms(), OBSERVED);
    assert_eq!(report.window().expires_at_unix_ms(), EXPIRES);
    let snapshot = report.snapshot_at(OBSERVED).unwrap();
    assert_eq!(snapshot.server.state, NatsReachability::Reachable);
    assert_eq!(
        snapshot.server.observer_connection,
        NatsObserverConnection::Connected
    );
    assert_eq!(snapshot.server.observer_successful_connections, 1);
    assert_eq!(snapshot.jetstream.readiness, Readiness::Ready);
    let account = snapshot.jetstream.account_storage.as_ref().unwrap();
    assert_eq!((account.memory_bytes, account.file_bytes), (0, 8960));
    let stream = &snapshot.jetstream.stream;
    assert_eq!(stream.name, NatsStreamName::BusinessEventsV1);
    let metrics = stream.metrics.as_ref().unwrap();
    assert_eq!((metrics.messages, metrics.bytes), (24, 8960));
    assert_eq!(metrics.storage, NatsStorage::File);
    assert_eq!(metrics.max_bytes.unwrap().get(), 33_554_432);
    assert_eq!(
        metrics.subject_filter,
        Some(NatsSubjectFilter::BusinessEventsV1)
    );
    let [receipts, sales, plans] = &snapshot.jetstream.consumers;
    assert_eq!(receipts.name, NatsConsumerName::ArticleReceipts);
    let counters = receipts.metrics.as_ref().unwrap();
    assert_eq!(
        (counters.pending, counters.ack_pending, counters.redelivered),
        (5, 1, 1)
    );
    assert_eq!(
        (
            counters.delivered_consumer_sequence,
            counters.ack_floor_consumer_sequence
        ),
        (20, 18)
    );
    assert!(sales.metrics.is_none() && plans.metrics.is_none());
    assert_eq!(snapshot.unobserved.connections, Unobserved::Unavailable);
    assert_eq!(snapshot.unobserved.traffic_rates, Unobserved::Unavailable);
    assert_eq!(snapshot.unobserved.quarantine, Unobserved::Unavailable);
    assert_eq!(
        snapshot.unobserved.correlation_history,
        Unobserved::Unavailable
    );
}

#[test]
fn freshness_excludes_future_and_expired_wall_time_and_honors_monotonic_age() {
    let report: NatsReport = serde_json::from_value(reachable()).unwrap();
    assert!(report.snapshot_at(OBSERVED - 1).is_none());
    assert!(report.snapshot_at(OBSERVED).is_some());
    assert!(report.snapshot_at(EXPIRES - 1).is_some());
    assert!(report.snapshot_at(EXPIRES).is_none());
    assert!(
        report
            .snapshot_after(Duration::from_millis(9_999))
            .is_some()
    );
    assert!(report.snapshot_after(Duration::from_secs(10)).is_none());
    assert!(report.snapshot_after(Duration::MAX).is_none());
}

#[test]
fn rejects_invalid_windows_resources_and_measurements() {
    for (field, invalid) in [
        ("/expires_at_unix_ms", json!(EXPIRES - 1)),
        ("/expires_at_unix_ms", json!(EXPIRES + 1)),
        ("/expires_at_unix_ms", json!(OBSERVED - 1)),
        ("/jetstream/stream/name", json!("other-stream")),
        (
            "/jetstream/stream/metrics/subject_filter",
            json!("foreign.subject"),
        ),
        ("/jetstream/stream/metrics/max_bytes", json!(0)),
        ("/jetstream/consumers/1/name", json!("article-receipts")),
        ("/jetstream/consumers", json!([])),
        ("/unobserved/connections", json!("estimated")),
    ] {
        let mut body = reachable();
        *body.pointer_mut(field).unwrap() = invalid;
        assert!(
            serde_json::from_value::<NatsReport>(body).is_err(),
            "{field}"
        );
    }

    for (object, field) in [
        ("/jetstream", "account_storage"),
        ("/jetstream/stream", "metrics"),
        ("/jetstream/stream/metrics", "max_bytes"),
        ("/jetstream/stream/metrics", "subject_filter"),
        ("/jetstream/consumers/1", "metrics"),
        ("/unobserved", "connections"),
    ] {
        let mut body = reachable();
        body.pointer_mut(object)
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove(field);
        assert!(
            serde_json::from_value::<NatsReport>(body).is_err(),
            "{object}/{field}"
        );
    }

    let mut body = reachable();
    body["jetstream"]["stream"]["metrics"]["raw_subjects"] = json!(["synthetic.hidden"]);
    assert!(serde_json::from_value::<NatsReport>(body).is_err());
}
