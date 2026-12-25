use std::sync::Arc;

use axum::extract::rejection::JsonRejection;
use axum::extract::{RawQuery, State};
use axum::http::HeaderMap;
use axum::http::header::{SET_COOKIE, USER_AGENT};
use axum::middleware::from_fn_with_state;
use axum::response::{AppendHeaders, IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use tracing::Instrument;

use super::ApiError;
use super::cookies::BrowserCookie;
use super::enrollment::{NO_STORE, accept};
use super::origin::require_same_origin;
use crate::domain::{ClientLabel, PublicOrigin};
use crate::schemas::{BeginSignInRequest, FinishSignInRequest};
use crate::services::{SignInError, SignInService};

pub(super) fn sign_in_router<S>(service: Arc<SignInService>, origin: PublicOrigin) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    Router::new()
        .route("/api/v1/sign-in/options", post(options))
        .route("/api/v1/sign-in/credential", post(credential))
        .route_layer(from_fn_with_state(origin, require_same_origin))
        .with_state(service)
}

async fn options(
    State(service): State<Arc<SignInService>>,
    RawQuery(query): RawQuery,
    body: Result<Json<BeginSignInRequest>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let request = accept(query, body)?;
    let opened = service.begin(&request.username).await?;
    let cookie = BrowserCookie::SignInCeremony.set(&opened.token);
    let cookies = AppendHeaders([(SET_COOKIE, cookie)]);
    Ok((NO_STORE, cookies, Json(opened.response)))
}

/// The ceremony cookie is cleared once the ceremony is decided, either way.
async fn credential(
    State(service): State<Arc<SignInService>>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Result<Json<FinishSignInRequest>, JsonRejection>,
) -> Result<Response, ApiError> {
    let request = accept(query, body)?;
    let ceremony = BrowserCookie::SignInCeremony.read(&headers);
    let replaced = BrowserCookie::Session.read(&headers);
    let client = headers
        .get(USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .and_then(ClientLabel::from_user_agent);
    // Spawned so a client disconnect cannot drop the denial audit write.
    let finish = async move {
        service
            .finish(
                ceremony.as_ref(),
                &request.credential,
                replaced.as_ref(),
                client.as_ref(),
            )
            .await
    };
    let outcome = tokio::spawn(finish.in_current_span())
        .await
        .map_err(|_| ApiError::Internal)?;
    let spent = (SET_COOKIE, BrowserCookie::SignInCeremony.clear());
    match outcome {
        Ok(signed_in) => {
            let session = BrowserCookie::Session.set(&signed_in.token);
            let cookies = AppendHeaders([(SET_COOKIE, session), spent]);
            Ok((NO_STORE, cookies, Json(signed_in.response)).into_response())
        }
        Err(error @ SignInError::Rejected(_)) => {
            Ok((AppendHeaders([spent]), ApiError::from(error)).into_response())
        }
        Err(error) => Err(error.into()),
    }
}

impl From<SignInError> for ApiError {
    fn from(error: SignInError) -> Self {
        match error {
            SignInError::Rejected(_) => Self::SignInRejected,
            SignInError::Unavailable(_) => Self::Unavailable,
            SignInError::Internal => Self::Internal,
        }
    }
}
