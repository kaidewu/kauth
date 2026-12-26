use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::extract::rejection::BytesRejection;
use axum::http::header::{AUTHORIZATION, CACHE_CONTROL, CONTENT_TYPE, PRAGMA, WWW_AUTHENTICATE};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use tracing::Instrument;

use super::ApiError;
use crate::domain::{ClientCredentials, TokenError};
use crate::schemas::TokenErrorResponse;
use crate::services::{TokenFailure, TokenService};

const UNCACHED: [(HeaderName, &str); 2] = [(CACHE_CONTROL, "no-store"), (PRAGMA, "no-cache")];

/// No same-origin check: the caller is an application backend, and no cookie is read.
pub(super) fn token_router<S>(service: Arc<TokenService>) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    Router::new()
        .route("/oidc/token", post(token))
        .with_state(service)
}

async fn token(
    State(service): State<Arc<TokenService>>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, ApiError> {
    let form = body.ok().filter(|_| is_form(&headers));
    let credentials = credentials(&headers, form.as_deref());
    // Spawned so a client disconnect cannot drop the audit write.
    let exchange = async move { service.exchange(credentials, form.as_deref()).await };
    let outcome = tokio::spawn(exchange.in_current_span())
        .await
        .map_err(|_| ApiError::Internal)?;
    match outcome {
        Ok(response) => Ok((UNCACHED, Json(response)).into_response()),
        Err(TokenFailure::Refused(error)) => Ok(refused(error)),
        Err(TokenFailure::Unavailable(_)) => Err(ApiError::Unavailable),
        Err(TokenFailure::Internal) => Err(ApiError::Internal),
    }
}

/// At most one `Authorization` header. The form counts only without one, so a bad header never
/// falls back to it.
fn credentials(headers: &HeaderMap, form: Option<&[u8]>) -> Option<ClientCredentials> {
    let mut values = headers.get_all(AUTHORIZATION).iter();
    match (values.next(), values.next()) {
        (Some(value), None) => ClientCredentials::from_header(value.to_str().ok()?),
        (None, _) => ClientCredentials::from_form(form?),
        _ => None,
    }
}

fn is_form(headers: &HeaderMap) -> bool {
    headers
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|media| {
            media
                .trim()
                .eq_ignore_ascii_case("application/x-www-form-urlencoded")
        })
}

fn refused(error: TokenError) -> Response {
    let body = Json(TokenErrorResponse {
        error: error.as_str(),
    });
    if error != TokenError::InvalidClient {
        return (StatusCode::BAD_REQUEST, UNCACHED, body).into_response();
    }
    let mut response = (StatusCode::UNAUTHORIZED, UNCACHED, body).into_response();
    response.headers_mut().insert(
        WWW_AUTHENTICATE,
        HeaderValue::from_static(r#"Basic realm="kauth""#),
    );
    response
}
