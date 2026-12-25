use std::sync::Arc;

use axum::extract::{FromRef, FromRequestParts, RawQuery, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode, header::SET_COOKIE};
use axum::middleware::from_fn_with_state;
use axum::response::{AppendHeaders, IntoResponse};
use axum::routing::get;
use axum::{Json, Router};

use super::ApiError;
use super::cookies::BrowserCookie;
use super::enrollment::NO_STORE;
use super::origin::require_same_origin;
use crate::domain::{ActiveSession, PublicOrigin};
use crate::schemas::SessionResponse;
use crate::services::SessionService;

/// A live session, checked against the database for this request.
pub(super) struct CurrentSession(pub ActiveSession);

pub(super) struct AdministratorSession(pub ActiveSession);

impl<S> FromRequestParts<S> for CurrentSession
where
    Arc<SessionService>: FromRef<S>,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiError> {
        let token = BrowserCookie::Session
            .read(&parts.headers)
            .ok_or(ApiError::Unauthenticated)?;
        Arc::<SessionService>::from_ref(state)
            .authenticate(&token)
            .await
            .map_err(|_| ApiError::Unavailable)?
            .map(Self)
            .ok_or(ApiError::Unauthenticated)
    }
}

impl<S> FromRequestParts<S> for AdministratorSession
where
    Arc<SessionService>: FromRef<S>,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiError> {
        let CurrentSession(session) = CurrentSession::from_request_parts(parts, state).await?;
        if !session.is_administrator {
            tracing::info!(
                event = "access_denied",
                reason = "not_administrator",
                account_id = %session.account_id
            );
            return Err(ApiError::Forbidden);
        }
        Ok(Self(session))
    }
}

pub(super) fn session_router<S>(service: Arc<SessionService>, origin: PublicOrigin) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    Router::new()
        .route("/api/v1/session", get(current).delete(sign_out))
        .route_layer(from_fn_with_state(origin, require_same_origin))
        .with_state(service)
}

async fn current(
    RawQuery(query): RawQuery,
    CurrentSession(session): CurrentSession,
) -> Result<impl IntoResponse, ApiError> {
    if query.is_some() {
        return Err(ApiError::InvalidRequest);
    }
    let response = SessionResponse {
        username: session.username.as_str().to_owned(),
        is_administrator: session.is_administrator,
    };
    Ok((NO_STORE, Json(response)))
}

/// Succeeds without a live session. The cookie is kept when ending it fails.
async fn sign_out(
    State(service): State<Arc<SessionService>>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    if query.is_some() {
        return Err(ApiError::InvalidRequest);
    }
    if let Some(token) = BrowserCookie::Session.read(&headers) {
        service
            .end(&token)
            .await
            .map_err(|_| ApiError::Unavailable)?;
    }
    let cleared = AppendHeaders([(SET_COOKIE, BrowserCookie::Session.clear())]);
    Ok((StatusCode::NO_CONTENT, NO_STORE, cleared))
}
