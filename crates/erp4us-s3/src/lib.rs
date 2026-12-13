//! Bounded, path-style S3 transport for an operator-configured private bucket.
//!
//! The caller authorizes the operation and supplies the exact object key. This
//! crate does not interpret scope, generate keys, or verify domain integrity.

use aws_sdk_s3::{
    Client,
    config::{
        BehaviorVersion, Credentials, Region, RequestChecksumCalculation,
        ResponseChecksumValidation, http::HttpResponse, retry::RetryConfig, timeout::TimeoutConfig,
    },
    error::SdkError,
    primitives::ByteStream,
};
use std::{fmt, time::Duration};

mod response;
mod settings;
use response::BoundResponse;
pub use settings::{ConfigError, Settings};

/// Redacted operation outcomes. Failed or cancelled writes may have committed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageError {
    NotFound,
    PreconditionFailed,
    TooLarge,
    Timeout,
    Unavailable,
}

impl fmt::Display for StorageError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::NotFound => "S3 object not found",
            Self::PreconditionFailed => "S3 write precondition failed",
            Self::TooLarge => "S3 object exceeds the configured byte limit",
            Self::Timeout => "S3 operation timed out",
            Self::Unavailable => "S3 operation unavailable",
        })
    }
}

impl std::error::Error for StorageError {}

/// PUT semantics selected for each operation. Each request is attempted once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PutMode {
    Unconditional,
    /// Send `If-None-Match: *`. Some stores ignore this precondition.
    IfAbsent,
}

/// Transport bound to one configured endpoint, region, credential and bucket.
pub struct Storage {
    client: Client,
    bucket: String,
    max_object_bytes: usize,
    operation_timeout: Duration,
}

impl fmt::Debug for Storage {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("Storage").finish_non_exhaustive()
    }
}

impl Storage {
    /// Read the operator's secret file and configure the transport at startup.
    pub fn from_secret_file(settings: &Settings<'_>) -> Result<Self, ConfigError> {
        let endpoint = settings.validate()?;
        let secret = settings.read_secret()?;
        let config = aws_sdk_s3::Config::builder()
            .behavior_version(BehaviorVersion::latest())
            .endpoint_url(endpoint)
            .region(Region::new(settings.region.to_owned()))
            .credentials_provider(Credentials::new(
                settings.access_key_id,
                secret.trim(),
                None,
                None,
                "erp4us-s3",
            ))
            .force_path_style(true)
            // Preserve compatibility with stores that do not support the
            // optional AWS checksum headers or trailers.
            .request_checksum_calculation(RequestChecksumCalculation::WhenRequired)
            .response_checksum_validation(ResponseChecksumValidation::WhenRequired)
            .retry_config(RetryConfig::standard().with_max_attempts(1))
            .timeout_config(
                TimeoutConfig::builder()
                    .connect_timeout(settings.connect_timeout)
                    .operation_timeout(settings.operation_timeout)
                    .build(),
            )
            .build();
        Ok(Self {
            client: Client::from_conf(config),
            bucket: settings.bucket.to_owned(),
            max_object_bytes: settings.max_object_bytes,
            operation_timeout: settings.operation_timeout,
        })
    }

    /// Probe the configured bucket with `HEAD`, without writing an object.
    pub async fn ping(&self) -> Result<(), StorageError> {
        self.client
            .head_bucket()
            .bucket(&self.bucket)
            .customize()
            .interceptor(BoundResponse::Metadata)
            .send()
            .await
            .map(drop)
            .map_err(|error| failure(&error))
    }

    /// Send exactly the supplied bytes with the selected PUT semantics.
    pub async fn put(
        &self,
        key: &str,
        content_type: &str,
        body: Vec<u8>,
        mode: PutMode,
    ) -> Result<(), StorageError> {
        if body.len() > self.max_object_bytes {
            return Err(StorageError::TooLarge);
        }
        let mut request = self
            .client
            .put_object()
            .bucket(&self.bucket)
            .key(key)
            .content_type(content_type)
            .body(ByteStream::from(body));
        if mode == PutMode::IfAbsent {
            request = request.if_none_match("*");
        }
        request
            .customize()
            .interceptor(BoundResponse::Metadata)
            .send()
            .await
            .map(drop)
            .map_err(|error| {
                if mode == PutMode::IfAbsent && status(&error) == Some(412) {
                    StorageError::PreconditionFailed
                } else {
                    failure(&error)
                }
            })
    }

    /// Read a complete object, bounding both its size and the time to read it.
    pub async fn get(&self, key: &str) -> Result<Vec<u8>, StorageError> {
        // The SDK operation timeout stops at response headers for a streaming GET.
        tokio::time::timeout(self.operation_timeout, self.read_bytes(key))
            .await
            .map_err(|_| StorageError::Timeout)?
    }

    async fn read_bytes(&self, key: &str) -> Result<Vec<u8>, StorageError> {
        let output = self
            .client
            .get_object()
            .bucket(&self.bucket)
            .key(key)
            .customize()
            .interceptor(BoundResponse::Object)
            .send()
            .await
            .map_err(|error| {
                if status(&error) == Some(404) {
                    StorageError::NotFound
                } else {
                    failure(&error)
                }
            })?;
        if output.content_length().is_some_and(|length| {
            usize::try_from(length).map_or(true, |length| length > self.max_object_bytes)
        }) {
            return Err(StorageError::TooLarge);
        }
        let mut body = output.body;
        let mut bytes = Vec::new();
        while let Some(chunk) = body
            .try_next()
            .await
            .map_err(|_| StorageError::Unavailable)?
        {
            if chunk.len() > self.max_object_bytes - bytes.len() {
                return Err(StorageError::TooLarge);
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }

    /// Delete one key. An absent key (including HTTP 404) is accepted.
    pub async fn delete(&self, key: &str) -> Result<(), StorageError> {
        match self
            .client
            .delete_object()
            .bucket(&self.bucket)
            .key(key)
            .customize()
            .interceptor(BoundResponse::Metadata)
            .send()
            .await
        {
            Ok(_) => Ok(()),
            Err(error) if status(&error) == Some(404) => Ok(()),
            Err(error) => Err(failure(&error)),
        }
    }
}

fn status<E>(error: &SdkError<E, HttpResponse>) -> Option<u16> {
    match error {
        SdkError::ServiceError(error) => Some(error.raw().status().as_u16()),
        _ => None,
    }
}

fn failure<E>(error: &SdkError<E, HttpResponse>) -> StorageError {
    match error {
        SdkError::TimeoutError(_) => StorageError::Timeout,
        SdkError::DispatchFailure(error) if error.is_timeout() => StorageError::Timeout,
        _ => StorageError::Unavailable,
    }
}
