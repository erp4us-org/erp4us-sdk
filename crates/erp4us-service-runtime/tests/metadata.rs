#![cfg(feature = "metadata")]

use erp4us_service_runtime::metadata::{
    BuildMetadata, MetadataError, ServiceMetadata, SupportedContract,
};
use serde_json::{json, to_value};
use std::time::{SystemTime, UNIX_EPOCH};

fn build() -> BuildMetadata<'static> {
    BuildMetadata {
        package_version: "0.8.4",
        git_sha: None,
        built_at_unix_ms: None,
        sdk_crates_json: None,
    }
}

#[test]
fn captures_caller_version_and_only_supplied_build_identity() {
    let before = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis();
    let contracts = [
        SupportedContract {
            id: "rest.test-service",
            version: "2.1.0",
        },
        SupportedContract {
            id: "nats.protocol",
            version: "1.0.0",
        },
        SupportedContract {
            id: "nats.event.schema",
            version: "1.1.0",
        },
    ];
    let metadata = ServiceMetadata::capture("test-service", build(), &contracts).unwrap();
    assert_eq!(metadata.readiness_version(), Some("0.8.4"));
    let identity = to_value(&metadata).unwrap();
    let after = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis();
    let started = u128::from(identity["started_at_unix_ms"].as_u64().unwrap());
    assert!((before..=after).contains(&started));
    assert_eq!(identity["service_version"], "0.8.4");
    assert_eq!(identity["service_id"], "test-service");
    assert_eq!(
        identity["supported_contracts"],
        to_value(contracts).unwrap()
    );
    for unknown in ["build_git_sha", "built_at_unix_ms", "sdk_crates"] {
        assert_eq!(identity.get(unknown), Some(&json!(null)));
    }
}

#[test]
fn keeps_actual_components_and_revisions_independent() {
    let sha = "0123456789abcdef0123456789abcdef01234567";
    let other_sha = "89abcdef0123456789abcdef0123456789abcdef";
    let crates = json!([
        {"name": "erp4us-service-runtime", "version": "0.2.0", "git_revision": sha},
        {"name": "erp4us-messaging", "version": "0.1.0", "git_revision": other_sha},
        {"name": "erp4us-messaging", "version": "0.1.0", "git_revision": sha},
        {"name": "erp4us-owner-http", "version": "0.1.0", "git_revision": null}
    ])
    .to_string();
    let metadata = ServiceMetadata::capture(
        "test-service",
        BuildMetadata {
            package_version: "0.8.4-alpha.1+fixture",
            git_sha: Some(sha),
            built_at_unix_ms: Some("1797237000000"),
            sdk_crates_json: Some(&crates),
        },
        &[],
    )
    .unwrap();
    assert_eq!(metadata.readiness_version(), None);
    assert_eq!(metadata.service_version(), "0.8.4-alpha.1+fixture");
    let crates = metadata.sdk_crates().unwrap();
    assert_eq!(crates[0].name(), "erp4us-messaging");
    assert_eq!(crates[0].git_revision(), Some(sha));
    assert_eq!(crates[1].git_revision(), Some(other_sha));
    assert_eq!(crates[2].git_revision(), None);
    assert_eq!(crates[3].version(), "0.2.0");
    let identity = to_value(&metadata).unwrap();
    assert_eq!(identity["build_git_sha"], sha);
    assert_eq!(identity["built_at_unix_ms"], 1_797_237_000_000_u64);
}

#[test]
fn invalid_optional_inputs_are_unknown_and_never_echoed() {
    let oversized = " ".repeat(16 * 1024 + 1);
    for raw in [
        r#"[{"name":"erp4us-test","version":"0.2.0"}]"#,
        r#"[{"name":"erp4us-test","version":"0.2.0","git_revision":"synthetic-private"}]"#,
        r#"[{"name":"erp4us-test","version":"0.2.0","git_revision":null,"source":"synthetic-private"}]"#,
        &oversized,
    ] {
        let metadata = ServiceMetadata::capture(
            "test-service",
            BuildMetadata {
                git_sha: Some("synthetic-private"),
                built_at_unix_ms: Some("synthetic-private"),
                sdk_crates_json: Some(raw),
                ..build()
            },
            &[],
        )
        .unwrap();
        assert!(metadata.sdk_crates().is_none());
        let identity = to_value(&metadata).unwrap();
        assert_eq!(identity["build_git_sha"], json!(null));
        assert_eq!(identity["built_at_unix_ms"], json!(null));
        assert!(!identity.to_string().contains("synthetic-private"));
    }
    let empty = ServiceMetadata::capture(
        "test-service",
        BuildMetadata {
            sdk_crates_json: Some("[]"),
            ..build()
        },
        &[],
    )
    .unwrap();
    assert_eq!(empty.sdk_crates().unwrap().len(), 0);
    assert_eq!(
        ServiceMetadata::capture("invalid ID", build(), &[]).unwrap_err(),
        MetadataError::ServiceId
    );
    let entry = SupportedContract {
        id: "rest.test-service",
        version: "1.0.0",
    };
    assert_eq!(
        ServiceMetadata::capture("test-service", build(), &[entry, entry]).unwrap_err(),
        MetadataError::SupportedContracts
    );
}
