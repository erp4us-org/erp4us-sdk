use super::wire_headers;
use erp4us_messaging::{Contract, Delivery, Envelope, Error, HeaderMap, Kind, Layer, Route};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{cmp::Ordering, collections::HashMap};
use uuid::Uuid;

#[derive(Deserialize, Serialize)]
struct Get {
    key: String,
}

impl Contract for Get {
    const ROUTE: Route<'static> = Route {
        layer: Layer::Config,
        domain: "messaging-test",
        kind: Kind::Query,
        resource: "settings",
        action: "get",
    };
    const PROTOCOL_SUPPORT: &'static str = "=1.0.0";
    const SCHEMA_SUPPORT: &'static str = "=1.0.0";
    const SCHEMA_VERSION: &'static str = "1.0.0";
    const DELIVERY: Delivery = Delivery::Core;
}

#[derive(Deserialize, Serialize)]
struct Changed {
    revision: i64,
}

impl Contract for Changed {
    const ROUTE: Route<'static> = Route {
        kind: Kind::Event,
        action: "changed",
        ..Get::ROUTE
    };
    const PROTOCOL_SUPPORT: &'static str = "=1.0.0";
    const SCHEMA_SUPPORT: &'static str = "=1.0.0";
    const SCHEMA_VERSION: &'static str = "1.0.0";
    const DELIVERY: Delivery = Delivery::JetStream("ERP4US_CONFIG_EVENTS_V1");

    fn validate(&self) -> Result<(), Error> {
        if self.revision <= 0 {
            return Err(Error::InvalidEnvelope("revision"));
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Trusted {
    principal: Option<String>,
    grant: Option<Grant>,
    snapshot_revision: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Grant {
    principal: String,
    subject: String,
    organization_id: Option<Uuid>,
}

impl Trusted {
    fn permits<T>(&self, subject: &str, envelope: &Envelope<T>) -> bool {
        self.grant.as_ref().is_some_and(|grant| {
            !grant.principal.is_empty()
                && self.principal.as_deref() == Some(grant.principal.as_str())
                && grant.subject == subject
                && grant.organization_id == envelope.organization_id
        })
    }
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
enum Outcome {
    Read,
    Forbidden,
    UnsupportedProtocol,
    UnsupportedSchema,
    InvalidWire,
    Stale,
    AlreadyCurrent,
    Reconcile,
    Unavailable,
    WrongSnapshotScope,
    InvalidSnapshot,
    OlderSnapshot,
    Conflict,
    Unchanged,
    Applied,
}

fn hint_decision(revision: i64, current: Option<i64>) -> Outcome {
    match current.map(|current| revision.cmp(&current)) {
        Some(Ordering::Less) => Outcome::Stale,
        Some(Ordering::Equal) => Outcome::AlreadyCurrent,
        _ => Outcome::Reconcile,
    }
}

struct WireCase<'a> {
    subject: &'a str,
    headers: HeaderMap,
    body: String,
    trusted: Trusted,
}

impl WireCase<'_> {
    fn authorized<T: Contract>(&self) -> Result<Envelope<T>, Outcome> {
        let envelope = Envelope::<T>::decode(self.subject, &self.headers, self.body.as_bytes())
            .map_err(|error| match error {
                Error::UnsupportedProtocol => Outcome::UnsupportedProtocol,
                Error::UnsupportedSchema => Outcome::UnsupportedSchema,
                Error::InvalidSubject
                | Error::InvalidHeader(_)
                | Error::InvalidEnvelope(_)
                | Error::Deserialize(_) => Outcome::InvalidWire,
                error => panic!("unexpected wire error: {error}"),
            })?;
        if !self.trusted.permits(self.subject, &envelope) {
            return Err(Outcome::Forbidden);
        }
        Ok(envelope)
    }
}

fn overlay(base: &Value, case: &Value, field: &str) -> Map<String, Value> {
    let mut result = base[field].as_object().unwrap().clone();
    if let Some(overrides) = case.get(field) {
        result.extend(overrides.as_object().unwrap().clone());
    }
    result
}

fn fixtures() -> Value {
    serde_json::from_str(include_str!(
        "../../../../contracts/examples/nats/config-authorization-cases.json"
    ))
    .unwrap()
}

fn wire_case<'a>(fixture: &'a Value, case: &'a Value) -> WireCase<'a> {
    let base = &fixture[case["base"].as_str().unwrap()];
    let subject = case
        .get("subject")
        .unwrap_or(&base["subject"])
        .as_str()
        .unwrap();
    let headers = wire_headers(&overlay(base, case, "headers"));
    let trusted = serde_json::from_value(overlay(base, case, "trusted").into()).unwrap();

    let mut envelope = overlay(base, case, "envelope");
    let body = if let Some(raw) = case.get("payloadJson") {
        envelope.remove("payload");
        let mut body = serde_json::to_string(&envelope).unwrap();
        assert_eq!(body.pop(), Some('}'));
        // Preserve duplicate members for the typed decoder to detect.
        body.push_str(r#","payload":"#);
        body.push_str(raw.as_str().unwrap());
        body.push('}');
        body
    } else {
        serde_json::to_string(&envelope).unwrap()
    };
    WireCase {
        subject,
        headers,
        body,
        trusted,
    }
}

#[test]
fn shared_config_authorization_and_revision_cases() {
    let fixture = fixtures();
    for case in fixture["cases"].as_array().unwrap() {
        let message = wire_case(&fixture, case);
        let result = match case["base"].as_str().unwrap() {
            "query" => message.authorized::<Get>().map(|_| Outcome::Read),
            "changed" => message.authorized::<Changed>().map(|envelope| {
                hint_decision(envelope.payload.revision, message.trusted.snapshot_revision)
            }),
            base => panic!("unknown fixture base {base}"),
        };
        assert_eq!(
            result.unwrap_or_else(|outcome| outcome),
            serde_json::from_value::<Outcome>(case["expected"].clone()).unwrap(),
            "{}",
            case["name"]
        );
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct Scope {
    tenant_id: Option<Uuid>,
    organization_id: Option<Uuid>,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
struct Snapshot(i64, String);

#[derive(Default)]
struct Reader {
    confirmed: HashMap<Scope, Snapshot>,
}

impl Reader {
    fn on_notification(
        &mut self,
        message: &WireCase<'_>,
        get: impl FnOnce(Scope) -> Option<(Scope, Snapshot)>,
    ) -> Outcome {
        let envelope = match message.authorized::<Changed>() {
            Ok(envelope) => envelope,
            Err(outcome) => return outcome,
        };
        let scope = Scope {
            tenant_id: envelope.tenant_id,
            organization_id: envelope.organization_id,
        };
        let decision = hint_decision(
            envelope.payload.revision,
            self.confirmed.get(&scope).map(|snapshot| snapshot.0),
        );
        if decision != Outcome::Reconcile {
            return decision;
        }
        self.reconcile(scope, get)
    }

    fn reconcile(
        &mut self,
        scope: Scope,
        get: impl FnOnce(Scope) -> Option<(Scope, Snapshot)>,
    ) -> Outcome {
        let Some((result_scope, snapshot)) = get(scope) else {
            return Outcome::Unavailable;
        };
        if result_scope != scope {
            return Outcome::WrongSnapshotScope;
        }
        if snapshot.0 <= 0 {
            return Outcome::InvalidSnapshot;
        }
        if let Some(current) = self.confirmed.get(&scope) {
            match snapshot.0.cmp(&current.0) {
                Ordering::Less => return Outcome::OlderSnapshot,
                Ordering::Equal if snapshot != *current => return Outcome::Conflict,
                Ordering::Equal => return Outcome::Unchanged,
                Ordering::Greater => {}
            }
        }
        self.confirmed.insert(scope, snapshot);
        Outcome::Applied
    }
}

#[test]
fn shared_config_snapshot_reconciliation() {
    let fixture = fixtures();
    let find_case = |name: &str| {
        fixture["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|case| case["name"] == name)
            .unwrap()
    };
    let primary = serde_json::from_value(fixture["changed"]["envelope"].clone()).unwrap();
    let other = Scope {
        organization_id: serde_json::from_value(
            find_case("valid foreign organization is outside the grant")["envelope"]["organizationId"]
                .clone(),
        ).unwrap(),
        ..primary
    };
    let scopes = HashMap::from([("primary", primary), ("other", other)]);
    let steps: Vec<Value> = serde_json::from_str(include_str!(
        "../../../../contracts/examples/nats/config-reconciliation-steps.json"
    ))
    .unwrap();
    let mut reader = Reader::default();
    for step in steps {
        let name = &step["name"];
        if step["restart"] == true {
            // Restore confirmed values only: no in-memory hint or message ID survives.
            let entries: Vec<_> = reader.confirmed.into_iter().collect();
            let checkpoint = serde_json::to_vec(&entries).unwrap();
            let entries: Vec<_> = serde_json::from_slice(&checkpoint).unwrap();
            reader = Reader {
                confirmed: entries.into_iter().collect(),
            };
        }
        let scope = scopes[step["scope"].as_str().unwrap_or("primary")];
        let mut queried = false;
        let get = |requested| {
            queried = true;
            assert_eq!(requested, scope, "{name}");
            let snapshot: Option<Snapshot> =
                serde_json::from_value(step["snapshot"].clone()).unwrap();
            snapshot.map(|snapshot| {
                let result_scope = step["snapshotScope"]
                    .as_str()
                    .map_or(scope, |alias| scopes[alias]);
                (result_scope, snapshot)
            })
        };
        let outcome = if let Some(notification) = step["notification"].as_str() {
            reader.on_notification(&wire_case(&fixture, find_case(notification)), get)
        } else {
            reader.reconcile(scope, get)
        };
        assert_eq!(queried, step.get("snapshot").is_some(), "{name}");
        assert_eq!(
            outcome,
            serde_json::from_value::<Outcome>(step["expected"].clone()).unwrap(),
            "{name}"
        );
        let expected: HashMap<String, Snapshot> =
            serde_json::from_value(step["confirmed"].clone()).unwrap();
        let expected = expected
            .into_iter()
            .map(|(alias, snapshot)| (scopes[alias.as_str()], snapshot))
            .collect::<HashMap<_, _>>();
        assert_eq!(reader.confirmed, expected, "{name}");
    }
}
