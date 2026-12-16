use super::*;

const TENANT: Uuid = Uuid::from_u128(1);
const ORGANIZATION: Uuid = Uuid::from_u128(2);

fn scoped_headers(subject: &str) -> HeaderMap {
    let mut headers = headers(subject, TEST_KEY);
    for (name, value) in [(TENANT_HEADER, TENANT), (ORGANIZATION_HEADER, ORGANIZATION)] {
        headers.insert(name, HeaderValue::from_str(&value.to_string()).unwrap());
    }
    headers
}

#[test]
fn scoped_http_keeps_the_verified_scope_and_denies_other_grants() {
    let auth = auth();
    let headers = scoped_headers("scoped");
    let scope = auth
        .authorize(&headers, PERMISSION)
        .map_err(Denial::scoped_http_status)
        .unwrap();
    assert_eq!(
        (scope.tenant, scope.organization, scope.actor),
        (TENANT, ORGANIZATION, Uuid::from_u128(43))
    );

    for (selectors, permission) in [
        (headers.clone(), "platform.logs.read"),
        (scoped_headers("platform"), PERMISSION),
        (scoped_headers("unknown"), PERMISSION),
    ] {
        assert_eq!(
            auth.authorize(&selectors, permission)
                .map_err(Denial::scoped_http_status)
                .unwrap_err(),
            StatusCode::FORBIDDEN
        );
    }
    for name in [TENANT_HEADER, ORGANIZATION_HEADER] {
        let mut foreign_scope = headers.clone();
        foreign_scope.insert(
            name,
            HeaderValue::from_str(&Uuid::from_u128(99).to_string()).unwrap(),
        );
        assert_eq!(
            auth.authorize(&foreign_scope, PERMISSION)
                .map_err(Denial::scoped_http_status)
                .unwrap_err(),
            StatusCode::FORBIDDEN,
            "{name}"
        );
    }
}

#[test]
fn scoped_http_distinguishes_invalid_authentication_from_invalid_selectors() {
    let auth = auth();
    let valid = scoped_headers("scoped");
    let status = |headers: &HeaderMap| {
        auth.authorize(headers, PERMISSION)
            .map_err(Denial::scoped_http_status)
            .unwrap_err()
    };

    let mut missing = valid.clone();
    missing.remove(header::AUTHORIZATION);
    let mut malformed = valid.clone();
    malformed.insert(
        header::AUTHORIZATION,
        HeaderValue::from_static("Bearer not-a-token"),
    );
    let mut duplicate = valid.clone();
    duplicate.append(header::AUTHORIZATION, valid[header::AUTHORIZATION].clone());
    for mut headers in [missing, malformed, duplicate] {
        assert_eq!(status(&headers), StatusCode::UNAUTHORIZED);
        // Authentication still takes precedence if selectors are also invalid.
        headers.remove(TENANT_HEADER);
        assert_eq!(status(&headers), StatusCode::UNAUTHORIZED);
    }

    for name in [TENANT_HEADER, ORGANIZATION_HEADER] {
        let mut missing = valid.clone();
        missing.remove(name);
        let mut malformed = valid.clone();
        malformed.insert(name, HeaderValue::from_static("not-a-uuid"));
        let mut duplicate = valid.clone();
        duplicate.append(name, valid[name].clone());
        for headers in [missing, malformed, duplicate] {
            assert_eq!(status(&headers), StatusCode::BAD_REQUEST, "{name}");
        }
    }
}

#[test]
fn named_scope_takes_the_display_name_from_the_token() {
    let auth = auth();
    let named = |extra: Value| {
        let mut claims = access_claims("scoped");
        claims
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let mut headers = bearer(&sign(&claims, "at+jwt", TEST_KEY));
        for (name, value) in [(TENANT_HEADER, TENANT), (ORGANIZATION_HEADER, ORGANIZATION)] {
            headers.insert(name, HeaderValue::from_str(&value.to_string()).unwrap());
        }
        let named = auth.authorize_named(&headers, PERMISSION).unwrap();
        assert_eq!(named.scope.actor, Uuid::from_u128(43));
        named.actor_name
    };
    let long = "x".repeat(MAX_ACTOR_NAME_CHARS + 1);
    for (claims, expected) in [
        (
            json!({"name": " Alex Example ", "preferred_username": "alex", "email": "a@example.test"}),
            Some("Alex Example"),
        ),
        (
            json!({"name": "", "preferred_username": "alex"}),
            Some("alex"),
        ),
        (
            json!({"name": 7, "email": "a@example.test"}),
            Some("a@example.test"),
        ),
        (json!({"name": long, "preferred_username": "a\u{0}b"}), None),
        (json!({}), None),
    ] {
        assert_eq!(named(claims.clone()).as_deref(), expected, "{claims}");
    }
}
