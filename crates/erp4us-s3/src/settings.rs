use std::{
    fmt,
    fs::{self, File},
    io::Read,
    path::Path,
    time::Duration,
};
use zeroize::Zeroizing;

const SECRET_FILE_LIMIT: u64 = 4096;

/// Trusted operator settings, resolved by the owning service at startup.
/// Plain HTTP requires a private trusted network; use HTTPS across networks
/// that are not trusted. The endpoint must never come from request data.
pub struct Settings<'a> {
    pub endpoint: &'a str,
    pub bucket: &'a str,
    pub region: &'a str,
    pub access_key_id: &'a str,
    pub secret_access_key_file: &'a Path,
    pub max_object_bytes: usize,
    pub connect_timeout: Duration,
    pub operation_timeout: Duration,
}

/// Invalid startup configuration. Values and underlying I/O errors are redacted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigError {
    Endpoint,
    Bucket,
    Region,
    AccessKey,
    SecretFile,
    Limits,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Endpoint => "S3 endpoint must be an HTTP(S) origin",
            Self::Bucket => "Invalid S3 bucket name",
            Self::Region => "Invalid S3 region",
            Self::AccessKey => "Invalid S3 access key ID",
            Self::SecretFile => "Invalid or unreadable S3 secret file",
            Self::Limits => "Invalid S3 byte limit or timeout",
        })
    }
}

impl std::error::Error for ConfigError {}

impl Settings<'_> {
    pub(crate) fn validate(&self) -> Result<&str, ConfigError> {
        let endpoint = self.endpoint.trim_end_matches('/');
        if !valid_origin(endpoint) {
            return Err(ConfigError::Endpoint);
        }
        if !(3..=63).contains(&self.bucket.len())
            || !self.bucket.bytes().all(|byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"-.".contains(&byte)
            })
        {
            return Err(ConfigError::Bucket);
        }
        if self.region.is_empty()
            || !self
                .region
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        {
            return Err(ConfigError::Region);
        }
        if self.access_key_id.is_empty()
            || !self
                .access_key_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
        {
            return Err(ConfigError::AccessKey);
        }
        if self.max_object_bytes == 0
            || self.connect_timeout.is_zero()
            || self.operation_timeout.is_zero()
            || self.connect_timeout > self.operation_timeout
        {
            return Err(ConfigError::Limits);
        }
        Ok(endpoint)
    }

    pub(crate) fn read_secret(&self) -> Result<Zeroizing<String>, ConfigError> {
        let path = self.secret_access_key_file;
        let invalid = |_| ConfigError::SecretFile;
        if !fs::metadata(path).map_err(invalid)?.is_file() {
            return Err(ConfigError::SecretFile);
        }
        let mut secret = Zeroizing::new(String::new());
        File::open(path)
            .map_err(invalid)?
            .take(SECRET_FILE_LIMIT + 1)
            .read_to_string(&mut secret)
            .map_err(invalid)?;
        if secret.len() as u64 > SECRET_FILE_LIMIT || secret.trim().is_empty() {
            return Err(ConfigError::SecretFile);
        }
        Ok(secret)
    }
}

fn valid_origin(endpoint: &str) -> bool {
    let Some(authority) = endpoint
        .strip_prefix("http://")
        .or_else(|| endpoint.strip_prefix("https://"))
    else {
        return false;
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    };
    !host.is_empty()
        && host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-.".contains(&byte))
        && port.is_none_or(|port| {
            !port.is_empty()
                && port.len() <= 5
                && port.bytes().all(|byte| byte.is_ascii_digit())
                && port.parse::<u16>().is_ok_and(|value| value != 0)
        })
}
