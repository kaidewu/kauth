use std::sync::Arc;

use axum::extract::rejection::{JsonRejection, PathRejection};
use axum::extract::{FromRef, Path, RawQuery, State};
use axum::http::{StatusCode, header::CONTENT_TYPE};
use axum::middleware::from_fn_with_state;
use axum::response::IntoResponse;
use axum::routing::{delete, get, patch, post, put};
use axum::{Json, Router};
use tracing::Instrument;
use uuid::Uuid;

use super::ApiError;
use super::enrollment::{NO_STORE, accept};
use super::origin::require_same_origin;
use super::session::AdministratorSession;
use crate::domain::{AccountRejection, ActiveSession, Email, PublicOrigin, Username};
use crate::schemas::{
    AccountActivationResponse, AccountListResponse, AccountResponse, AccountSessionListResponse,
    AccountSessionResponse, CreateAccountRequest, GroupListResponse, RenameAccountRequest,
    SetEmailRequest,
};
use crate::services::{AccountError, AccountService, SessionService};

const OPENAPI: &str = include_str!("openapi.json");

#[derive(Clone)]
struct AccountsState {
    accounts: Arc<AccountService>,
    sessions: Arc<SessionService>,
}

impl FromRef<AccountsState> for Arc<SessionService> {
    fn from_ref(state: &AccountsState) -> Self {
        state.sessions.clone()
    }
}

pub(super) fn accounts_router<S>(
    accounts: Arc<AccountService>,
    sessions: Arc<SessionService>,
    origin: PublicOrigin,
) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    Router::new()
        .route("/api/v1/accounts", get(list).post(create))
        .route(
            "/api/v1/accounts/{account_id}/activation-code",
            post(reissue),
        )
        .route("/api/v1/accounts/{account_id}", patch(rename))
        .route("/api/v1/accounts/{account_id}/disable", post(disable))
        .route("/api/v1/accounts/{account_id}/reactivate", post(reactivate))
        .route("/api/v1/accounts/{account_id}/groups", get(list_groups))
        .route("/api/v1/accounts/{account_id}/recover", post(recover))
        .route(
            "/api/v1/accounts/{account_id}/administrator",
            put(grant_administrator).delete(revoke_administrator),
        )
        .route(
            "/api/v1/accounts/{account_id}/email",
            put(set_email).delete(remove_email),
        )
        .route("/api/v1/accounts/{account_id}/sessions", get(list_sessions))
        .route(
            "/api/v1/accounts/{account_id}/sessions/{session_id}",
            delete(revoke_session),
        )
        .route_layer(from_fn_with_state(origin, require_same_origin))
        .route("/api/v1/openapi.json", get(openapi))
        .with_state(AccountsState { accounts, sessions })
}

// `AdministratorSession` stays the first fallible extractor, so that only an
// administrator learns whether the input was valid.
async fn list(
    State(state): State<AccountsState>,
    _: AdministratorSession,
    RawQuery(query): RawQuery,
) -> Result<impl IntoResponse, ApiError> {
    if query.is_some() {
        return Err(ApiError::InvalidRequest);
    }
    let accounts = state.accounts.list().await?;
    let accounts = accounts.into_iter().map(Into::into).collect();
    Ok((NO_STORE, Json(AccountListResponse { accounts })))
}

async fn create(
    State(state): State<AccountsState>,
    AdministratorSession(session): AdministratorSession,
    RawQuery(query): RawQuery,
    body: Result<Json<CreateAccountRequest>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let request = accept(query, body)?;
    let username = Username::parse(&request.username).map_err(|_| ApiError::InvalidRequest)?;
    let created = state.accounts.create(session.account_id, &username).await?;
    let response = AccountActivationResponse::from(created);
    Ok((StatusCode::CREATED, NO_STORE, Json(response)))
}

async fn reissue(
    State(state): State<AccountsState>,
    AdministratorSession(session): AdministratorSession,
    RawQuery(query): RawQuery,
    id: Result<Path<Uuid>, PathRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let (None, Ok(Path(target))) = (query, id) else {
        return Err(ApiError::InvalidRequest);
    };
    // Spawned so a client disconnect cannot drop the denial audit write.
    let reissue = async move { state.accounts.reissue(&session, target).await };
    let issued = tokio::spawn(reissue.in_current_span())
        .await
        .map_err(|_| ApiError::Internal)??;
    Ok((NO_STORE, Json(AccountActivationResponse::from(issued))))
}

async fn rename(
    State(state): State<AccountsState>,
    AdministratorSession(session): AdministratorSession,
    RawQuery(query): RawQuery,
    id: Result<Path<Uuid>, PathRejection>,
    body: Result<Json<RenameAccountRequest>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let request = accept(query, body)?;
    let Ok(Path(target)) = id else {
        return Err(ApiError::InvalidRequest);
    };
    let username = Username::parse(&request.username).map_err(|_| ApiError::InvalidRequest)?;
    let account = state
        .accounts
        .rename(session.account_id, target, &username)
        .await?;
    Ok((NO_STORE, Json(AccountResponse::from(account))))
}

async fn disable(
    State(state): State<AccountsState>,
    AdministratorSession(session): AdministratorSession,
    RawQuery(query): RawQuery,
    id: Result<Path<Uuid>, PathRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let (None, Ok(Path(target))) = (query, id) else {
        return Err(ApiError::InvalidRequest);
    };
    let account = state.accounts.disable(session.account_id, target).await?;
    Ok((NO_STORE, Json(AccountResponse::from(account))))
}

async fn recover(
    State(state): State<AccountsState>,
    AdministratorSession(session): AdministratorSession,
    RawQuery(query): RawQuery,
    id: Result<Path<Uuid>, PathRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let (None, Ok(Path(target))) = (query, id) else {
        return Err(ApiError::InvalidRequest);
    };
    // Spawned so a client disconnect cannot drop the denial audit write.
    let recovery = async move { state.accounts.recover(&session, target).await };
    let issued = tokio::spawn(recovery.in_current_span())
        .await
        .map_err(|_| ApiError::Internal)??;
    Ok((NO_STORE, Json(AccountActivationResponse::from(issued))))
}

async fn grant_administrator(
    State(state): State<AccountsState>,
    AdministratorSession(session): AdministratorSession,
    RawQuery(query): RawQuery,
    id: Result<Path<Uuid>, PathRejection>,
) -> Result<impl IntoResponse, ApiError> {
    set_administrator(state, session, query, id, true).await
}

async fn revoke_administrator(
    State(state): State<AccountsState>,
    AdministratorSession(session): AdministratorSession,
    RawQuery(query): RawQuery,
    id: Result<Path<Uuid>, PathRejection>,
) -> Result<impl IntoResponse, ApiError> {
    set_administrator(state, session, query, id, false).await
}

async fn set_administrator(
    state: AccountsState,
    session: ActiveSession,
    query: Option<String>,
    id: Result<Path<Uuid>, PathRejection>,
    administrator: bool,
) -> Result<impl IntoResponse, ApiError> {
    let (None, Ok(Path(target))) = (query, id) else {
        return Err(ApiError::InvalidRequest);
    };
    // Spawned so a client disconnect cannot drop the denial audit write.
    let change = async move {
        let accounts = state.accounts;
        accounts
            .set_administrator(&session, target, administrator)
            .await
    };
    let account = tokio::spawn(change.in_current_span())
        .await
        .map_err(|_| ApiError::Internal)?
        .map_err(|error| match error {
            AccountError::Rejected(AccountRejection::NotActive) => ApiError::AccountNotActive,
            error => error.into(),
        })?;
    Ok((NO_STORE, Json(AccountResponse::from(account))))
}

async fn set_email(
    State(state): State<AccountsState>,
    AdministratorSession(session): AdministratorSession,
    RawQuery(query): RawQuery,
    id: Result<Path<Uuid>, PathRejection>,
    body: Result<Json<SetEmailRequest>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let request = accept(query, body)?;
    let Ok(Path(target)) = id else {
        return Err(ApiError::InvalidRequest);
    };
    let email = Email::parse(&request.email).map_err(|_| ApiError::InvalidRequest)?;
    change_email(state, session, target, Some(email)).await
}

async fn remove_email(
    State(state): State<AccountsState>,
    AdministratorSession(session): AdministratorSession,
    RawQuery(query): RawQuery,
    id: Result<Path<Uuid>, PathRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let (None, Ok(Path(target))) = (query, id) else {
        return Err(ApiError::InvalidRequest);
    };
    change_email(state, session, target, None).await
}

async fn change_email(
    state: AccountsState,
    session: ActiveSession,
    target: Uuid,
    email: Option<Email>,
) -> Result<impl IntoResponse + use<>, ApiError> {
    // Spawned so a client disconnect cannot drop the denial audit write.
    let change = async move {
        let accounts = state.accounts;
        accounts.set_email(&session, target, email.as_ref()).await
    };
    let account = tokio::spawn(change.in_current_span())
        .await
        .map_err(|_| ApiError::Internal)??;
    Ok((NO_STORE, Json(AccountResponse::from(account))))
}

async fn reactivate(
    State(state): State<AccountsState>,
    AdministratorSession(session): AdministratorSession,
    RawQuery(query): RawQuery,
    id: Result<Path<Uuid>, PathRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let (None, Ok(Path(target))) = (query, id) else {
        return Err(ApiError::InvalidRequest);
    };
    // Spawned so a client disconnect cannot drop the denial audit write.
    let change = async move { state.accounts.reactivate(&session, target).await };
    let account = tokio::spawn(change.in_current_span())
        .await
        .map_err(|_| ApiError::Internal)??;
    Ok((NO_STORE, Json(AccountResponse::from(account))))
}

async fn list_groups(
    State(state): State<AccountsState>,
    AdministratorSession(session): AdministratorSession,
    RawQuery(query): RawQuery,
    id: Result<Path<Uuid>, PathRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let (None, Ok(Path(target))) = (query, id) else {
        return Err(ApiError::InvalidRequest);
    };
    let groups = state.accounts.groups(session.account_id, target).await?;
    let groups = groups.into_iter().map(Into::into).collect();
    Ok((NO_STORE, Json(GroupListResponse { groups })))
}

async fn list_sessions(
    State(state): State<AccountsState>,
    AdministratorSession(session): AdministratorSession,
    RawQuery(query): RawQuery,
    id: Result<Path<Uuid>, PathRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let (None, Ok(Path(target))) = (query, id) else {
        return Err(ApiError::InvalidRequest);
    };
    let records = state.accounts.sessions(session.account_id, target).await?;
    let sessions = records
        .into_iter()
        .map(|record| AccountSessionResponse::new(record, session.id))
        .collect();
    Ok((NO_STORE, Json(AccountSessionListResponse { sessions })))
}

async fn revoke_session(
    State(state): State<AccountsState>,
    AdministratorSession(session): AdministratorSession,
    RawQuery(query): RawQuery,
    ids: Result<Path<(Uuid, Uuid)>, PathRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let (None, Ok(Path((target, session_id)))) = (query, ids) else {
        return Err(ApiError::InvalidRequest);
    };
    // Spawned so a client disconnect cannot drop the denial audit write.
    let revoke = async move {
        state
            .accounts
            .revoke_session(&session, target, session_id)
            .await
    };
    tokio::spawn(revoke.in_current_span())
        .await
        .map_err(|_| ApiError::Internal)??;
    Ok((StatusCode::NO_CONTENT, NO_STORE))
}

async fn openapi() -> impl IntoResponse {
    (NO_STORE, [(CONTENT_TYPE, "application/json")], OPENAPI)
}

impl From<AccountError> for ApiError {
    fn from(error: AccountError) -> Self {
        match error {
            AccountError::Rejected(AccountRejection::UsernameTaken) => Self::UsernameTaken,
            AccountError::Rejected(AccountRejection::EmailTaken) => Self::EmailTaken,
            AccountError::Rejected(AccountRejection::UnknownAccount) => Self::NotFound,
            AccountError::Rejected(AccountRejection::NotPending) => Self::AccountNotPending,
            AccountError::Rejected(AccountRejection::SelfDisable) => Self::CannotDisableSelf,
            AccountError::Rejected(AccountRejection::ActorNotAdministrator) => Self::Forbidden,
            AccountError::Rejected(AccountRejection::SessionNotActive) => Self::NotFound,
            AccountError::Rejected(AccountRejection::ActorSessionEnded) => Self::Unauthenticated,
            AccountError::Rejected(
                AccountRejection::SelfRecovery | AccountRejection::NotActive,
            ) => Self::AccountNotRecoverable,
            AccountError::Rejected(AccountRejection::SelfRevoke) => Self::CannotRemoveOwnRole,
            AccountError::Rejected(AccountRejection::InitialAdministrator) => {
                Self::InitialAdministratorProtected
            }
            AccountError::Unavailable(_) => Self::Unavailable,
        }
    }
}
