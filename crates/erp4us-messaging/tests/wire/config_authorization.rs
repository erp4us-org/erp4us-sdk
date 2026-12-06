use super::wire_headers;
use erp4us_messaging::{Contract, Delivery, Envelope, Error, HeaderMap, Kind, Layer, Route};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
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

fn decide(
    base: &str,
    subject: &str,
    headers: &HeaderMap,
    body: &[u8],
    trusted: &Trusted,
) -> &'static str {
    let result = match base {
        "query" => Envelope::<Get>::decode(subject, headers, body).map(|envelope| {
            if trusted.permits(subject, &envelope) {
                "read"
            } else {
                "forbidden"
            }
        }),
        "changed" => Envelope::<Changed>::decode(subject, headers, body).map(|envelope| {
            if !trusted.permits(subject, &envelope) {
                return "forbidden";
            }
            match trusted.snapshot_revision {
                Some(current) if envelope.payload.revision < current => "stale",
                Some(current) if envelope.payload.revision == current => "alreadyCurrent",
                _ => "reconcile",
            }
        }),
        _ => panic!("unknown fixture base {base}"),
    };
    match result {
        Ok(decision) => decision,
        Err(Error::UnsupportedProtocol) => "unsupportedProtocol",
        Err(Error::UnsupportedSchema) => "unsupportedSchema",
        Err(
            Error::InvalidSubject
            | Error::InvalidHeader(_)
            | Error::InvalidEnvelope(_)
            | Error::Deserialize(_),
        ) => "invalidWire",
        Err(error) => panic!("unexpected wire error: {error}"),
    }
}

fn overlay(base: &Value, case: &Value, field: &str) -> Map<String, Value> {
    let mut result = base[field].as_object().unwrap().clone();
    if let Some(overrides) = case.get(field) {
        result.extend(overrides.as_object().unwrap().clone());
    }
    result
}

#[test]
fn shared_config_authorization_and_revision_cases() {
    let fixture: Value = serde_json::from_str(include_str!(
        "../../../../contracts/examples/nats/config-authorization-cases.json"
    ))
    .unwrap();
    for case in fixture["cases"].as_array().unwrap() {
        let name = case["base"].as_str().unwrap();
        let base = &fixture[name];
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
        assert_eq!(
            decide(name, subject, &headers, body.as_bytes(), &trusted),
            case["expected"].as_str().unwrap(),
            "{}",
            case["name"]
        );
    }
}
