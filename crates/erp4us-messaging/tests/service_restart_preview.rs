//! Test-only independent reader for Diagnostics' restricted restart exchanges.

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use uuid::Uuid;

const FIXTURE: &str = include_str!("../../../contracts/examples/service-restart-preview.json");

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Target {
    deployment_id: Uuid,
    service_id: Service,
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Service {
    Manufacturing,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Preview {
    preview_id: Uuid,
    target: Target,
    snapshot: Snapshot,
    expires_at_unix_ms: u64,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    revision: Uuid,
    state: RuntimeState,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum RuntimeState {
    Running,
    Exited,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Confirmation {
    preview_id: Uuid,
    target: Target,
    confirm_restart: ExplicitConfirmation,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(try_from = "bool", into = "bool")]
struct ExplicitConfirmation;

impl TryFrom<bool> for ExplicitConfirmation {
    type Error = &'static str;

    fn try_from(value: bool) -> Result<Self, Self::Error> {
        value
            .then_some(Self)
            .ok_or("explicit confirmation required")
    }
}

impl From<ExplicitConfirmation> for bool {
    fn from(_: ExplicitConfirmation) -> Self {
        true
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
enum Progress {
    Restarted { reason: RestartVerified },
    RecoveryRequired { reason: RecoveryRequired },
    NotStarted { reason: NotStarted },
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum RestartVerified {
    RestartVerified,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum RecoveryRequired {
    RecoveryRequired,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum NotStarted {
    InvalidRequest,
    ConfirmationRequired,
    TargetDenied,
    PreviewGone,
    StateChanged,
    HostUnavailable,
    OwnerUnavailable,
}

fn round_trip<T: DeserializeOwned + Serialize>(body: &Value) -> T {
    let decoded = serde_json::from_value::<T>(body.clone()).unwrap();
    assert_eq!(serde_json::to_value(&decoded).unwrap(), *body);
    decoded
}

#[test]
fn confirmation_carries_only_the_original_preview_id_and_exact_target() {
    let fixture: Value = serde_json::from_str(FIXTURE).unwrap();
    let target: Target = round_trip(&fixture["target"]);
    let preview: Preview = round_trip(&fixture["preview"]);
    assert_eq!(preview.target, target);
    let confirmation = Confirmation {
        preview_id: preview.preview_id,
        target: preview.target,
        confirm_restart: ExplicitConfirmation,
    };
    assert_eq!(
        serde_json::to_value(confirmation).unwrap(),
        fixture["confirmation"]
    );
    round_trip::<Confirmation>(&fixture["confirmation"]);

    let mut invalid = fixture["confirmation"].clone();
    invalid["confirm_restart"] = json!(false);
    assert!(serde_json::from_value::<Confirmation>(invalid.clone()).is_err());
    invalid.as_object_mut().unwrap().remove("confirm_restart");
    assert!(serde_json::from_value::<Confirmation>(invalid).is_err());
    for (field, value) in [
        ("actor_id", json!(preview.preview_id)),
        ("snapshot", fixture["preview"]["snapshot"].clone()),
    ] {
        let mut invalid = fixture["confirmation"].clone();
        invalid[field] = value;
        assert!(serde_json::from_value::<Confirmation>(invalid).is_err());
    }
}

#[test]
fn preview_state_and_scope_are_bounded() {
    let fixture: Value = serde_json::from_str(FIXTURE).unwrap();
    let mut preview = fixture["preview"].clone();
    preview["snapshot"]["state"] = json!("exited");
    round_trip::<Preview>(&preview);
    preview["snapshot"]["state"] = json!("unknown");
    assert!(serde_json::from_value::<Preview>(preview).is_err());

    let mut target = fixture["target"].clone();
    target["service_id"] = json!("inventory");
    assert!(serde_json::from_value::<Target>(target).is_err());
    for selector in ["tenant_id", "organization_id"] {
        let mut target = fixture["target"].clone();
        target[selector] = target["deployment_id"].clone();
        assert!(serde_json::from_value::<Target>(target).is_err());
    }
}

#[test]
fn terminal_outcomes_distinguish_denial_stale_and_uncertain_results() {
    let fixture: Value = serde_json::from_str(FIXTURE).unwrap();
    let outcomes = &fixture["outcomes"];
    for (name, exchange) in outcomes.as_object().unwrap() {
        let body = &exchange["body"];
        let status = match name.as_str() {
            "unauthenticated" => {
                assert!(body.is_null());
                401
            }
            "permission_denied" => {
                assert!(body.is_null());
                403
            }
            _ => match round_trip::<Progress>(body) {
                Progress::Restarted { .. } => 200,
                Progress::RecoveryRequired { .. } => 503,
                Progress::NotStarted { reason } => match reason {
                    NotStarted::InvalidRequest | NotStarted::ConfirmationRequired => 400,
                    NotStarted::TargetDenied => 403,
                    NotStarted::PreviewGone => 410,
                    NotStarted::StateChanged => 409,
                    NotStarted::HostUnavailable | NotStarted::OwnerUnavailable => 503,
                },
            },
        };
        assert_eq!(exchange["status"], status, "{name}");
    }
    assert_eq!(outcomes["unknown_preview"], outcomes["expired_preview"]);
    assert_eq!(outcomes["unknown_preview"], outcomes["other_actor"]);
    // Recorded replies to the same explicit confirmation, including uncertainty.
    assert_eq!(outcomes["verified"], outcomes["verified_replay"]);
    assert_eq!(outcomes["uncertain"], outcomes["uncertain_replay"]);
    assert_ne!(outcomes["uncertain"], outcomes["host_unavailable"]);

    let mut invalid = outcomes["uncertain"]["body"].clone();
    invalid["state"] = json!("restarted");
    assert!(serde_json::from_value::<Progress>(invalid).is_err());
    let mut invalid = outcomes["verified"]["body"].clone();
    invalid["reason"] = json!("unknown");
    assert!(serde_json::from_value::<Progress>(invalid).is_err());
    let mut invalid = outcomes["uncertain"]["body"].clone();
    invalid["host_output"] = json!("synthetic-canary");
    assert!(serde_json::from_value::<Progress>(invalid).is_err());
}
