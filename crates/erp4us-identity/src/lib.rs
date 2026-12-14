use axum::http::{HeaderMap, StatusCode, header};
use jsonwebtoken::{
    Algorithm, DecodingKey, Header, Validation, decode, decode_header,
    jwk::{AlgorithmParameters, JwkSet, KeyAlgorithm, KeyOperations, PublicKeyUse},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fmt,
    fs::File,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError, RwLock},
    time::{Duration, Instant},
};
use uuid::Uuid;

/// Clock skew tolerated for `exp` and `nbf` unless the policy sets `leeway_seconds`.
pub const DEFAULT_LEEWAY_SECONDS: u64 = 60;
/// Upper bound for a configured clock-skew tolerance.
pub const MAX_LEEWAY_SECONDS: u64 = 300;
/// Minimum time between two JWKS reloads triggered by an unknown key ID.
pub const JWKS_REFRESH_INTERVAL: Duration = Duration::from_secs(30);

/// Verifies issuer access tokens and resolves the operator-granted principal.
#[derive(Clone)]
pub struct Auth(Arc<Policy>);

struct Policy {
    jwks_path: PathBuf,
    keys: RwLock<HashMap<String, DecodingKey>>,
    last_refresh: Mutex<Instant>,
    refresh_interval: Duration,
    validation: Validation,
    principals: HashMap<String, Principal>,
}

/// Why an identity policy or issuer key set could not be loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadError {
    /// The policy file is missing, unreadable or not valid policy JSON.
    Policy,
    /// The issuer, audience, a subject or the leeway is not acceptable.
    PolicyValue,
    /// The JWKS file is missing, unreadable or not a JSON Web Key Set.
    Jwks,
    /// An RS256 signing key has no key ID.
    KeyWithoutId,
    /// An RS256 signing key could not be used.
    InvalidKey,
    /// Two RS256 signing keys share a key ID.
    DuplicateKeyId,
    /// The JWKS holds no usable RS256 signing key.
    NoSigningKeys,
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Policy => "Invalid identity policy",
            Self::PolicyValue => "Invalid issuer, audience, subject or leeway configuration",
            Self::Jwks => "Invalid issuer JWKS",
            Self::KeyWithoutId => "An issuer signing key has no key ID",
            Self::InvalidKey => "Invalid issuer signing key",
            Self::DuplicateKeyId => "Duplicate issuer signing key ID",
            Self::NoSigningKeys => "No RS256 issuer signing keys",
        })
    }
}

impl std::error::Error for LoadError {}

impl From<LoadError> for io::Error {
    fn from(error: LoadError) -> Self {
        io::Error::other(error)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    issuer: String,
    audience: String,
    #[serde(default)]
    leeway_seconds: Option<u64>,
    principals: HashMap<String, Principal>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Principal {
    actor_id: Uuid,
    grants: Vec<Grant>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    platform_permissions: Vec<String>,
}

impl Principal {
    fn has_grant(&self, tenant: Uuid, organization: Uuid, permission: &str) -> bool {
        self.grants.iter().any(|grant| {
            grant.tenant_id == tenant
                && grant.organization_id == organization
                && grant
                    .permissions
                    .iter()
                    .any(|allowed| allowed == permission)
        })
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    tenant_id: Uuid,
    organization_id: Uuid,
    permissions: Vec<String>,
}

/// An actor and scope established by a verified access token and an operator grant.
#[derive(Clone, Copy, Debug)]
pub struct Scope {
    pub tenant: Uuid,
    pub organization: Uuid,
    pub actor: Uuid,
}

#[derive(Deserialize)]
struct Claims {
    sub: String,
    #[serde(rename = "typ")]
    kind: Option<String>,
}

impl Claims {
    fn access_subject(&self, header: &Header) -> Result<&str, Denial> {
        let access_token = match header.typ.as_deref() {
            Some("at+jwt" | "application/at+jwt") => true,
            Some("JWT") => self.kind.as_deref() == Some("Bearer"),
            _ => false,
        };
        if !access_token || self.sub.is_empty() {
            return Err(Denial::Unauthenticated);
        }
        Ok(&self.sub)
    }
}

/// Why a request was not authorized.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Denial {
    Unauthenticated,
    InvalidScope,
    Forbidden,
}

impl Denial {
    /// Map a scoped HTTP denial to the status used by status-only owner handlers.
    ///
    /// Use with [`Auth::authorize`]. The owner still selects the operation's
    /// permission and controls validation, response bodies and headers.
    #[must_use]
    pub fn scoped_http_status(self) -> StatusCode {
        match self {
            Self::Unauthenticated => StatusCode::UNAUTHORIZED,
            Self::InvalidScope => StatusCode::BAD_REQUEST,
            Self::Forbidden => StatusCode::FORBIDDEN,
        }
    }
}

impl fmt::Display for Denial {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Unauthenticated => "missing or invalid access token",
            Self::InvalidScope => "missing or invalid tenant or organization selector",
            Self::Forbidden => "no grant for this operation",
        })
    }
}

impl std::error::Error for Denial {}

pub const TENANT_HEADER: &str = "x-erp4us-tenant";
pub const ORGANIZATION_HEADER: &str = "x-erp4us-organization";

impl Auth {
    /// Load the identity policy and the issuer JWKS.
    ///
    /// The returned [`io::Error`] wraps a [`LoadError`]; use [`Auth::try_load`] for the typed error.
    pub fn load(config_path: &str, jwks_path: &str) -> io::Result<Self> {
        Ok(Self::try_load(config_path, jwks_path)?)
    }

    /// Load the identity policy and the issuer JWKS.
    ///
    /// When a token names an unknown key ID, the JWKS file is read again (at most once per
    /// [`JWKS_REFRESH_INTERVAL`]), so a rotated issuer key is picked up without a restart.
    pub fn try_load(config_path: &str, jwks_path: &str) -> Result<Self, LoadError> {
        Self::load_with_interval(config_path, jwks_path, JWKS_REFRESH_INTERVAL)
    }

    fn load_with_interval(
        config_path: &str,
        jwks_path: &str,
        refresh_interval: Duration,
    ) -> Result<Self, LoadError> {
        let config: Config = read_json(Path::new(config_path)).ok_or(LoadError::Policy)?;
        let leeway = config.leeway_seconds.unwrap_or(DEFAULT_LEEWAY_SECONDS);
        if !config.issuer.starts_with("https://")
            || config.issuer.len() <= "https://".len()
            || config.audience.trim().is_empty()
            || config.principals.keys().any(|subject| subject.is_empty())
            || leeway > MAX_LEEWAY_SECONDS
        {
            return Err(LoadError::PolicyValue);
        }
        let jwks_path = PathBuf::from(jwks_path);
        let keys = read_keys(&jwks_path)?;
        let mut validation = Validation::new(Algorithm::RS256);
        validation.set_issuer(&[config.issuer]);
        validation.set_audience(&[config.audience]);
        validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
        validation.validate_nbf = true;
        validation.leeway = leeway;
        Ok(Self(Arc::new(Policy {
            jwks_path,
            keys: RwLock::new(keys),
            last_refresh: Mutex::new(Instant::now()),
            refresh_interval,
            validation,
            principals: config.principals,
        })))
    }

    /// Re-read the JWKS file if the last attempt is older than the refresh interval.
    /// A key set that fails to load leaves the current keys in place.
    fn refresh_keys(&self) {
        let mut last = self
            .0
            .last_refresh
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if last.elapsed() < self.0.refresh_interval {
            return;
        }
        *last = Instant::now();
        if let Ok(keys) = read_keys(&self.0.jwks_path) {
            *self.0.keys.write().unwrap_or_else(PoisonError::into_inner) = keys;
        }
    }

    pub fn authenticate(&self, headers: &HeaderMap) -> Result<&Principal, Denial> {
        let (scheme, token) = one_header(headers, header::AUTHORIZATION.as_str())
            .and_then(|value| value.split_once(' '))
            .ok_or(Denial::Unauthenticated)?;
        if !scheme.eq_ignore_ascii_case("bearer") {
            return Err(Denial::Unauthenticated);
        }
        let (header, claims) = self.verified_claims::<Claims>(token)?;
        let subject = claims.access_subject(&header)?;
        self.0.principals.get(subject).ok_or(Denial::Forbidden)
    }

    fn verified_claims<T: serde::de::DeserializeOwned>(
        &self,
        token: &str,
    ) -> Result<(Header, T), Denial> {
        if token.len() > 8192 {
            return Err(Denial::Unauthenticated);
        }
        let header = decode_header(token).map_err(|_| Denial::Unauthenticated)?;
        let kid = header.kid.as_deref().ok_or(Denial::Unauthenticated)?;
        if !self.known_key(kid) {
            self.refresh_keys();
        }
        let keys = self.0.keys.read().unwrap_or_else(PoisonError::into_inner);
        let key = keys.get(kid).ok_or(Denial::Unauthenticated)?;
        let claims = decode::<T>(token, key, &self.0.validation)
            .map_err(|_| Denial::Unauthenticated)?
            .claims;
        Ok((header, claims))
    }

    fn known_key(&self, kid: &str) -> bool {
        self.0
            .keys
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .contains_key(kid)
    }

    pub fn authorize(&self, headers: &HeaderMap, permission: &str) -> Result<Scope, Denial> {
        let principal = self.authenticate(headers)?;
        let tenant = scope_header(headers, TENANT_HEADER)?;
        let organization = scope_header(headers, ORGANIZATION_HEADER)?;
        if !principal.has_grant(tenant, organization, permission) {
            return Err(Denial::Forbidden);
        }
        Ok(Scope {
            tenant,
            organization,
            actor: principal.actor_id,
        })
    }

    pub fn authorize_platform(&self, headers: &HeaderMap, permission: &str) -> Result<(), Denial> {
        self.platform_actor(headers, permission).map(|_| ())
    }

    /// Return the verified actor for an explicit platform permission.
    /// Tenant and organization grants do not authorize platform operations.
    pub fn platform_actor(&self, headers: &HeaderMap, permission: &str) -> Result<Uuid, Denial> {
        let principal = self.authenticate(headers)?;
        principal
            .platform_permissions
            .iter()
            .any(|grant| grant == permission)
            .then_some(principal.actor_id)
            .ok_or(Denial::Forbidden)
    }
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    let file = File::open(path).ok()?;
    serde_json::from_reader(io::BufReader::new(file)).ok()
}

fn read_keys(path: &Path) -> Result<HashMap<String, DecodingKey>, LoadError> {
    let jwks: JwkSet = read_json(path).ok_or(LoadError::Jwks)?;
    let mut keys = HashMap::new();
    for jwk in jwks.keys {
        if !matches!(jwk.algorithm, AlgorithmParameters::RSA(_))
            || !matches!(jwk.common.key_algorithm, None | Some(KeyAlgorithm::RS256))
            || !matches!(
                jwk.common.public_key_use,
                None | Some(PublicKeyUse::Signature)
            )
            || jwk
                .common
                .key_operations
                .as_ref()
                .is_some_and(|ops| !ops.contains(&KeyOperations::Verify))
        {
            continue;
        }
        let kid = jwk
            .common
            .key_id
            .as_deref()
            .filter(|id| !id.is_empty())
            .ok_or(LoadError::KeyWithoutId)?;
        let key = DecodingKey::from_jwk(&jwk).map_err(|_| LoadError::InvalidKey)?;
        if keys.insert(kid.to_owned(), key).is_some() {
            return Err(LoadError::DuplicateKeyId);
        }
    }
    if keys.is_empty() {
        return Err(LoadError::NoSigningKeys);
    }
    Ok(keys)
}

fn one_header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

fn scope_header(headers: &HeaderMap, name: &str) -> Result<Uuid, Denial> {
    one_header(headers, name)
        .and_then(|value| Uuid::try_parse(value).ok())
        .ok_or(Denial::InvalidScope)
}

#[cfg(test)]
mod tests;
