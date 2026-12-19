//! A managed principals file replaces the policy's principals while it exists.

use super::*;

const TENANT: Uuid = Uuid::from_u128(1);
const ORGANIZATION: Uuid = Uuid::from_u128(2);

fn scoped(subject: &str) -> HeaderMap {
    let mut headers = headers(subject, TEST_KEY);
    for (name, value) in [(TENANT_HEADER, TENANT), (ORGANIZATION_HEADER, ORGANIZATION)] {
        headers.insert(name, HeaderValue::from_str(&value.to_string()).unwrap());
    }
    headers
}

fn grant(actor: u128, permissions: &[&str]) -> Value {
    json!({
        "actor_id": Uuid::from_u128(actor),
        "grants": [{"tenant_id": TENANT, "organization_id": ORGANIZATION, "permissions": permissions}],
    })
}

/// Replace the managed file the way an owner does: write a temporary file, then rename.
fn publish(path: &Path, data: &str) {
    let pending = path.with_extension("pending");
    fs::write(&pending, data).unwrap();
    fs::rename(&pending, path).unwrap();
}

fn allowed(auth: &Auth, subject: &str, permission: &str) -> bool {
    auth.authorize(&scoped(subject), permission).is_ok()
}

#[test]
fn managed_file_replaces_policy_principals_and_follows_changes() {
    let files = Files::new(&json!({}), &jwks(&[Key::Trusted]));
    let managed = files.dir.join("principals.json");
    files.write_policy(&json!({
        "issuer": ISSUER,
        "audience": AUDIENCE,
        "principals": {"admin": grant(1, &["a.read", "a.write"])},
        "principals_file": managed.to_str().unwrap(),
    }));
    let auth = Auth::load_with_intervals(
        files.policy().to_str().unwrap(),
        files.jwks().to_str().unwrap(),
        JWKS_REFRESH_INTERVAL,
        Duration::ZERO,
    )
    .unwrap();

    // No managed file yet: the policy's principals apply.
    assert!(allowed(&auth, "admin", "a.write"));
    assert!(!allowed(&auth, "clerk", "a.read"));

    publish(
        &managed,
        &json!({"principals": {"admin": grant(1, &["a.read"]), "clerk": grant(2, &["a.read"])}})
            .to_string(),
    );
    assert!(!allowed(&auth, "admin", "a.write"));
    assert!(allowed(&auth, "admin", "a.read"));
    let clerk = auth.authorize(&scoped("clerk"), "a.read").unwrap();
    assert_eq!(clerk.actor, Uuid::from_u128(2));
    assert_eq!(
        auth.authenticate(&scoped("clerk")).unwrap().actor_id(),
        Uuid::from_u128(2)
    );

    // An invalid or partial file keeps the last valid list.
    for invalid in [
        "{\"principals\": {",
        "{\"principals\": {}, \"other\": 1}",
        "{\"principals\": {\"\": {\"actor_id\": \"00000000-0000-0000-0000-000000000003\", \"grants\": []}}}",
    ] {
        publish(&managed, invalid);
        assert!(allowed(&auth, "clerk", "a.read"), "{invalid}");
    }

    // A subject the managed file no longer lists loses every grant.
    publish(
        &managed,
        &json!({"principals": {"admin": grant(1, &["a.read"])}}).to_string(),
    );
    assert!(!allowed(&auth, "clerk", "a.read"));

    // Removing the file returns to the policy's principals.
    fs::remove_file(&managed).unwrap();
    assert!(allowed(&auth, "admin", "a.write"));
}

#[test]
fn managed_file_is_checked_at_most_once_per_interval() {
    let files = Files::new(&json!({}), &jwks(&[Key::Trusted]));
    let managed = files.dir.join("principals.json");
    publish(
        &managed,
        &json!({"principals": {"clerk": grant(2, &["a.read"])}}).to_string(),
    );
    files.write_policy(&json!({
        "issuer": ISSUER,
        "audience": AUDIENCE,
        "principals": {},
        "principals_file": managed.to_str().unwrap(),
    }));
    let auth = files.load(JWKS_REFRESH_INTERVAL).unwrap();
    // Read at load time.
    assert!(allowed(&auth, "clerk", "a.read"));
    publish(&managed, &json!({"principals": {}}).to_string());
    // Within the default refresh interval the earlier list still applies.
    assert!(allowed(&auth, "clerk", "a.read"));
}

#[test]
fn principals_file_must_be_an_absolute_path() {
    let files = Files::new(
        &json!({
            "issuer": ISSUER,
            "audience": AUDIENCE,
            "principals": {},
            "principals_file": "principals.json",
        }),
        &jwks(&[Key::Trusted]),
    );
    assert!(matches!(
        files.load(JWKS_REFRESH_INTERVAL),
        Err(LoadError::PolicyValue)
    ));
}
