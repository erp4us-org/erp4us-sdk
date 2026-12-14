use erp4us_diagnostics::{
    ApplicationHealth, ApplicationService, HeartbeatState, LogLimit, LogRecord, LogReport,
    ManufacturingCode, Readiness, RuntimeReport, RuntimeServices, RuntimeState, ServiceState,
};
use serde_json::{Value, json};

const FIXTURE: &str = include_str!("../../../contracts/examples/platform-observation.json");
const OBSERVED: u64 = 1_800_000_000_000;

#[test]
fn health_preserves_missing_counters_and_stale_heartbeat() {
    let fixture: Value = serde_json::from_str(FIXTURE).unwrap();
    let mut body = fixture["health"].clone();
    let report: ApplicationHealth = serde_json::from_value(body.clone()).unwrap();
    assert!(report.application_checks.iter().any(|check| {
        check.service == ApplicationService::Manufacturing
            && check.readiness == Readiness::Unreachable
    }));
    assert!(report.jetstream.stream.is_none());
    assert!(report.jetstream.consumer.is_none());
    let pipeline = report.jetstream.pipeline_consumers.unwrap();
    assert!(pipeline.inventory_sales.is_none() && pipeline.procurement_material_plans.is_none());
    assert_eq!(
        report.article_relay_heartbeat.unwrap().state,
        HeartbeatState::Stale
    );
    body["article_relay_heartbeat"]["interval_seconds"] = json!(3601);
    assert!(serde_json::from_value::<ApplicationHealth>(body.clone()).is_err());
    body.as_object_mut()
        .unwrap()
        .remove("article_relay_heartbeat");
    body["jetstream"]
        .as_object_mut()
        .unwrap()
        .remove("pipeline_consumers");
    body["jetstream"]["stream"] = json!({"messages": 0, "bytes": 0});
    let legacy: ApplicationHealth = serde_json::from_value(body.clone()).unwrap();
    assert_eq!(legacy.jetstream.stream.unwrap().messages, 0);
    assert!(legacy.jetstream.pipeline_consumers.is_none());
    assert!(legacy.article_relay_heartbeat.is_none());
    body["jetstream"]
        .as_object_mut()
        .unwrap()
        .remove("consumer");
    assert!(serde_json::from_value::<ApplicationHealth>(body).is_err());
}

#[test]
fn runtime_never_substitutes_probe_or_unknown_state_for_a_fresh_scan() {
    let fixture: Value = serde_json::from_str(FIXTURE).unwrap();
    let reports = fixture["runtime"].as_array().unwrap();
    assert!(serde_json::from_value::<RuntimeReport>(fixture["health"].clone()).is_err());

    let fresh: RuntimeReport = serde_json::from_value(reports[0].clone()).unwrap();
    let window = fresh.window().unwrap();
    assert!(!window.contains(OBSERVED - 1));
    assert!(window.contains(OBSERVED));
    assert!(!window.contains(OBSERVED + 30_000));
    assert!(matches!(
        fresh.state_at(OBSERVED - 1),
        RuntimeState::Stale {
            observed_at_unix_ms: OBSERVED
        }
    ));
    assert!(matches!(
        fresh.state_at(OBSERVED),
        RuntimeState::Fresh { .. }
    ));
    assert!(matches!(
        fresh.state_at(OBSERVED + 29_999),
        RuntimeState::Fresh {
            observed_at_unix_ms: OBSERVED,
            services: RuntimeServices {
                master_data: ServiceState::PresentRunning,
                manufacturing: ServiceState::PresentExited,
                article_relay: ServiceState::Absent,
            },
            ..
        }
    ));
    let stale: RuntimeReport = serde_json::from_value(reports[1].clone()).unwrap();
    assert!(stale.window().is_none());
    for report in [fresh, stale] {
        assert!(matches!(
            report.state_at(OBSERVED + 30_000),
            RuntimeState::Stale {
                observed_at_unix_ms: OBSERVED
            }
        ));
    }
    let unavailable: RuntimeReport = serde_json::from_value(reports[2].clone()).unwrap();
    assert!(unavailable.window().is_none());
    assert!(matches!(
        unavailable.state_at(OBSERVED),
        RuntimeState::Unavailable
    ));

    let mut unknown = reports[0].clone();
    unknown["services"]["manufacturing"] = json!("paused");
    assert!(serde_json::from_value::<RuntimeReport>(unknown).is_err());
    let mut late = reports[0].clone();
    late["expires_at_unix_ms"] = json!(OBSERVED + 30_001);
    assert!(serde_json::from_value::<RuntimeReport>(late).is_err());
    for body in &reports[1..] {
        let mut misleading = body.clone();
        misleading["services"] = reports[0]["services"].clone();
        assert!(serde_json::from_value::<RuntimeReport>(misleading).is_err());
    }
}

#[test]
fn logs_accept_only_bounded_projected_records() {
    let fixture: Value = serde_json::from_str(FIXTURE).unwrap();
    let reports = fixture["logs"].as_array().unwrap();
    let LogReport::Available { page } = serde_json::from_value(reports[0].clone()).unwrap() else {
        panic!("available page expected");
    };
    assert!(page.gap_before && page.before_cursor.is_none());
    assert!(matches!(
        page.records[0],
        LogRecord::Manufacturing {
            code: ManufacturingCode::ManufacturingListening,
            ..
        }
    ));
    assert!(matches!(
        serde_json::from_value(reports[1].clone()).unwrap(),
        LogReport::Unavailable { .. }
    ));
    assert!(LogLimit::new(0).is_none());
    assert!(LogLimit::new(101).is_none());
    assert_eq!(LogLimit::new(100), Some(LogLimit::MAX));

    for field in ["raw_message", "access_token"] {
        let mut leaked = reports[0].clone();
        leaked["page"]["records"][0][field] = json!("synthetic-leak-canary");
        assert!(serde_json::from_value::<LogReport>(leaked).is_err());
    }
    let mut wrong_code = reports[0].clone();
    wrong_code["page"]["records"][0]["code"] = json!("relay_connected");
    assert!(serde_json::from_value::<LogReport>(wrong_code).is_err());
    let mut wrong_severity = reports[0].clone();
    wrong_severity["page"]["records"][0]["severity"] = json!("warning");
    assert!(serde_json::from_value::<LogReport>(wrong_severity).is_err());
    let mut bad_cursor = reports[0].clone();
    bad_cursor["page"]["after_cursor"] = json!("invalid+cursor");
    assert!(serde_json::from_value::<LogReport>(bad_cursor).is_err());
    let mut too_many = reports[0].clone();
    too_many["page"]["records"] = json!(vec![reports[0]["page"]["records"][0].clone(); 101]);
    assert!(serde_json::from_value::<LogReport>(too_many).is_err());
}
