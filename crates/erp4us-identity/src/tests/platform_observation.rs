use super::{ACTOR, TEST_KEY, auth_with, headers};
use crate::{Denial, Grant, ORGANIZATION_HEADER, Principal, TENANT_HEADER};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use uuid::Uuid;

const FIXTURE: &str = include_str!("../../../../contracts/examples/platform-observation.json");

#[derive(Deserialize)]
struct HealthReport {
    application_checks: Vec<ApplicationCheck>,
    article_relay_heartbeat: Heartbeat,
}

#[derive(Deserialize)]
struct ApplicationCheck {
    service: String,
    readiness: Readiness,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Readiness {
    Ready,
    Unready,
    Unreachable,
}

#[derive(Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum Heartbeat {
    Waiting,
    Fresh,
    Stale,
    Disabled,
    Unavailable,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
enum RuntimeReport {
    Fresh {
        observed_at_unix_ms: u64,
        expires_at_unix_ms: u64,
        services: Services,
    },
    Stale {
        observed_at_unix_ms: u64,
        expires_at_unix_ms: (),
        services: (),
    },
    Unavailable {
        observed_at_unix_ms: (),
        expires_at_unix_ms: (),
        services: (),
    },
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct Services {
    master_data: RuntimeState,
    manufacturing: RuntimeState,
    article_relay: RuntimeState,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum RuntimeState {
    PresentRunning,
    PresentExited,
    Absent,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
enum LogReport {
    Available { page: LogPage },
    Unavailable { page: () },
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct LogPage {
    records: Vec<LogRecord>,
    before_cursor: Option<String>,
    after_cursor: String,
    gap_before: bool,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct LogRecord {
    observed_at_unix_ms: u64,
    service: String,
    severity: String,
    code: String,
}

#[test]
fn runtime_never_substitutes_probe_or_unknown_state_for_a_fresh_scan() {
    let fixture: Value = serde_json::from_str(FIXTURE).unwrap();
    let reports = fixture["runtime"].as_array().unwrap();
    let health: HealthReport = serde_json::from_value(fixture["health"].clone()).unwrap();
    assert!(health.application_checks.iter().any(|check| {
        check.service == "manufacturing" && matches!(check.readiness, Readiness::Unreachable)
    }));
    assert!(matches!(health.article_relay_heartbeat, Heartbeat::Stale));
    assert!(serde_json::from_value::<RuntimeReport>(fixture["health"].clone()).is_err());

    for body in reports {
        let report: RuntimeReport = serde_json::from_value(body.clone()).unwrap();
        assert_eq!(&serde_json::to_value(report).unwrap(), body);
    }
    let fresh: RuntimeReport = serde_json::from_value(reports[0].clone()).unwrap();
    assert!(matches!(
        fresh,
        RuntimeReport::Fresh {
            observed_at_unix_ms,
            expires_at_unix_ms,
            services: Services {
                master_data: RuntimeState::PresentRunning,
                manufacturing: RuntimeState::PresentExited,
                article_relay: RuntimeState::Absent,
            },
        } if expires_at_unix_ms.checked_sub(observed_at_unix_ms) == Some(30_000)
    ));

    let mut unknown = reports[0].clone();
    unknown["services"]["manufacturing"] = json!("paused");
    assert!(serde_json::from_value::<RuntimeReport>(unknown).is_err());
    for body in &reports[1..] {
        let mut misleading = body.clone();
        misleading["services"] = reports[0]["services"].clone();
        assert!(serde_json::from_value::<RuntimeReport>(misleading).is_err());
    }
}

fn bounded_log_report(bytes: &[u8], limit: usize) -> Option<LogReport> {
    if bytes.len() > 64 * 1024 {
        return None;
    }
    let report = serde_json::from_slice(bytes).ok()?;
    if let LogReport::Available { page } = &report
        && (page.records.len() > limit.min(100)
            || !page.records.iter().all(|record| {
                matches!(
                    (
                        record.service.as_str(),
                        record.severity.as_str(),
                        record.code.as_str()
                    ),
                    ("manufacturing", "info", "manufacturing_listening")
                        | ("manufacturing", "error", "plan_read_unavailable")
                        | ("article-relay", "info", "relay_connected")
                        | ("article-relay", "warning", "relay_delivery_delayed")
                )
            }))
    {
        return None;
    }
    Some(report)
}

#[test]
fn log_reader_accepts_only_bounded_projected_records() {
    let fixture: Value = serde_json::from_str(FIXTURE).unwrap();
    let reports = fixture["logs"].as_array().unwrap();
    for body in reports {
        let bytes = serde_json::to_vec(body).unwrap();
        let report = bounded_log_report(&bytes, 2).unwrap();
        assert_eq!(&serde_json::to_value(report).unwrap(), body);
    }
    let bytes = serde_json::to_vec(&reports[0]).unwrap();
    assert!(bounded_log_report(&bytes, 1).is_none());
    let mut oversized = bytes;
    oversized.resize(64 * 1024 + 1, b' ');
    assert!(bounded_log_report(&oversized, 100).is_none());

    for field in ["raw_message", "access_token"] {
        let mut leaked = reports[0].clone();
        leaked["page"]["records"][0][field] = json!("synthetic-leak-canary");
        assert!(bounded_log_report(&serde_json::to_vec(&leaked).unwrap(), 2).is_none());
    }
    let mut too_many = reports[0].clone();
    too_many["page"]["records"] = json!(vec![reports[0]["page"]["records"][0].clone(); 101]);
    assert!(bounded_log_report(&serde_json::to_vec(&too_many).unwrap(), 100).is_none());
}

#[test]
fn tenant_admin_and_platform_readers_have_independent_grants() {
    let fixture: Value = serde_json::from_str(FIXTURE).unwrap();
    let permissions = fixture["permissions"].as_object().unwrap();
    assert_eq!(permissions.len(), 3);
    let permissions: Vec<_> = permissions
        .values()
        .map(|value| value.as_str().unwrap())
        .collect();
    let tenant = Uuid::from_u128(1);
    let organization = Uuid::from_u128(2);
    let mut tenant_permissions = vec!["tenant.admin".into()];
    tenant_permissions.extend(
        permissions
            .iter()
            .map(|permission| (*permission).to_owned()),
    );
    let mut principals = HashMap::from([(
        "tenant-admin".into(),
        Principal {
            actor_id: Uuid::from_u128(43),
            grants: vec![Grant {
                tenant_id: tenant,
                organization_id: organization,
                permissions: tenant_permissions,
            }],
            platform_permissions: vec![],
        },
    )]);
    for permission in &permissions {
        principals.insert(
            (*permission).into(),
            Principal {
                actor_id: ACTOR,
                grants: vec![],
                platform_permissions: vec![(*permission).into()],
            },
        );
    }
    let auth = auth_with(principals);
    let mut admin = headers("tenant-admin", TEST_KEY);
    admin.insert(TENANT_HEADER, tenant.to_string().parse().unwrap());
    admin.insert(
        ORGANIZATION_HEADER,
        organization.to_string().parse().unwrap(),
    );
    assert!(auth.authorize(&admin, "tenant.admin").is_ok());
    for header in [TENANT_HEADER, ORGANIZATION_HEADER] {
        let mut foreign = admin.clone();
        foreign.insert(header, Uuid::from_u128(3).to_string().parse().unwrap());
        assert!(matches!(
            auth.authorize(&foreign, "tenant.admin"),
            Err(Denial::Forbidden)
        ));
    }
    for permission in &permissions {
        assert!(matches!(
            auth.authorize_platform(&admin, permission),
            Err(Denial::Forbidden)
        ));
        let reader = headers(permission, TEST_KEY);
        let mut scoped_reader = reader.clone();
        scoped_reader.insert(TENANT_HEADER, admin[TENANT_HEADER].clone());
        scoped_reader.insert(ORGANIZATION_HEADER, admin[ORGANIZATION_HEADER].clone());
        assert!(matches!(
            auth.authorize(&scoped_reader, "tenant.admin"),
            Err(Denial::Forbidden)
        ));
        for requested in &permissions {
            match auth.platform_actor(&reader, requested) {
                Ok(actor) => {
                    assert_eq!(permission, requested);
                    assert_eq!(actor, ACTOR);
                }
                Err(Denial::Forbidden) => assert_ne!(permission, requested),
                Err(_) => panic!("synthetic reader must authenticate"),
            }
        }
    }
}
