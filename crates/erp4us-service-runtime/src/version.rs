//! `GET /v1/version`: the build a service runs, answered the same way by every service.
//!
//! The image build bakes the source commit and build time into the environment
//! (`ERP4US_BUILD_COMMIT`, `ERP4US_BUILD_DATE`). Values that are missing or malformed are
//! reported as null; nothing is guessed.

use axum::{Json, Router, http::header, routing::get};
use serde::{Deserialize, Serialize};

pub const PATH: &str = "/v1/version";
pub const COMMIT_VAR: &str = "ERP4US_BUILD_COMMIT";
pub const BUILT_AT_VAR: &str = "ERP4US_BUILD_DATE";

/// The body of `GET /v1/version`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Version {
    /// The service ID, e.g. `sales`.
    pub service: String,
    /// The full Git commit of the source the image was built from.
    pub commit: Option<String>,
    /// UTC build time as `YYYY-MM-DDTHH:MM:SSZ`.
    pub built_at: Option<String>,
}

impl Version {
    /// Keeps only well-formed values.
    pub fn new(service: &str, commit: Option<&str>, built_at: Option<&str>) -> Self {
        Self {
            service: service.to_owned(),
            commit: commit
                .filter(|value| valid_commit(value))
                .map(str::to_owned),
            built_at: built_at
                .filter(|value| valid_time(value))
                .map(str::to_owned),
        }
    }

    /// The build baked into this process's image.
    pub fn from_env(service: &str) -> Self {
        let read = |name| std::env::var(name).ok();
        Self::new(
            service,
            read(COMMIT_VAR).as_deref(),
            read(BUILT_AT_VAR).as_deref(),
        )
    }

    /// For callers that read another service's answer: every field is well-formed.
    pub fn is_valid(&self) -> bool {
        valid_service(&self.service)
            && self.commit.as_deref().is_none_or(valid_commit)
            && self.built_at.as_deref().is_none_or(valid_time)
    }
}

/// The `GET /v1/version` route for `service`, to merge into the service's router.
pub fn router<S: Clone + Send + Sync + 'static>(service: &str) -> Router<S> {
    let version = Version::from_env(service);
    Router::new().route(
        PATH,
        get(move || {
            let version = version.clone();
            async move { ([(header::CACHE_CONTROL, "no-store")], Json(version)) }
        }),
    )
}

fn valid_service(value: &str) -> bool {
    let mut bytes = value.bytes();
    value.len() <= 63
        && bytes.next().is_some_and(|b| b.is_ascii_lowercase())
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn valid_commit(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn valid_time(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 20
        && bytes.iter().enumerate().all(|(i, b)| match i {
            4 | 7 => *b == b'-',
            10 => *b == b'T',
            13 | 16 => *b == b':',
            19 => *b == b'Z',
            _ => b.is_ascii_digit(),
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use tower::ServiceExt;

    const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

    #[test]
    fn keeps_only_well_formed_values() {
        let version = Version::new("sales", Some(COMMIT), Some("2026-12-15T09:30:00Z"));
        assert!(version.is_valid());
        assert_eq!(version.commit.as_deref(), Some(COMMIT));
        for (commit, built_at) in [
            ("0123456", "2026-12-15"),
            (
                "0123456789ABCDEF0123456789ABCDEF01234567",
                "2026-12-15T09:30:00+01:00",
            ),
            ("", ""),
        ] {
            let version = Version::new("sales", Some(commit), Some(built_at));
            assert_eq!((version.commit, version.built_at), (None, None));
        }
        assert!(!Version::new("Sales", None, None).is_valid());
        let forged = Version {
            service: "sales".into(),
            commit: Some("main".into()),
            built_at: None,
        };
        assert!(!forged.is_valid());
    }

    #[tokio::test]
    async fn serves_the_build_without_caching() {
        let response = router::<()>("sales")
            .oneshot(axum::http::Request::get(PATH).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        let version: Version = serde_json::from_slice(&body).unwrap();
        assert_eq!(version.service, "sales");
        assert!(version.is_valid());
    }
}
