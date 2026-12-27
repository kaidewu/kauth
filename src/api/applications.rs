use std::sync::Arc;

use axum::extract::rejection::{JsonRejection, PathRejection};
use axum::extract::{FromRef, Path, RawQuery, State};
use axum::http::StatusCode;
use axum::middleware::from_fn_with_state;
use axum::response::IntoResponse;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use tracing::Instrument;
use uuid::Uuid;

use super::ApiError;
use super::enrollment::{NO_STORE, accept};
use super::origin::require_same_origin;
use super::session::AdministratorSession;
use crate::domain::{
    ApplicationName, ApplicationRejection, Callbacks, PublicOrigin, SignOutAddresses,
};
use crate::schemas::{
    ApplicationListResponse, ApplicationRegistrationResponse, ApplicationResponse,
    EditApplicationRequest, GroupListResponse, RegisterApplicationRequest,
};
use crate::services::{AccountError, ApplicationError, ApplicationService, SessionService};

#[derive(Clone)]
struct ApplicationsState {
    applications: Arc<ApplicationService>,
    sessions: Arc<SessionService>,
}

impl FromRef<ApplicationsState> for Arc<SessionService> {
    fn from_ref(state: &ApplicationsState) -> Self {
        state.sessions.clone()
    }
}

pub(super) fn applications_router<S>(
    applications: Arc<ApplicationService>,
    sessions: Arc<SessionService>,
    origin: PublicOrigin,
) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    Router::new()
        .route("/api/v1/applications", get(list).post(register))
        .route("/api/v1/applications/{client_id}", put(edit).delete(delete))
        .route(
            "/api/v1/applications/{client_id}/secret",
            post(renew_secret),
        )
        .route("/api/v1/applications/{client_id}/groups", get(list_groups))
        .route(
            "/api/v1/applications/{client_id}/groups/{group_id}",
            put(add_group).delete(remove_group),
        )
        .route_layer(from_fn_with_state(origin, require_same_origin))
        .with_state(ApplicationsState {
            applications,
            sessions,
        })
}

fn sign_out_addresses(raw: &[String]) -> Result<SignOutAddresses, ApiError> {
    SignOutAddresses::parse(raw).map_err(|_| ApiError::InvalidRequest)
}

// `AdministratorSession` stays the first fallible extractor, as for accounts.
async fn list(
    State(state): State<ApplicationsState>,
    _: AdministratorSession,
    RawQuery(query): RawQuery,
) -> Result<impl IntoResponse, ApiError> {
    if query.is_some() {
        return Err(ApiError::InvalidRequest);
    }
    let applications = state.applications.list().await?;
    let applications = applications.into_iter().map(Into::into).collect();
    Ok((NO_STORE, Json(ApplicationListResponse { applications })))
}

async fn register(
    State(state): State<ApplicationsState>,
    AdministratorSession(session): AdministratorSession,
    RawQuery(query): RawQuery,
    body: Result<Json<RegisterApplicationRequest>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let request = accept(query, body)?;
    let name = ApplicationName::parse(&request.name).map_err(|_| ApiError::InvalidRequest)?;
    let callbacks = Callbacks::parse(&request.callbacks).map_err(|_| ApiError::InvalidRequest)?;
    let sign_out = sign_out_addresses(&request.sign_out_addresses)?;
    // Spawned so a client disconnect cannot drop the denial audit write.
    let register = async move {
        state
            .applications
            .register(&session, &name, &callbacks, &sign_out)
            .await
    };
    let (application, secret) = tokio::spawn(register.in_current_span())
        .await
        .map_err(|_| ApiError::Internal)??;
    Ok((
        StatusCode::CREATED,
        NO_STORE,
        Json(ApplicationRegistrationResponse::new(application, &secret)),
    ))
}

async fn edit(
    State(state): State<ApplicationsState>,
    AdministratorSession(session): AdministratorSession,
    RawQuery(query): RawQuery,
    id: Result<Path<Uuid>, PathRejection>,
    body: Result<Json<EditApplicationRequest>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let request = accept(query, body)?;
    let Ok(Path(application)) = id else {
        return Err(ApiError::InvalidRequest);
    };
    let name = ApplicationName::parse(&request.name).map_err(|_| ApiError::InvalidRequest)?;
    let callbacks = Callbacks::parse(&request.callbacks).map_err(|_| ApiError::InvalidRequest)?;
    let sign_out = sign_out_addresses(&request.sign_out_addresses)?;
    // Spawned so a client disconnect cannot drop the denial audit write.
    let edit = async move {
        state
            .applications
            .edit(&session, application, &name, &callbacks, &sign_out)
            .await
    };
    let edited = tokio::spawn(edit.in_current_span())
        .await
        .map_err(|_| ApiError::Internal)??;
    Ok((NO_STORE, Json(ApplicationResponse::from(edited))))
}

async fn delete(
    State(state): State<ApplicationsState>,
    AdministratorSession(session): AdministratorSession,
    RawQuery(query): RawQuery,
    id: Result<Path<Uuid>, PathRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let (None, Ok(Path(application))) = (query, id) else {
        return Err(ApiError::InvalidRequest);
    };
    // Spawned so a client disconnect cannot drop the denial audit write.
    let delete = async move { state.applications.delete(&session, application).await };
    tokio::spawn(delete.in_current_span())
        .await
        .map_err(|_| ApiError::Internal)??;
    Ok((StatusCode::NO_CONTENT, NO_STORE))
}

async fn renew_secret(
    State(state): State<ApplicationsState>,
    AdministratorSession(session): AdministratorSession,
    RawQuery(query): RawQuery,
    id: Result<Path<Uuid>, PathRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let (None, Ok(Path(application))) = (query, id) else {
        return Err(ApiError::InvalidRequest);
    };
    // Spawned so a client disconnect cannot drop the denial audit write.
    let renew = async move { state.applications.renew_secret(&session, application).await };
    let (application, secret) = tokio::spawn(renew.in_current_span())
        .await
        .map_err(|_| ApiError::Internal)??;
    Ok((
        NO_STORE,
        Json(ApplicationRegistrationResponse::new(application, &secret)),
    ))
}

async fn list_groups(
    State(state): State<ApplicationsState>,
    AdministratorSession(session): AdministratorSession,
    RawQuery(query): RawQuery,
    id: Result<Path<Uuid>, PathRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let (None, Ok(Path(application))) = (query, id) else {
        return Err(ApiError::InvalidRequest);
    };
    let groups = state
        .applications
        .groups(session.account_id, application)
        .await?;
    let groups = groups.into_iter().map(Into::into).collect();
    Ok((NO_STORE, Json(GroupListResponse { groups })))
}

async fn add_group(
    State(state): State<ApplicationsState>,
    AdministratorSession(session): AdministratorSession,
    RawQuery(query): RawQuery,
    ids: Result<Path<(Uuid, Uuid)>, PathRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let (None, Ok(Path((application, group)))) = (query, ids) else {
        return Err(ApiError::InvalidRequest);
    };
    // Spawned so a client disconnect cannot drop the denial audit write.
    let add = async move {
        state
            .applications
            .add_group(&session, application, group)
            .await
    };
    tokio::spawn(add.in_current_span())
        .await
        .map_err(|_| ApiError::Internal)??;
    Ok((StatusCode::NO_CONTENT, NO_STORE))
}

async fn remove_group(
    State(state): State<ApplicationsState>,
    AdministratorSession(session): AdministratorSession,
    RawQuery(query): RawQuery,
    ids: Result<Path<(Uuid, Uuid)>, PathRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let (None, Ok(Path((application, group)))) = (query, ids) else {
        return Err(ApiError::InvalidRequest);
    };
    // Spawned so a client disconnect cannot drop the denial audit write.
    let remove = async move {
        state
            .applications
            .remove_group(&session, application, group)
            .await
    };
    tokio::spawn(remove.in_current_span())
        .await
        .map_err(|_| ApiError::Internal)??;
    Ok((StatusCode::NO_CONTENT, NO_STORE))
}

impl From<ApplicationError> for ApiError {
    fn from(error: ApplicationError) -> Self {
        match error {
            ApplicationError::Rejected(ApplicationRejection::NameTaken) => {
                Self::ApplicationNameTaken
            }
            ApplicationError::Rejected(ApplicationRejection::Account(rejection)) => {
                AccountError::Rejected(rejection).into()
            }
            ApplicationError::Rejected(
                ApplicationRejection::UnknownApplication | ApplicationRejection::UnknownGroup,
            ) => Self::NotFound,
            ApplicationError::Unavailable(_) => Self::Unavailable,
            ApplicationError::Internal => Self::Internal,
        }
    }
}
