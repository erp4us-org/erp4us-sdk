use erp4us_diagnostics::configured::{
    CatalogId, Gap, LogReport, LogState, Measurement, ReplicaObservation, RuntimeReport,
    RuntimeState, VersionsState,
};
use serde_json::{Value, json};

const OBSERVED: u64 = 1_800_000_000_000;
const EXPIRES: u64 = OBSERVED + 30_000;

fn runtime() -> Value {
    // Backend #619's runningReplica example.
    json!({
        "state": "fresh", "observed_at_unix_ms": OBSERVED, "expires_at_unix_ms": EXPIRES,
        "services": [
            {"id": "mongo", "state": "unsupported", "instances": []},
            {"id": "worker", "state": "present", "instances": [{
                "replica": 1, "state": "running", "observed_at_unix_ms": OBSERVED + 100,
                "started_at_unix_ms": OBSERVED - 59_900, "uptime_ms": 60_000,
                "restart_count": {"state": "available", "value": 0},
                "configured_image": "example.invalid/worker:0.1.0", "configured_image_tag": "0.1.0",
                "image_config_digest": format!("sha256:{}", "a".repeat(64)),
                "metrics_at_unix_ms": OBSERVED + 1_100, "cpu_percent": {"state": "available", "value": 0.0},
                "memory_bytes": {"state": "available", "value": 10_485_760},
                "memory_limit_bytes": {"state": "available", "value": 268_435_456},
                "writable_layer_bytes": {"state": "unsupported", "value": null},
                "volume_mount_count": 1, "volume_used_bytes": {"state": "unsupported", "value": null}
            }]}
        ],
        "versions": {"state": "not_configured"}
    })
}

fn logs() -> Value {
    // Backend #619's enrolledWorker example.
    json!({
        "id": "worker", "state": "available", "expires_at_unix_ms": EXPIRES,
        "gap": "observer_started", "started_at_unix_ms": OBSERVED - 6_000, "through_unix_ms": OBSERVED,
        "page": {
            "before_cursor": null, "after_cursor": "opaque_example_cursor", "gap_before": true,
            "records": [{
                "observed_at_unix_ms": OBSERVED - 2_000, "replica": 1, "severity": "info",
                "code": "job_ready", "correlation_id": "4e80d550-66c3-46cf-a3af-befa04b7dc40"
            }]
        }
    })
}

#[test]
fn configured_replica_evidence_expires_and_preserves_measured_zero() {
    let report: RuntimeReport = serde_json::from_value(runtime()).unwrap();
    let RuntimeState::Fresh { window, services } = report.state_at(OBSERVED + 1_100) else {
        panic!("expected configured replicas");
    };
    let ReplicaObservation::Observed(replica) = &services[1].instances[0] else {
        panic!("expected replica measurements");
    };
    assert_eq!(window.expires_at_unix_ms(), EXPIRES);
    assert_eq!(replica.cpu_percent, Measurement::Available { value: 0.0 });
    assert_eq!(
        replica.writable_layer_bytes,
        Measurement::Unsupported { value: () }
    );
    assert!(matches!(report.state_at(EXPIRES), RuntimeState::Stale(_)));
    assert!(matches!(
        report.versions_at(OBSERVED),
        VersionsState::NotConfigured
    ));
}

#[test]
fn configured_inventory_rejects_mixed_states_and_invalid_replica_data() {
    for (pointer, value) in [
        ("/state", json!("stale")),
        ("/expires_at_unix_ms", json!(EXPIRES + 1)),
        ("/services/0/id", json!("worker")),
        ("/services/1/state", json!("absent")),
        ("/services/1/instances/0/replica", json!(0)),
        ("/services/1/instances/0/state", json!("unavailable")),
        ("/services/1/instances/0/uptime_ms", json!(0)),
        (
            "/services/1/instances/0/memory_bytes/value",
            json!(9_007_199_254_740_992_u64),
        ),
        ("/services/1/instances/0/cpu_percent/value", json!(null)),
        ("/services/1/instances/0/volume_used_bytes/value", json!(0)),
        (
            "/services/1/instances/0/image_config_digest",
            json!("sha256:invalid"),
        ),
    ] {
        let mut body = runtime();
        *body.pointer_mut(pointer).unwrap() = value;
        assert!(
            serde_json::from_value::<RuntimeReport>(body).is_err(),
            "{pointer}"
        );
    }

    // 128 replicas is the aggregate limit, not a per-service allowance.
    let mut body = runtime();
    let instances: Vec<_> = (1..=128)
        .map(|replica| json!({"replica": replica, "state": "unavailable"}))
        .collect();
    body["services"][1]["instances"] = json!(instances);
    assert!(serde_json::from_value::<RuntimeReport>(body.clone()).is_ok());
    body["services"][0]["state"] = json!("present");
    body["services"][0]["instances"] = json!([{"replica": 1, "state": "unavailable"}]);
    assert!(serde_json::from_value::<RuntimeReport>(body).is_err());
}

#[test]
fn configured_pages_require_a_valid_window_and_projected_events() {
    let report: LogReport = serde_json::from_value(logs()).unwrap();
    let LogState::Available { window, page } = report.state_at(OBSERVED) else {
        panic!("expected configured event page");
    };
    assert_eq!(report.id().as_str(), "worker");
    assert_eq!(window.gap, Gap::ObserverStarted);
    assert_eq!(window.through_unix_ms, OBSERVED);
    assert!(page.gap_before);
    assert!(matches!(report.state_at(EXPIRES), LogState::Stale));
    for (pointer, value) in [
        ("/state", json!("pending")),
        ("/gap", json!(null)),
        ("/page/after_cursor", json!("limit=101")),
        ("/page/records/0/observed_at_unix_ms", json!(OBSERVED)),
        ("/page/records/0/code", json!("raw event text")),
        (
            "/page/records/0/correlation_id",
            json!("4e80d550-66c3-46cf-03af-befa04b7dc40"),
        ),
    ] {
        let mut body = logs();
        *body.pointer_mut(pointer).unwrap() = value;
        assert!(
            serde_json::from_value::<LogReport>(body).is_err(),
            "{pointer}"
        );
    }
    let mut body = logs();
    body["page"]["records"][0]["message"] = json!("private_canary");
    assert!(serde_json::from_value::<LogReport>(body).is_err());
    let mut body = logs();
    body["page"]["records"] = json!(vec![body["page"]["records"][0].clone(); 101]);
    assert!(serde_json::from_value::<LogReport>(body).is_err());
    assert!(CatalogId::try_from("worker&source=foreign".to_owned()).is_err());
}
