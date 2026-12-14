//! Bounded service identity for owner-controlled, internal diagnostics.

use semver::Version;
use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

pub const SERVICE_VERSION_HEADER: &str = "x-erp4us-service-version";
const MAX_SDK_JSON_BYTES: usize = 16 * 1024;
const MAX_SDK_CRATES: usize = 64;
const MAX_CONTRACT_VERSIONS: usize = 32;
const MAX_UNIX_MS: u64 = 253_402_300_799_999; // End of year 9999 UTC.

/// Values from the service build; pass the caller's `env!("CARGO_PKG_VERSION")`.
/// Optional values must be injected explicitly by the trusted build process.
pub struct BuildMetadata<'a> {
    pub package_version: &'a str,
    pub git_sha: Option<&'a str>,
    pub built_at_unix_ms: Option<&'a str>,
    pub sdk_crates_json: Option<&'a str>,
}

/// An owner-declared contract ID and exact supported version. Declare separate
/// IDs for separate axes, including NATS protocol and payload schema.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct SupportedContract<'a> {
    pub id: &'a str,
    pub version: &'a str,
}

#[derive(Debug, Eq, PartialEq, thiserror::Error)]
pub enum MetadataError {
    #[error("invalid service metadata ID")]
    ServiceId,
    #[error("invalid service package version")]
    PackageVersion,
    #[error("invalid supported contract versions")]
    SupportedContracts,
}

/// Capture once at entry point and reuse the same value for the process lifetime.
/// Serialize only on an owner-approved internal surface. Optional unknowns are
/// serialized as null. No environment, Git or filesystem inspection occurs.
#[derive(Debug, Serialize)]
pub struct ServiceMetadata<'a> {
    service_id: &'a str,
    service_version: &'a str,
    build_git_sha: Option<&'a str>,
    built_at_unix_ms: Option<u64>,
    started_at_unix_ms: Option<u64>,
    supported_contracts: &'a [SupportedContract<'a>],
    sdk_crates: Option<Vec<SdkCrate>>,
}

impl<'a> ServiceMetadata<'a> {
    pub fn capture(
        service_id: &'a str,
        build: BuildMetadata<'a>,
        supported_contracts: &'a [SupportedContract<'a>],
    ) -> Result<Self, MetadataError> {
        let started_at_unix_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok())
            .filter(|millis| *millis <= MAX_UNIX_MS);
        if !valid_id(service_id, false) {
            return Err(MetadataError::ServiceId);
        }
        checked_version(build.package_version).ok_or(MetadataError::PackageVersion)?;
        if supported_contracts.len() > MAX_CONTRACT_VERSIONS
            || supported_contracts.iter().enumerate().any(|(i, entry)| {
                !valid_id(entry.id, true)
                    || checked_version(entry.version).is_none()
                    || supported_contracts[..i].contains(entry)
            })
        {
            return Err(MetadataError::SupportedContracts);
        }
        Ok(Self {
            service_id,
            service_version: build.package_version,
            build_git_sha: build.git_sha.filter(|sha| valid_sha(sha)),
            built_at_unix_ms: build
                .built_at_unix_ms
                .filter(|value| value.len() <= 15 && value.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|value| value.parse::<u64>().ok())
                .filter(|millis| *millis <= MAX_UNIX_MS),
            started_at_unix_ms,
            supported_contracts,
            sdk_crates: build.sdk_crates_json.and_then(parse_sdk_crates),
        })
    }

    pub fn service_id(&self) -> &str {
        self.service_id
    }

    pub fn service_version(&self) -> &str {
        self.service_version
    }

    pub fn sdk_crates(&self) -> Option<&[SdkCrate]> {
        self.sdk_crates.as_deref()
    }

    /// Version suitable for the existing private readiness header consumed by
    /// Diagnostics. Pre-releases and build suffixes are kept in full metadata
    /// and omitted from this numeric-release-only header.
    pub fn readiness_version(&self) -> Option<&str> {
        let version = checked_version(self.service_version)?;
        (self.service_version.len() <= 32 && version.pre.is_empty() && version.build.is_empty())
            .then_some(self.service_version)
    }
}

#[derive(Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SdkCrate {
    name: String,
    version: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    git_revision: Option<String>,
}

impl SdkCrate {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn git_revision(&self) -> Option<&str> {
        self.git_revision.as_deref()
    }
}

fn parse_sdk_crates(json: &str) -> Option<Vec<SdkCrate>> {
    if json.len() > MAX_SDK_JSON_BYTES {
        return None;
    }
    let mut crates: Vec<SdkCrate> = serde_json::from_str(json).ok()?;
    if crates.len() > MAX_SDK_CRATES
        || crates.iter().any(|entry| {
            !entry.name.starts_with("erp4us-")
                || !valid_id(&entry.name, false)
                || checked_version(&entry.version).is_none()
                || !entry.git_revision.as_deref().is_none_or(valid_sha)
        })
    {
        return None;
    }
    crates.sort_unstable();
    crates.is_sorted_by(|a, b| a < b).then_some(crates)
}

fn valid_id(id: &str, allow_dot: bool) -> bool {
    let mut bytes = id.bytes();
    id.len() <= 63
        && bytes.next().is_some_and(|b| b.is_ascii_lowercase())
        && bytes.all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || (allow_dot && b == b'.')
        })
}

fn checked_version(value: &str) -> Option<Version> {
    (value.len() <= 64).then_some(())?;
    Version::parse(value).ok()
}

fn valid_sha(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
