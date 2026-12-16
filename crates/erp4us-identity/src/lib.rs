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
/// How often the managed principals file named by `principals_file` is checked for changes.
pub const PRINCIPALS_REFRESH_INTERVAL: Duration = Duration::from_secs(1);
/// Upper bound for the managed principals file.
const MAX_PRINCIPALS_BYTES: u64 = 4 * 1024 * 1024;

/// Verifies issuer access tokens and resolves the operator-granted principal.
#[derive(Clone)]
pub struct Auth(Arc<Policy>);

struct Policy {
    jwks_path: PathBuf,
    keys: RwLock<HashMap<String, DecodingKey>>,
    last_refresh: Mutex<Instant>,
    refresh_interval: Duration,
    validation: Validation,
    principals: Principals,
}

type PrincipalMap = HashMap<String, Arc<Principal>>;

/// The principals of the policy file, replaced by the managed principals file while that
/// file exists and holds a valid list.
struct Principals {
    fixed: Arc<PrincipalMap>,
    managed: Option<Managed>,
}

/// A principals file that an owner rewrites at runtime (by writing a temporary file and
/// renaming it). A changed file is read again at most once per refresh interval; an invalid
/// file keeps the last valid list, and a removed file returns to the policy's principals.
struct Managed {
    path: PathBuf,
    refresh_interval: Duration,
    checked: Mutex<(Option<Instant>, Option<Stamp>)>,
    current: RwLock<Option<Arc<PrincipalMap>>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    modified: Option<std::time::SystemTime>,
    len: u64,
    inode: u64,
}

impl Stamp {
    fn of(path: &Path) -> Option<Self> {
        let metadata = std::fs::metadata(path).ok()?;
        #[cfg(unix)]
        let inode = std::os::unix::fs::MetadataExt::ino(&metadata);
        #[cfg(not(unix))]
        let inode = 0;
        Some(Self {
            modified: metadata.modified().ok(),
            len: metadata.len(),
            inode,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ManagedFile {
    principals: HashMap<String, Principal>,
}

fn read_managed(path: &Path) -> Option<PrincipalMap> {
    use std::io::Read;
    let mut data = Vec::new();
    File::open(path)
        .ok()?
        .take(MAX_PRINCIPALS_BYTES + 1)
        .read_to_end(&mut data)
        .ok()?;
    if data.len() as u64 > MAX_PRINCIPALS_BYTES {
        return None;
    }
    let file: ManagedFile = serde_json::from_slice(&data).ok()?;
    if file.principals.keys().any(String::is_empty) {
        return None;
    }
    Some(
        file.principals
            .into_iter()
            .map(|(subject, principal)| (subject, Arc::new(principal)))
            .collect(),
    )
}

impl Managed {
    fn new(path: PathBuf, refresh_interval: Duration) -> Self {
        let managed = Self {
            path,
            refresh_interval,
            checked: Mutex::new((None, None)),
            current: RwLock::new(None),
        };
        managed.check(true);
        managed
    }

    /// Re-read the file if it changed; `force` skips the refresh interval.
    fn check(&self, force: bool) {
        let mut checked = self.checked.lock().unwrap_or_else(PoisonError::into_inner);
        if !force
            && checked
                .0
                .is_some_and(|last| last.elapsed() < self.refresh_interval)
        {
            return;
        }
        checked.0 = Some(Instant::now());
        let stamp = Stamp::of(&self.path);
        if stamp == checked.1 && !force {
            return;
        }
        checked.1 = stamp;
        let next = match stamp {
            None => None,
            Some(_) => match read_managed(&self.path) {
                Some(principals) => Some(Arc::new(principals)),
                // Keep the last valid list; the next change is read again.
                None => return,
            },
        };
        *self.current.write().unwrap_or_else(PoisonError::into_inner) = next;
    }
}

impl Principals {
    fn get(&self, subject: &str) -> Option<Arc<Principal>> {
        if let Some(managed) = &self.managed {
            managed.check(false);
            let current = managed
                .current
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            if let Some(principals) = current {
                return principals.get(subject).cloned();
            }
        }
        self.fixed.get(subject).cloned()
    }
}

/// Why an identity policy or issuer key set could not be loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadError {
    /// The policy file is missing, unreadable or not valid policy JSON.
    Policy,
    /// The issuer, audience, a subject, the leeway or the principals file path is not acceptable.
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
            Self::PolicyValue => {
                "Invalid issuer, audience, subject, leeway or principals file configuration"
            }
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
    /// A file whose `principals` replace the ones above while it exists; read again when
    /// it changes, so that an owner can change grants without restarting the services.
    #[serde(default)]
    principals_file: Option<String>,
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
    /// The ERP actor that the operator bound to this subject.
    #[must_use]
    pub fn actor_id(&self) -> Uuid {
        self.actor_id
    }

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

/// Longest display name, in characters, taken from a token.
pub const MAX_ACTOR_NAME_CHARS: usize = 120;

#[derive(Deserialize)]
struct Claims {
    sub: String,
    #[serde(rename = "typ")]
    kind: Option<String>,
    #[serde(default)]
    name: Option<serde_json::Value>,
    #[serde(default)]
    preferred_username: Option<serde_json::Value>,
    #[serde(default)]
    email: Option<serde_json::Value>,
}

impl Claims {
    /// The first usable of `name`, `preferred_username` and `email`: a trimmed string of
    /// at most [`MAX_ACTOR_NAME_CHARS`] characters without control characters.
    fn display_name(&self) -> Option<String> {
        [&self.name, &self.preferred_username, &self.email]
            .into_iter()
            .filter_map(|claim| claim.as_ref()?.as_str())
            .map(str::trim)
            .find(|name| {
                !name.is_empty()
                    && name.chars().count() <= MAX_ACTOR_NAME_CHARS
                    && !name.chars().any(char::is_control)
            })
            .map(str::to_owned)
    }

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

/// An authorized scope and the display name the token gave for its actor.
///
/// The name is what the issuer said when the token was issued; record it with the work
/// step it labels. It is never used for authorization.
#[derive(Clone, Debug)]
pub struct NamedScope {
    pub scope: Scope,
    /// `name`, else `preferred_username`, else `email`; `None` when the token has none.
    pub actor_name: Option<String>,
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
    /// When the policy names a `principals_file`, its principals replace the policy's while
    /// the file exists; it is checked for changes at most once per
    /// [`PRINCIPALS_REFRESH_INTERVAL`].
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
        Self::load_with_intervals(
            config_path,
            jwks_path,
            refresh_interval,
            PRINCIPALS_REFRESH_INTERVAL,
        )
    }

    fn load_with_intervals(
        config_path: &str,
        jwks_path: &str,
        refresh_interval: Duration,
        principals_interval: Duration,
    ) -> Result<Self, LoadError> {
        let config: Config = read_json(Path::new(config_path)).ok_or(LoadError::Policy)?;
        let leeway = config.leeway_seconds.unwrap_or(DEFAULT_LEEWAY_SECONDS);
        if !config.issuer.starts_with("https://")
            || config.issuer.len() <= "https://".len()
            || config.audience.trim().is_empty()
            || config.principals.keys().any(|subject| subject.is_empty())
            || leeway > MAX_LEEWAY_SECONDS
            || config
                .principals_file
                .as_deref()
                .is_some_and(|path| !Path::new(path).is_absolute())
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
            principals: Principals {
                fixed: Arc::new(
                    config
                        .principals
                        .into_iter()
                        .map(|(subject, principal)| (subject, Arc::new(principal)))
                        .collect(),
                ),
                managed: config
                    .principals_file
                    .map(|path| Managed::new(PathBuf::from(path), principals_interval)),
            },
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

    /// Verify the bearer token and return the principal bound to its subject.
    pub fn authenticate(&self, headers: &HeaderMap) -> Result<Arc<Principal>, Denial> {
        self.authenticated(headers).map(|(principal, _)| principal)
    }

    fn authenticated(&self, headers: &HeaderMap) -> Result<(Arc<Principal>, Claims), Denial> {
        let (scheme, token) = one_header(headers, header::AUTHORIZATION.as_str())
            .and_then(|value| value.split_once(' '))
            .ok_or(Denial::Unauthenticated)?;
        if !scheme.eq_ignore_ascii_case("bearer") {
            return Err(Denial::Unauthenticated);
        }
        let (header, claims) = self.verified_claims::<Claims>(token)?;
        let subject = claims.access_subject(&header)?;
        let principal = self.0.principals.get(subject).ok_or(Denial::Forbidden)?;
        Ok((principal, claims))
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
        self.authorize_named(headers, permission)
            .map(|named| named.scope)
    }

    /// Like [`Auth::authorize`], and also return the actor's display name from the
    /// verified token, for commands that record who did a work step.
    pub fn authorize_named(
        &self,
        headers: &HeaderMap,
        permission: &str,
    ) -> Result<NamedScope, Denial> {
        let (principal, claims) = self.authenticated(headers)?;
        let tenant = scope_header(headers, TENANT_HEADER)?;
        let organization = scope_header(headers, ORGANIZATION_HEADER)?;
        if !principal.has_grant(tenant, organization, permission) {
            return Err(Denial::Forbidden);
        }
        Ok(NamedScope {
            scope: Scope {
                tenant,
                organization,
                actor: principal.actor_id,
            },
            actor_name: claims.display_name(),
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
