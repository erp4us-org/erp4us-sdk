//! Test-only codec for the pinned Manufacturing HTTP exchanges.

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

const FIXTURE: &str = include_str!("../../../contracts/examples/manufacturing-bom-revision.json");

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct CreateRevision {
    sku: String,
    revision: String,
    components: Vec<ComponentInput>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ComponentInput {
    sku: String,
    #[serde(
        default,
        deserialize_with = "present_revision",
        skip_serializing_if = "Option::is_none"
    )]
    revision: Option<Option<String>>,
    pieces: u32,
}

// Keep explicit null distinct from omission in the request codec.
fn present_revision<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Option<String>>, D::Error> {
    Option::deserialize(deserializer).map(Some)
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SavedRevision {
    sku: String,
    revision: String,
    article_id: Uuid,
    name: String,
    components: Vec<SavedComponent>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SavedComponent {
    sku: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    revision: Option<String>,
    pieces: u32,
    article_id: Uuid,
    name: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(try_from = "String", into = "String")]
struct PreviewPieces(String);

impl TryFrom<String> for PreviewPieces {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if !value.starts_with('0')
            && value.bytes().all(|byte| byte.is_ascii_digit())
            && value.parse::<u32>().is_ok()
        {
            Ok(Self(value))
        } else {
            Err("expected a positive, unpadded whole-piece string")
        }
    }
}

impl From<PreviewPieces> for String {
    fn from(pieces: PreviewPieces) -> Self {
        pieces.0
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Demand {
    sku: String,
    revision: String,
    pieces: PreviewPieces,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Preview {
    sku: String,
    revision: String,
    pieces: PreviewPieces,
    tree: Vec<Node>,
    materials: Vec<Material>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Node {
    sku: String,
    name: String,
    pieces: PreviewPieces,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    revision: Option<String>,
    children: Vec<Node>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Material {
    sku: String,
    name: String,
    pieces: PreviewPieces,
    unit: MaterialUnit,
}

#[derive(Debug, Deserialize, Serialize)]
enum MaterialUnit {
    #[serde(rename = "EA")]
    Each,
}

fn assert_round_trip<T: for<'de> Deserialize<'de> + Serialize>(body: &Value) {
    let decoded: T = serde_json::from_str(&body.to_string()).unwrap();
    assert_eq!(serde_json::to_value(decoded).unwrap(), *body);
}

#[test]
fn typed_exchanges_preserve_quantities_pins_nulls_and_owner_ids() {
    let fixture: Value = serde_json::from_str(FIXTURE).unwrap();
    for exchange in fixture["revisions"].as_array().unwrap() {
        assert_round_trip::<CreateRevision>(&exchange["create"]);
        assert_round_trip::<SavedRevision>(&exchange["saved"]);
    }
    for exchange in fixture["previews"].as_array().unwrap() {
        assert_round_trip::<Demand>(&exchange["request"]);
        assert_round_trip::<Preview>(&exchange["response"]);
    }
}

#[test]
fn unknown_pins_are_forwarded_verbatim_and_wrong_quantity_formats_are_rejected() {
    let fixture: Value = serde_json::from_str(FIXTURE).unwrap();
    let mut create = fixture["revisions"][1]["create"].clone();
    create["components"][0]["revision"] = json!("UNKNOWN");
    assert_round_trip::<CreateRevision>(&create);
    for invalid in [json!("2"), json!(2.5), json!(2.0), json!(null)] {
        create["components"][0]["pieces"] = invalid;
        assert!(serde_json::from_value::<CreateRevision>(create.clone()).is_err());
    }

    let mut demand = fixture["previews"][0]["request"].clone();
    demand["revision"] = json!("UNKNOWN");
    assert_round_trip::<Demand>(&demand);
    for invalid in [
        json!(3),
        json!("3.0"),
        json!("03"),
        json!("0"),
        json!("3 EA"),
    ] {
        demand["pieces"] = invalid;
        assert!(serde_json::from_value::<Demand>(demand.clone()).is_err());
    }
}

#[test]
fn readbacks_require_explicit_leaf_nulls_and_do_not_invent_available_stock() {
    let fixture: Value = serde_json::from_str(FIXTURE).unwrap();
    let mut saved = fixture["revisions"][0]["saved"].clone();
    saved["components"][0]
        .as_object_mut()
        .unwrap()
        .remove("revision");
    assert!(serde_json::from_value::<SavedRevision>(saved).is_err());

    let response = &fixture["previews"][0]["response"];
    let mut invalid = response.clone();
    invalid["tree"][0]["children"][0]
        .as_object_mut()
        .unwrap()
        .remove("revision");
    assert!(serde_json::from_value::<Preview>(invalid).is_err());

    for (field, value) in [
        ("pieces", json!(24)),
        ("unit", json!("kg")),
        ("available", json!("24")),
    ] {
        let mut invalid = response.clone();
        invalid["materials"][0][field] = value;
        assert!(
            serde_json::from_value::<Preview>(invalid).is_err(),
            "{field}"
        );
    }
}
