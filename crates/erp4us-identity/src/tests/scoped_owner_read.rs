//! Synthetic owner-side experiment. There is no SDK entry point or token issuer.

use super::*;
use serde_json::Value;

const AUDIENCE: &str = "inventory-buy-allocation-owner";
const OPERATION: &str = "inventory.buy-allocation.read";
const CALLER_READ: &str = "inventory.material-plan.read";
const PEER_READ: &str = "inventory.material-plan.buy-allocation.peer-read";
const PROCUREMENT: &str = "procurement-service-account";
const CALLER_ACTOR: Uuid = Uuid::from_u128(10);
const PEER_ACTOR: Uuid = Uuid::from_u128(11);
const CERTIFICATE_THUMBPRINT: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

#[derive(Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Target {
    tenant: Uuid,
    organization: Uuid,
    order: Uuid,
    line: Uuid,
    allocation: Uuid,
}

const TARGET: Target = Target {
    tenant: Uuid::from_u128(1),
    organization: Uuid::from_u128(2),
    order: Uuid::from_u128(3),
    line: Uuid::from_u128(4),
    allocation: Uuid::from_u128(5),
};

#[derive(Deserialize)]
struct Proof {
    #[serde(flatten)]
    caller: Claims,
    act: Actor,
    aud: Audience,
    iat: u64,
    exp: u64,
    cnf: Confirmation,
    authorization_details: [ReadDetail; 1],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Actor {
    sub: String,
    client_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Audience {
    Scalar(String),
    Singleton([String; 1]),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Confirmation {
    #[serde(rename = "x5t#S256")]
    thumbprint: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadDetail {
    #[serde(rename = "type")]
    operation: String,
    target: Target,
}

/// Models only the authorization before the lookup for this operation. The
/// thumbprint represents trusted TLS state, never an HTTP header or token input.
fn authorize_read(
    auth: &Auth,
    token: Option<&str>,
    channel_thumbprint: Option<&str>,
    target: Target,
) -> Result<(Scope, Uuid), Denial> {
    let (header, proof) = auth.verified_claims::<Proof>(token.ok_or(Denial::Unauthenticated)?)?;
    let caller_subject = proof.caller.access_subject(&header)?;
    let audience = match &proof.aud {
        Audience::Scalar(audience) | Audience::Singleton([audience]) => audience,
    };
    let now = get_current_timestamp();
    if audience != AUDIENCE
        || proof.iat > now
        || proof.exp <= now
        || proof.exp.saturating_sub(proof.iat) > 60
        || channel_thumbprint.filter(|thumbprint| !thumbprint.is_empty())
            != Some(proof.cnf.thumbprint.as_str())
    {
        return Err(Denial::Unauthenticated);
    }

    let [detail] = proof.authorization_details;
    if detail.operation != OPERATION
        || detail.target != target
        || [
            target.tenant,
            target.organization,
            target.order,
            target.line,
            target.allocation,
        ]
        .iter()
        .any(Uuid::is_nil)
        || proof.act.sub != PROCUREMENT
        || proof
            .act
            .client_id
            .as_deref()
            .is_some_and(|id| id != "procurement")
    {
        return Err(Denial::Forbidden);
    }

    let caller = auth
        .0
        .principals
        .get(caller_subject)
        .ok_or(Denial::Forbidden)?;
    let peer = auth
        .0
        .principals
        .get(&proof.act.sub)
        .ok_or(Denial::Forbidden)?;
    if caller.actor_id.is_nil()
        || peer.actor_id.is_nil()
        || caller.actor_id == peer.actor_id
        || !caller.has_grant(target.tenant, target.organization, CALLER_READ)
        || !peer.has_grant(target.tenant, target.organization, PEER_READ)
    {
        return Err(Denial::Forbidden);
    }
    Ok((
        Scope {
            tenant: target.tenant,
            organization: target.organization,
            actor: caller.actor_id,
        },
        peer.actor_id,
    ))
}

fn principal(actor_id: Uuid, permission: &str) -> Principal {
    Principal {
        actor_id,
        grants: vec![Grant {
            tenant_id: TARGET.tenant,
            organization_id: TARGET.organization,
            permissions: vec![permission.into()],
        }],
        platform_permissions: vec![],
    }
}

fn policy() -> Auth {
    let mut auth = auth_with(HashMap::from([
        ("caller".into(), principal(CALLER_ACTOR, CALLER_READ)),
        (PROCUREMENT.into(), principal(PEER_ACTOR, PEER_READ)),
        ("other-peer".into(), principal(PEER_ACTOR, PEER_READ)),
    ]));
    let validation = &mut Arc::get_mut(&mut auth.0).unwrap().validation;
    validation.set_audience(&[AUDIENCE]);
    validation.validate_nbf = true;
    validation.leeway = 0;
    auth
}

fn claims() -> Value {
    let now = get_current_timestamp();
    json!({
        "iss": "https://issuer.example.test",
        "aud": AUDIENCE,
        "sub": "caller",
        "act": {"sub": PROCUREMENT, "client_id": "procurement"},
        "iat": now,
        "exp": now + 60,
        "cnf": {"x5t#S256": CERTIFICATE_THUMBPRINT},
        "authorization_details": [{"type": OPERATION, "target": TARGET}],
    })
}

fn sign(claims: &Value, kind: &str, key: &[u8]) -> String {
    let mut header = Header::new(Algorithm::HS256);
    header.kid = Some("test".into());
    header.typ = Some(kind.into());
    let key = EncodingKey::from_secret(key).expect("valid synthetic encoding key");
    encode(&header, claims, &key).expect("encode synthetic proof")
}

fn check(auth: &Auth, claims: &Value, target: Target) -> Result<(Scope, Uuid), Denial> {
    let token = sign(claims, "at+jwt", TEST_KEY);
    authorize_read(auth, Some(&token), Some(CERTIFICATE_THUMBPRINT), target)
}

#[test]
fn scoped_owner_read_accepts_only_the_bound_read_and_returns_both_actors() {
    let auth = policy();
    let mut claims = claims();
    let (caller, peer) = check(&auth, &claims, TARGET).ok().expect("authorized read");
    assert_eq!(
        (caller.tenant, caller.organization),
        (TARGET.tenant, TARGET.organization)
    );
    assert_eq!((caller.actor, peer), (CALLER_ACTOR, PEER_ACTOR));

    claims["aud"] = json!([AUDIENCE]);
    claims["typ"] = json!("Bearer");
    let token = sign(&claims, "JWT", TEST_KEY);
    // The certificate holder may retry the same immutable read.
    for _ in 0..2 {
        assert!(authorize_read(&auth, Some(&token), Some(CERTIFICATE_THUMBPRINT), TARGET).is_ok());
    }
    let another_allocation = Target {
        allocation: Uuid::from_u128(6),
        ..TARGET
    };
    assert!(matches!(
        authorize_read(
            &auth,
            Some(&token),
            Some(CERTIFICATE_THUMBPRINT),
            another_allocation
        ),
        Err(Denial::Forbidden)
    ));
    let mut request = HeaderMap::new();
    let mut bearer = HeaderValue::from_str(&format!("Bearer {token}")).unwrap();
    bearer.set_sensitive(true);
    request.insert(header::AUTHORIZATION, bearer);
    assert!(matches!(
        super::auth().authenticate(&request),
        Err(Denial::Unauthenticated)
    ));
}

#[test]
fn scoped_owner_read_rejects_missing_stale_or_misdirected_proof() {
    let auth = policy();
    let valid = claims();
    let now = valid["iat"].as_u64().unwrap();
    for (field, value) in [
        ("iss", json!("https://other.example.test")),
        ("aud", json!("procurement")),
        ("aud", json!([AUDIENCE, "synthetic"])),
        ("exp", json!(now - 1)),
        ("exp", json!(now + 61)),
        ("iat", json!(now + 30)),
        ("nbf", json!(now + 30)),
    ] {
        let mut invalid = valid.clone();
        invalid[field] = value;
        assert!(
            matches!(check(&auth, &invalid, TARGET), Err(Denial::Unauthenticated)),
            "{field}"
        );
    }
    for field in ["act", "cnf", "authorization_details", "iat", "exp"] {
        let mut invalid = valid.clone();
        assert!(invalid.as_object_mut().unwrap().remove(field).is_some());
        assert!(
            matches!(check(&auth, &invalid, TARGET), Err(Denial::Unauthenticated)),
            "missing {field}"
        );
    }
    assert!(matches!(
        authorize_read(&auth, None, Some(CERTIFICATE_THUMBPRINT), TARGET),
        Err(Denial::Unauthenticated)
    ));
    let token = sign(&valid, "at+jwt", TEST_KEY);
    for thumbprint in [None, Some("different-certificate")] {
        assert!(matches!(
            authorize_read(&auth, Some(&token), thumbprint, TARGET),
            Err(Denial::Unauthenticated)
        ));
    }
    for (kind, key) in [("JWT", TEST_KEY), ("at+jwt", b"untrusted-synthetic-key")] {
        let token = sign(&valid, kind, key);
        assert!(matches!(
            authorize_read(&auth, Some(&token), Some(CERTIFICATE_THUMBPRINT), TARGET),
            Err(Denial::Unauthenticated)
        ));
    }
}

#[test]
fn scoped_owner_read_rejects_confused_deputy_and_scope_substitution() {
    let mut auth = policy();
    let valid = claims();
    let other_id = json!(Uuid::from_u128(6));
    for (path, value) in [
        ("/act/sub", json!("other-peer")),
        ("/act/client_id", json!("other-client")),
        ("/sub", json!("unregistered")),
        ("/authorization_details/0/target/tenant", other_id.clone()),
        (
            "/authorization_details/0/target/organization",
            other_id.clone(),
        ),
        ("/authorization_details/0/target/order", other_id.clone()),
        ("/authorization_details/0/target/line", other_id.clone()),
        ("/authorization_details/0/target/allocation", other_id),
        (
            "/authorization_details/0/type",
            json!("inventory.buy-allocation.write"),
        ),
    ] {
        let mut invalid = valid.clone();
        *invalid.pointer_mut(path).unwrap() = value;
        assert!(
            matches!(check(&auth, &invalid, TARGET), Err(Denial::Forbidden)),
            "{path}"
        );
    }
    let mut chained = valid.clone();
    chained["act"]["act"] = json!({"sub": "prior-actor"});
    assert!(matches!(
        check(&auth, &chained, TARGET),
        Err(Denial::Unauthenticated)
    ));
    Arc::get_mut(&mut auth.0)
        .unwrap()
        .principals
        .get_mut("caller")
        .unwrap()
        .actor_id = PEER_ACTOR;
    assert!(matches!(
        check(&auth, &valid, TARGET),
        Err(Denial::Forbidden)
    ));
}

#[test]
fn scoped_owner_read_requires_each_current_grant_in_the_exact_scope() {
    let valid = claims();
    // A grant elsewhere is not transferable even when the proof matches the request.
    for (subject, other_permission) in [("caller", PEER_READ), (PROCUREMENT, CALLER_READ)] {
        for (tenant, organization) in [
            (TARGET.tenant, TARGET.organization),
            (Uuid::from_u128(6), TARGET.organization),
            (TARGET.tenant, Uuid::from_u128(6)),
        ] {
            let mut auth = policy();
            let principal = Arc::get_mut(&mut auth.0)
                .unwrap()
                .principals
                .get_mut(subject)
                .unwrap();
            let grant = &mut principal.grants[0];
            if (tenant, organization) == (TARGET.tenant, TARGET.organization) {
                grant.permissions = vec![other_permission.into()];
            }
            grant.tenant_id = tenant;
            grant.organization_id = organization;
            assert!(
                matches!(check(&auth, &valid, TARGET), Err(Denial::Forbidden)),
                "{subject}"
            );
        }
    }
}
