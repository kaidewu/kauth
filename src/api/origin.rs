use axum::extract::{Request, State};
use axum::http::{Method, header::ORIGIN};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use super::ApiError;
use crate::domain::PublicOrigin;

/// CSRF guard: a mutation needs exactly one `Origin`, equal to the public origin.
pub(super) async fn require_same_origin(
    State(expected): State<PublicOrigin>,
    request: Request,
    next: Next,
) -> Response {
    if !matches!(*request.method(), Method::GET | Method::HEAD) {
        let mut origins = request.headers().get_all(ORIGIN).iter();
        let first = origins.next();
        let matches = first.is_some_and(|value| value.as_bytes() == expected.issuer().as_bytes());
        if !matches || origins.next().is_some() {
            tracing::info!(event = "access_denied", reason = "origin");
            return ApiError::Forbidden.into_response();
        }
    }
    next.run(request).await
}
