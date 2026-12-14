use erp4us_diagnostics::{
    MongoCollectionState, MongoDiagnostics, MongoReadiness, ServiceCatalog, ServiceReadiness,
};
use serde_json::{Value, json};
use std::time::Duration;

const OBSERVED: u64 = 1_797_237_000_000;
const EXPIRES: u64 = OBSERVED + 10_000;

// Shapes from Backend #614's operator guide and live proof.
fn services() -> Value {
    json!({
        "observed_at_unix_ms": OBSERVED, "expires_at_unix_ms": EXPIRES,
        "services": [
            {"id": "article-relay", "display_name": "Article Relay", "readiness": "unknown", "version": null},
            {"id": "diagnostics", "display_name": "Diagnostics", "readiness": "ready", "version": "0.1.0"},
            {"id": "manufacturing", "display_name": "Manufacturing", "readiness": "unavailable", "version": null},
            {"id": "sales", "display_name": "Sales", "readiness": "unready", "version": null}
        ]
    })
}

fn databases() -> Value {
    json!({
        "observed_at_unix_ms": OBSERVED, "expires_at_unix_ms": EXPIRES,
        "server": {"readiness": "ready", "version": "8.0.38"},
        "databases": [{
            "name": "master_data", "owner_service": "master-data", "storage_bytes": null,
            "collections": [
                {"name": "articles", "state": "observed",
                 "stats": {"documents": 0, "data_bytes": 0, "storage_bytes": 4096, "index_bytes": 16384},
                 "indexes": [
                     {"name": "_id_", "key_count": 1, "unique": true, "sparse": false, "hidden": false},
                     {"name": null, "key_count": 3, "unique": true, "sparse": false, "hidden": false}
                 ]},
                {"name": "forbidden", "state": "unavailable", "stats": null, "indexes": null},
                {"name": "missing", "state": "missing", "stats": null, "indexes": null}
            ]
        }]
    })
}

#[test]
fn service_catalog_distinguishes_probe_outcomes_and_expires() {
    let report: ServiceCatalog = serde_json::from_value(services()).unwrap();
    assert_eq!(report.window().expires_at_unix_ms(), EXPIRES);
    let rows = report.snapshot_at(OBSERVED).unwrap();
    assert_eq!(rows[0].readiness, ServiceReadiness::Unknown);
    assert_eq!(rows[1].version.as_deref(), Some("0.1.0"));
    assert_eq!(rows[2].readiness, ServiceReadiness::Unavailable);
    assert_eq!(rows[3].readiness, ServiceReadiness::Unready);
    assert!(report.snapshot_at(OBSERVED - 1).is_none());
    assert!(report.snapshot_at(EXPIRES).is_none());
    assert!(report.snapshot_after(Duration::from_secs(10)).is_none());
}

#[test]
fn mongo_keeps_zero_null_and_redacted_names_distinct() {
    let report: MongoDiagnostics = serde_json::from_value(databases()).unwrap();
    let snapshot = report.snapshot_after(Duration::from_millis(9_999)).unwrap();
    assert_eq!(snapshot.server.readiness, MongoReadiness::Ready);
    let database = &snapshot.databases[0];
    assert_eq!(database.storage_bytes, None);
    let articles = &database.collections[0];
    assert_eq!(articles.stats.as_ref().unwrap().documents, 0);
    let indexes = articles.indexes.as_ref().unwrap();
    assert_eq!(indexes[0].name.as_deref(), Some("_id_"));
    assert_eq!(indexes[1].name, None);
    assert_eq!(
        database.collections[1].state,
        MongoCollectionState::Unavailable
    );
    assert_eq!(database.collections[2].state, MongoCollectionState::Missing);
    assert!(database.collections[2].indexes.is_none());
    assert!(report.snapshot_at(OBSERVED - 1).is_none());
    assert!(report.snapshot_at(EXPIRES - 1).is_some());
    assert!(report.snapshot_after(Duration::from_secs(10)).is_none());
}

#[test]
fn rejects_bad_windows_missing_nullable_fields_and_unprojected_data() {
    let mut body = services();
    body["expires_at_unix_ms"] = json!(EXPIRES - 1);
    assert!(serde_json::from_value::<ServiceCatalog>(body).is_err());
    let mut body = services();
    body["services"][0]
        .as_object_mut()
        .unwrap()
        .remove("version");
    assert!(serde_json::from_value::<ServiceCatalog>(body).is_err());
    for (path, field) in [
        ("/server", "version"),
        ("/databases/0", "storage_bytes"),
        ("/databases/0/collections/2", "stats"),
        ("/databases/0/collections/2", "indexes"),
        ("/databases/0/collections/0/indexes/1", "name"),
    ] {
        let mut body = databases();
        body.pointer_mut(path)
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove(field);
        assert!(
            serde_json::from_value::<MongoDiagnostics>(body).is_err(),
            "{path}/{field}"
        );
    }

    let mut body = databases();
    body["databases"][0]["collections"][0]["indexes"][1]["keys"] = json!(["private-field"]);
    assert!(serde_json::from_value::<MongoDiagnostics>(body).is_err());
    let mut body = databases();
    body["databases"][0]["collections"][0]["indexes"][1]["key_count"] = json!(33);
    assert!(serde_json::from_value::<MongoDiagnostics>(body).is_err());
}
