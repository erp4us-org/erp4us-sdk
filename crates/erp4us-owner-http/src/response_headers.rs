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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sets_exact_headers_without_changing_success_and_error_responses() {
        for (status, body) in [
            (StatusCode::OK, r#"{"items":[]}"#),
            (StatusCode::CREATED, r#"{"id":"fixture"}"#),
            (StatusCode::BAD_REQUEST, ""),
            (StatusCode::UNAUTHORIZED, ""),
            (StatusCode::FORBIDDEN, ""),
            (StatusCode::NOT_FOUND, r#"{"detail":"fixture"}"#),
            (StatusCode::SERVICE_UNAVAILABLE, ""),
        ] {
            let mut response = Response::builder()
                .status(status)
                .header(header::CACHE_CONTROL, "private")
                .header(header::CACHE_CONTROL, "max-age=5")
                .header(header::CONTENT_TYPE, "application/json")
                .body(body)
                .unwrap();

            set_no_store_bearer_headers(&mut response);

            let headers = response.headers();
            assert_eq!(
                headers.get_all(header::CACHE_CONTROL).iter().count(),
                1,
                "{status}"
            );
            assert_eq!(headers[header::CACHE_CONTROL], "no-store");
            let challenges: Vec<_> = headers.get_all(header::WWW_AUTHENTICATE).iter().collect();
            if status == StatusCode::UNAUTHORIZED {
                assert_eq!(challenges, ["Bearer"]);
            } else {
                assert!(challenges.is_empty(), "{status}");
            }
            assert_eq!(headers[header::CONTENT_TYPE], "application/json");
            assert_eq!(response.status(), status);
            assert_eq!(*response.body(), body);
        }
    }

    #[test]
    fn replaces_existing_challenges_only_on_unauthorized() {
        for (status, expected) in [
            (StatusCode::UNAUTHORIZED, &["Bearer"][..]),
            (StatusCode::FORBIDDEN, &["Basic", "Negotiate"][..]),
        ] {
            let mut response = Response::builder()
                .status(status)
                .header(header::WWW_AUTHENTICATE, "Basic")
                .header(header::WWW_AUTHENTICATE, "Negotiate")
                .body(())
                .unwrap();

            set_no_store_bearer_headers(&mut response);

            let challenges: Vec<_> = response
                .headers()
                .get_all(header::WWW_AUTHENTICATE)
                .iter()
                .map(|value| value.to_str().unwrap())
                .collect();
            assert_eq!(challenges, expected);
        }
    }
}
