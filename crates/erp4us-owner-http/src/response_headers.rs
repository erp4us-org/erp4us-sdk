use http::{HeaderValue, Response, StatusCode, header};

/// Set `Cache-Control: no-store` on an existing owner response and
/// `WWW-Authenticate: Bearer` on `401 Unauthorized`.
///
/// Each header set by this helper replaces all its previous values. On other
/// statuses an existing challenge is left intact. Status, body and all other
/// headers are unchanged. Apply this only where the owner's existing response
/// handling requires these headers; the owner chooses the middleware placement.
pub fn set_no_store_bearer_headers<B>(response: &mut Response<B>) {
    let status = response.status();
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if status == StatusCode::UNAUTHORIZED {
        headers.insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    }
}
