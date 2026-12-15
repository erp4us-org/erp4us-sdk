//! Tests load real policy and JWKS files and sign RS256 tokens with keys generated at test time.

use super::*;
use aws_lc_rs::{
    rand::SystemRandom,
    rsa::KeySize,
    signature::{KeyPair, RSA_PKCS1_SHA256, RsaKeyPair},
};
use axum::http::HeaderValue;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use jsonwebtoken::get_current_timestamp;
use serde_json::{Value, json};
use std::{
    fs,
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};

mod load;
mod managed;
mod platform_observation;
mod scoped_http;
mod scoped_owner_read;

const ISSUER: &str = "https://issuer.example.test";
const AUDIENCE: &str = "synthetic";
const PERMISSION: &str = "platform.runtime.read";
const ACTOR: Uuid = Uuid::from_u128(42);

/// A synthetic signing key: the one published in the test JWKS, or one the verifier never saw.
#[derive(Clone, Copy)]
enum Key {
    Trusted,
    Rotated,
    Untrusted,
}

const TEST_KEY: Key = Key::Trusted;

impl Key {
    fn pair(self) -> &'static RsaKeyPair {
        static KEYS: OnceLock<[RsaKeyPair; 3]> = OnceLock::new();
        let keys = KEYS.get_or_init(|| {
            let generate = || RsaKeyPair::generate(KeySize::Rsa2048).expect("synthetic RSA key");
            [generate(), generate(), generate()]
        });
        &keys[self as usize]
    }

    fn kid(self) -> &'static str {
        match self {
            Self::Trusted => "test",
            Self::Rotated => "rotated",
            // An attacker reusing the trusted key ID with their own key.
            Self::Untrusted => "test",
        }
    }

    fn jwk(self) -> Value {
        let public = self.pair().public_key();
        json!({
            "kty": "RSA",
            "kid": self.kid(),
            "use": "sig",
            "alg": "RS256",
            "n": B64.encode(public.modulus().big_endian_without_leading_zero()),
            "e": B64.encode(public.exponent().big_endian_without_leading_zero()),
        })
    }
}

fn jwks(keys: &[Key]) -> Value {
    json!({ "keys": keys.iter().map(|key| key.jwk()).collect::<Vec<_>>() })
}

/// Encode a JWT with an arbitrary header, signed RS256 with `key`.
fn sign_with_header(header: &Value, claims: &Value, key: Key) -> String {
    let input = format!(
        "{}.{}",
        B64.encode(header.to_string()),
        B64.encode(claims.to_string())
    );
    let pair = key.pair();
    let mut signature = vec![0; pair.public_modulus_len()];
    pair.sign(
        &RSA_PKCS1_SHA256,
        &SystemRandom::new(),
        input.as_bytes(),
        &mut signature,
    )
    .expect("sign synthetic token");
    format!("{input}.{}", B64.encode(signature))
}

fn sign(claims: &Value, kind: &str, key: Key) -> String {
    sign_with_header(
        &json!({"alg": "RS256", "typ": kind, "kid": key.kid()}),
        claims,
        key,
    )
}

fn access_claims(subject: &str) -> Value {
    json!({
        "sub": subject,
        "iss": ISSUER,
        "aud": AUDIENCE,
        "exp": get_current_timestamp() + 300,
    })
}

/// A private directory holding one policy and one JWKS file, removed on drop.
struct Files {
    dir: PathBuf,
}

impl Files {
    fn new(policy: &Value, jwks: &Value) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "erp4us-identity-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        let files = Self { dir };
        files.write_policy(policy);
        files.write_jwks(jwks);
        files
    }

    fn policy(&self) -> PathBuf {
        self.dir.join("policy.json")
    }

    fn jwks(&self) -> PathBuf {
        self.dir.join("jwks.json")
    }

    fn write_policy(&self, policy: &Value) {
        fs::write(self.policy(), policy.to_string()).unwrap();
    }

    fn write_jwks(&self, jwks: &Value) {
        fs::write(self.jwks(), jwks.to_string()).unwrap();
    }

    fn load(&self, refresh_interval: Duration) -> Result<Auth, LoadError> {
        Auth::load_with_interval(
            self.policy().to_str().unwrap(),
            self.jwks().to_str().unwrap(),
            refresh_interval,
        )
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn policy_json(principals: &HashMap<String, Principal>) -> Value {
    json!({ "issuer": ISSUER, "audience": AUDIENCE, "principals": principals })
}

/// Load `policy` through the public loader, then drop the files.
fn load_policy(policy: &Value) -> Auth {
    Files::new(policy, &jwks(&[Key::Trusted]))
        .load(JWKS_REFRESH_INTERVAL)
        .expect("load synthetic policy")
}

fn auth_with(principals: HashMap<String, Principal>) -> Auth {
    load_policy(&policy_json(&principals))
}

fn auth() -> Auth {
    auth_with(HashMap::from([
        (
            "platform".into(),
            Principal {
                actor_id: ACTOR,
                grants: vec![],
                platform_permissions: vec![PERMISSION.into()],
            },
        ),
        (
            "scoped".into(),
            Principal {
                actor_id: Uuid::from_u128(43),
                grants: vec![Grant {
                    tenant_id: Uuid::from_u128(1),
                    organization_id: Uuid::from_u128(2),
                    permissions: vec![PERMISSION.into()],
                }],
                platform_permissions: vec![],
            },
        ),
    ]))
}

/// Change a policy principal of an `Auth` that nothing else shares.
fn principal_mut<'a>(auth: &'a mut Auth, subject: &str) -> &'a mut Principal {
    let policy = Arc::get_mut(&mut auth.0).unwrap();
    let principals = Arc::get_mut(&mut policy.principals.fixed).unwrap();
    Arc::get_mut(principals.get_mut(subject).unwrap()).unwrap()
}

fn bearer(token: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::AUTHORIZATION,
        HeaderValue::from_str(&format!("Bearer {token}")).expect("valid header"),
    );
    headers
}

fn headers(subject: &str, key: Key) -> HeaderMap {
    bearer(&sign(&access_claims(subject), "at+jwt", key))
}

#[test]
fn platform_actor_preserves_existing_authorization_and_returns_policy_actor() {
    let auth = auth();
    let headers = headers("platform", TEST_KEY);
    assert!(matches!(auth.platform_actor(&headers, PERMISSION), Ok(actor) if actor == ACTOR));
    assert!(auth.authorize_platform(&headers, PERMISSION).is_ok());
    assert!(matches!(
        auth.platform_actor(&headers, "platform.logs.read"),
        Err(Denial::Forbidden)
    ));
}

#[test]
fn platform_actor_rejects_scoped_grants_and_invalid_credentials() {
    let auth = auth();
    assert!(matches!(
        auth.platform_actor(&headers("scoped", TEST_KEY), PERMISSION),
        Err(Denial::Forbidden)
    ));
    assert!(matches!(
        auth.platform_actor(&headers("unknown", TEST_KEY), PERMISSION),
        Err(Denial::Forbidden)
    ));
    assert!(matches!(
        auth.platform_actor(&headers("platform", Key::Untrusted), PERMISSION),
        Err(Denial::Unauthenticated)
    ));
    assert!(matches!(
        auth.platform_actor(&HeaderMap::new(), PERMISSION),
        Err(Denial::Unauthenticated)
    ));
}
