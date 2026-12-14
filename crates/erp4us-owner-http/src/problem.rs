//! One error format for every service: RFC 9457 problem details (`application/problem+json`).
//!
//! Handlers may return a [`Problem`] directly. Handlers that return a bare status code are
//! covered by [`fill_empty_errors`], which a service installs once on its router:
//!
//! ```ignore
//! let app = router.layer(axum::middleware::map_response(erp4us_owner_http::problem::fill_empty_errors));
//! ```

use axum::{
    body::{Body, HttpBody},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};

/// Media type of a problem details body.
pub const CONTENT_TYPE: &str = "application/problem+json";

/// The default problem type: the status code says everything (RFC 9457, section 4.2.1).
pub const ABOUT_BLANK: &str = "about:blank";

/// An error response body with `type`, `title`, `status` and an optional `detail`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Problem {
    /// A URI naming the problem type, or [`ABOUT_BLANK`].
    #[serde(rename = "type")]
    pub kind: String,
    /// A short summary of the problem type; for [`ABOUT_BLANK`] the HTTP reason phrase.
    pub title: String,
    /// The HTTP status code.
    pub status: u16,
    /// What went wrong in this occurrence, safe to show to the person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl Problem {
    /// A problem of type [`ABOUT_BLANK`] titled with the status's reason phrase.
    #[must_use]
    pub fn new(status: StatusCode) -> Self {
        Self {
            kind: ABOUT_BLANK.to_owned(),
            title: status.canonical_reason().unwrap_or("Error").to_owned(),
            status: status.as_u16(),
            detail: None,
        }
    }

    /// Add an explanation of this occurrence. Never put secrets or internal errors here.
    #[must_use]
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// Name a specific problem type with its own title.
    #[must_use]
    pub fn with_type(mut self, kind: impl Into<String>, title: impl Into<String>) -> Self {
        self.kind = kind.into();
        self.title = title.into();
        self
    }

    fn status_code(&self) -> StatusCode {
        StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
    }
}

impl IntoResponse for Problem {
    fn into_response(self) -> Response {
        let status = self.status_code();
        let body = serde_json::to_vec(&self).unwrap_or_default();
        let mut response = (status, body).into_response();
        response
            .headers_mut()
            .insert(header::CONTENT_TYPE, HeaderValue::from_static(CONTENT_TYPE));
        response
    }
}

/// Response mapper for `axum::middleware::map_response`: an error response (4xx or 5xx)
/// without a body gets a [`Problem`] body for its status. Headers such as
/// `WWW-Authenticate` or `Retry-After` are kept; responses that already have a body,
/// and all other statuses, pass through unchanged.
pub async fn fill_empty_errors(response: Response) -> Response {
    fill(response)
}

fn fill(response: Response) -> Response {
    let status = response.status();
    if !(status.is_client_error() || status.is_server_error())
        || response.body().size_hint().exact() != Some(0)
    {
        return response;
    }
    let (mut parts, _) = response.into_parts();
    let body = serde_json::to_vec(&Problem::new(status)).unwrap_or_default();
    parts
        .headers
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(CONTENT_TYPE));
    parts.headers.remove(header::CONTENT_LENGTH);
    Response::from_parts(parts, Body::from(body))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;

    async fn body(response: Response) -> (StatusCode, Option<String>, Vec<u8>) {
        let status = response.status();
        let kind = response
            .headers()
            .get(header::CONTENT_TYPE)
            .map(|value| value.to_str().unwrap().to_owned());
        let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
        (status, kind, bytes.to_vec())
    }

    #[tokio::test]
    async fn empty_errors_get_a_problem_body_and_keep_headers() {
        let mut bare = StatusCode::UNAUTHORIZED.into_response();
        bare.headers_mut()
            .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        let response = fill_empty_errors(bare).await;
        assert_eq!(response.headers()[header::WWW_AUTHENTICATE], "Bearer");
        let (status, kind, bytes) = body(response).await;
        assert_eq!(
            (status, kind.as_deref()),
            (StatusCode::UNAUTHORIZED, Some(CONTENT_TYPE))
        );
        let problem: Problem = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(problem, Problem::new(StatusCode::UNAUTHORIZED));
        assert_eq!(
            serde_json::to_value(&problem).unwrap(),
            serde_json::json!({"type": "about:blank", "title": "Unauthorized", "status": 401})
        );
    }

    #[tokio::test]
    async fn other_responses_pass_through() {
        let typed = Problem::new(StatusCode::BAD_REQUEST).with_detail("SKU is too long");
        let typed_body = serde_json::to_vec(&typed).unwrap();
        for (response, expected) in [
            (StatusCode::NO_CONTENT.into_response(), &b""[..]),
            (StatusCode::NOT_MODIFIED.into_response(), b""),
            ((StatusCode::CONFLICT, "custom").into_response(), b"custom"),
            (typed.into_response(), &typed_body),
        ] {
            let before = response.status();
            let (status, _, bytes) = body(fill_empty_errors(response).await).await;
            assert_eq!((status, bytes.as_slice()), (before, expected));
        }
    }

    #[tokio::test]
    async fn typed_problems_serialize_detail_and_type() {
        let problem = Problem::new(StatusCode::UNPROCESSABLE_ENTITY)
            .with_type("https://erp4us.org/problems/unknown-unit", "Unknown unit")
            .with_detail("Unit BOX is not defined");
        let (status, kind, bytes) = body(problem.clone().into_response()).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(kind.as_deref(), Some(CONTENT_TYPE));
        assert_eq!(serde_json::from_slice::<Problem>(&bytes).unwrap(), problem);
    }
}
