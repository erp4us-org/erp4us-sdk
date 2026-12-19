//! Token verification through `Auth::try_load` with real RS256 keys.

use super::*;
use aws_lc_rs::hmac;

fn platform_policy(extra: &[(&str, Value)]) -> Value {
    let mut policy = json!({
        "issuer": ISSUER,
        "audience": AUDIENCE,
        "principals": {"platform": {"actor_id": ACTOR, "grants": [], "platform_permissions": [PERMISSION]}},
    });
    for (field, value) in extra {
        policy[*field] = value.clone();
    }
    policy
}

fn accepts(auth: &Auth, token: &str) -> bool {
    auth.platform_actor(&bearer(token), PERMISSION).is_ok()
}

#[test]
fn rejects_algorithm_confusion() {
    let auth = load_policy(&platform_policy(&[]));
    let claims = access_claims("platform");
    assert!(accepts(&auth, &sign(&claims, "at+jwt", TEST_KEY)));

    let unsigned = format!(
        "{}.{}.",
        B64.encode(json!({"alg": "none", "typ": "at+jwt", "kid": "test"}).to_string()),
        B64.encode(claims.to_string())
    );
    assert!(!accepts(&auth, &unsigned));

    // HS256 keyed with the public key material the verifier knows.
    let header = json!({"alg": "HS256", "typ": "at+jwt", "kid": "test"});
    let input = format!(
        "{}.{}",
        B64.encode(header.to_string()),
        B64.encode(claims.to_string())
    );
    let public = TEST_KEY.pair().public_key();
    for secret in [
        public.as_ref(),
        public.modulus().big_endian_without_leading_zero(),
    ] {
        let tag = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, secret), input.as_bytes());
        assert!(!accepts(&auth, &format!("{input}.{}", B64.encode(tag))));
    }

    // RS256 header with an RS256 signature over a different header.
    let token = sign(&claims, "at+jwt", TEST_KEY);
    let (_, rest) = token.split_once('.').unwrap();
    let swapped = format!(
        "{}.{rest}",
        B64.encode(json!({"alg": "RS256", "typ": "at+jwt", "kid": "test", "x": 1}).to_string())
    );
    assert!(!accepts(&auth, &swapped));
}

#[test]
fn checks_time_issuer_and_audience_with_default_leeway() {
    let auth = load_policy(&platform_policy(&[]));
    let now = get_current_timestamp();
    let check = |field: &str, value: Value| {
        let mut claims = access_claims("platform");
        claims[field] = value;
        accepts(&auth, &sign(&claims, "at+jwt", TEST_KEY))
    };
    // Within the default 60 s of clock skew.
    assert!(check("exp", json!(now - 30)));
    assert!(check("nbf", json!(now + 30)));
    // Beyond it.
    assert!(!check("exp", json!(now - 120)));
    assert!(!check("nbf", json!(now + 120)));
    assert!(!check("iss", json!("https://other.example.test")));
    assert!(!check("iss", json!("http://issuer.example.test")));
    assert!(!check("aud", json!("other")));
    assert!(!check("aud", json!(["other"])));
    for field in ["exp", "iss", "aud", "sub"] {
        let mut claims = access_claims("platform");
        claims.as_object_mut().unwrap().remove(field);
        assert!(
            !accepts(&auth, &sign(&claims, "at+jwt", TEST_KEY)),
            "{field}"
        );
    }
}

#[test]
fn leeway_is_configurable_and_bounded() {
    let strict = load_policy(&platform_policy(&[("leeway_seconds", json!(0))]));
    let mut claims = access_claims("platform");
    claims["exp"] = json!(get_current_timestamp() - 30);
    assert!(!accepts(&strict, &sign(&claims, "at+jwt", TEST_KEY)));

    let files = Files::new(
        &platform_policy(&[("leeway_seconds", json!(MAX_LEEWAY_SECONDS + 1))]),
        &jwks(&[Key::Trusted]),
    );
    assert_eq!(
        files.load(JWKS_REFRESH_INTERVAL).err(),
        Some(LoadError::PolicyValue)
    );
}

#[test]
fn unknown_key_id_reloads_the_key_set_at_most_once_per_interval() {
    let files = Files::new(&platform_policy(&[]), &jwks(&[Key::Trusted]));
    let rotated = sign(&access_claims("platform"), "at+jwt", Key::Rotated);

    let limited = files.load(Duration::from_secs(3600)).unwrap();
    let eager = files.load(Duration::ZERO).unwrap();
    assert!(!accepts(&eager, &rotated));

    files.write_jwks(&jwks(&[Key::Rotated]));
    assert!(accepts(&eager, &rotated));
    // The retired key is gone after the reload.
    assert!(!accepts(
        &eager,
        &sign(&access_claims("platform"), "at+jwt", TEST_KEY)
    ));
    // Within the interval the key set is not read again.
    assert!(!accepts(&limited, &rotated));

    // A broken key set keeps the current keys.
    fs::write(files.jwks(), "not json").unwrap();
    let unknown = sign_with_header(
        &json!({"alg": "RS256", "typ": "at+jwt", "kid": "missing"}),
        &access_claims("platform"),
        Key::Rotated,
    );
    assert!(!accepts(&eager, &unknown));
    assert!(accepts(&eager, &rotated));
}

#[test]
fn rejects_tokens_without_a_known_key_id() {
    let auth = load_policy(&platform_policy(&[]));
    let claims = access_claims("platform");
    for header in [
        json!({"alg": "RS256", "typ": "at+jwt"}),
        json!({"alg": "RS256", "typ": "at+jwt", "kid": ""}),
        json!({"alg": "RS256", "typ": "at+jwt", "kid": "missing"}),
    ] {
        assert!(!accepts(
            &auth,
            &sign_with_header(&header, &claims, TEST_KEY)
        ));
    }
    // An attacker's key under the trusted key ID.
    assert!(!accepts(&auth, &sign(&claims, "at+jwt", Key::Untrusted)));
}

#[test]
fn load_errors_are_typed() {
    let policy = platform_policy(&[]);
    let mut key_without_id = Key::Trusted.jwk();
    key_without_id.as_object_mut().unwrap().remove("kid");
    let mut encryption_key = Key::Rotated.jwk();
    encryption_key["use"] = json!("enc");
    for (policy, jwks, expected) in [
        (
            json!({"issuer": ISSUER}),
            jwks(&[Key::Trusted]),
            LoadError::Policy,
        ),
        (
            platform_policy(&[("unknown", json!(1))]),
            jwks(&[Key::Trusted]),
            LoadError::Policy,
        ),
        (
            platform_policy(&[("issuer", json!("http://issuer.example.test"))]),
            jwks(&[Key::Trusted]),
            LoadError::PolicyValue,
        ),
        (
            platform_policy(&[("audience", json!(" "))]),
            jwks(&[Key::Trusted]),
            LoadError::PolicyValue,
        ),
        (policy.clone(), json!({"keys": 1}), LoadError::Jwks),
        (
            policy.clone(),
            json!({"keys": [key_without_id]}),
            LoadError::KeyWithoutId,
        ),
        (
            policy.clone(),
            jwks(&[Key::Trusted, Key::Untrusted]),
            LoadError::DuplicateKeyId,
        ),
        (
            policy.clone(),
            json!({"keys": [encryption_key]}),
            LoadError::NoSigningKeys,
        ),
    ] {
        let files = Files::new(&policy, &jwks);
        assert_eq!(files.load(JWKS_REFRESH_INTERVAL).err(), Some(expected));
    }

    let error = Auth::load("/nonexistent/policy.json", "/nonexistent/jwks.json")
        .err()
        .unwrap();
    assert_eq!(
        error.get_ref().and_then(|e| e.downcast_ref::<LoadError>()),
        Some(&LoadError::Policy)
    );
}

#[test]
fn denial_is_an_error() {
    fn assert_error<E: std::error::Error + Send + Sync + 'static>(_: &E) {}
    assert_error(&Denial::Forbidden);
    assert_eq!(Denial::Forbidden.to_string(), "no grant for this operation");
}
