use std::sync::Arc;

use axum::extract::rejection::{JsonRejection, PathRejection};
use axum::extract::{FromRef, Path, RawQuery, State};
use axum::http::StatusCode;
use axum::middleware::from_fn_with_state;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use tracing::Instrument;
use uuid::Uuid;

use super::ApiError;
use super::enrollment::{NO_STORE, accept};
use super::origin::require_same_origin;
use super::session::CurrentSession;
use crate::domain::{PasskeyRejection, PublicOrigin, SignInRejection};
use crate::schemas::{
    FinishEnrollmentRequest, PasskeyListResponse, PasskeyResponse, VerifyPasskeyRequest,
};
use crate::services::{PasskeyError, PasskeyService, Purpose, SessionService};

#[derive(Clone)]
struct PasskeysState {
    passkeys: Arc<PasskeyService>,
    sessions: Arc<SessionService>,
}

impl FromRef<PasskeysState> for Arc<SessionService> {
    fn from_ref(state: &PasskeysState) -> Self {
        state.sessions.clone()
    }
}

pub(super) fn passkeys_router<S>(
    passkeys: Arc<PasskeyService>,
    sessions: Arc<SessionService>,
    origin: PublicOrigin,
) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    Router::new()
        .route("/api/v1/passkeys", get(list).post(add))
        .route("/api/v1/passkeys/verification", post(verify_for_add))
        .route("/api/v1/passkeys/options", post(options))
        .route(
            "/api/v1/passkeys/{passkey_id}/verification",
            post(verify_for_removal),
        )
        .route("/api/v1/passkeys/{passkey_id}/removal", post(remove))
        .route_layer(from_fn_with_state(origin, require_same_origin))
        .with_state(PasskeysState { passkeys, sessions })
}

/// Spawned so a client disconnect cannot drop a change or its audit row.
async fn detached<T: Send + 'static>(
    work: impl Future<Output = Result<T, PasskeyError>> + Send + 'static,
) -> Result<T, ApiError> {
    tokio::spawn(work.in_current_span())
        .await
        .map_err(|_| ApiError::Internal)?
        .map_err(Into::into)
}

// `CurrentSession` stays the first fallible extractor in every handler.
async fn list(
    State(state): State<PasskeysState>,
    CurrentSession(session): CurrentSession,
    RawQuery(query): RawQuery,
) -> Result<impl IntoResponse, ApiError> {
    if query.is_some() {
        return Err(ApiError::InvalidRequest);
    }
    let records = state.passkeys.list(session.account_id).await?;
    let passkeys = records.into_iter().map(Into::into).collect();
    Ok((NO_STORE, Json(PasskeyListResponse { passkeys })))
}

async fn verify_for_add(
    State(state): State<PasskeysState>,
    CurrentSession(session): CurrentSession,
    RawQuery(query): RawQuery,
) -> Result<impl IntoResponse, ApiError> {
    if query.is_some() {
        return Err(ApiError::InvalidRequest);
    }
    let service = state.passkeys;
    let response =
        detached(async move { service.begin_verification(&session, Purpose::Add).await }).await?;
    Ok((NO_STORE, Json(response)))
}

async fn verify_for_removal(
    State(state): State<PasskeysState>,
    CurrentSession(session): CurrentSession,
    RawQuery(query): RawQuery,
    id: Result<Path<Uuid>, PathRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let (None, Ok(Path(passkey_id))) = (query, id) else {
        return Err(ApiError::InvalidRequest);
    };
    let service = state.passkeys;
    let purpose = Purpose::Remove { passkey_id };
    let response =
        detached(async move { service.begin_verification(&session, purpose).await }).await?;
    Ok((NO_STORE, Json(response)))
}

async fn options(
    State(state): State<PasskeysState>,
    CurrentSession(session): CurrentSession,
    RawQuery(query): RawQuery,
    body: Result<Json<VerifyPasskeyRequest>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let request = accept(query, body)?;
    let service = state.passkeys;
    let response = detached(async move {
        service
            .begin_registration(&session, request.ceremony_id, &request.credential)
            .await
    })
    .await?;
    Ok((NO_STORE, Json(response)))
}

async fn add(
    State(state): State<PasskeysState>,
    CurrentSession(session): CurrentSession,
    RawQuery(query): RawQuery,
    body: Result<Json<FinishEnrollmentRequest>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let request = accept(query, body)?;
    let service = state.passkeys;
    let added = detached(async move {
        service
            .add(&session, request.ceremony_id, &request.credential)
            .await
    })
    .await?;
    let response = PasskeyResponse::from(added);
    Ok((StatusCode::CREATED, NO_STORE, Json(response)))
}

async fn remove(
    State(state): State<PasskeysState>,
    CurrentSession(session): CurrentSession,
    RawQuery(query): RawQuery,
    id: Result<Path<Uuid>, PathRejection>,
    body: Result<Json<VerifyPasskeyRequest>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let request = accept(query, body)?;
    let Ok(Path(target)) = id else {
        return Err(ApiError::InvalidRequest);
    };
    let service = state.passkeys;
    detached(async move {
        service
            .remove(&session, target, request.ceremony_id, &request.credential)
            .await
    })
    .await?;
    Ok((StatusCode::NO_CONTENT, NO_STORE))
}

impl From<PasskeyError> for ApiError {
    fn from(error: PasskeyError) -> Self {
        use PasskeyRejection::{LastPasskey, SessionEnded, UnknownPasskey, Verification};
        match error {
            PasskeyError::Rejected(SessionEnded | Verification(SignInRejection::NotActive)) => {
                Self::Unauthenticated
            }
            PasskeyError::Rejected(UnknownPasskey) => Self::NotFound,
            PasskeyError::Rejected(LastPasskey) => Self::LastPasskey,
            PasskeyError::Rejected(_) => Self::PasskeyRejected,
            PasskeyError::Unavailable(_) => Self::Unavailable,
            PasskeyError::Internal => Self::Internal,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // `CurrentSession` answers first over HTTP, so only a race reaches this mapping.
    #[test]
    fn a_session_or_account_lost_mid_change_is_unauthenticated() {
        for rejection in [
            PasskeyRejection::SessionEnded,
            PasskeyRejection::Verification(SignInRejection::NotActive),
        ] {
            let error = ApiError::from(PasskeyError::Rejected(rejection));
            assert_eq!(error, ApiError::Unauthenticated);
        }
    }
}
