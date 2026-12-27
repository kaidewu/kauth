use std::sync::Arc;

use axum::extract::rejection::{JsonRejection, PathRejection};
use axum::extract::{FromRef, Path, RawQuery, State};
use axum::http::StatusCode;
use axum::middleware::from_fn_with_state;
use axum::response::IntoResponse;
use axum::routing::{get, patch, put};
use axum::{Json, Router};
use tracing::Instrument;
use uuid::Uuid;

use super::ApiError;
use super::enrollment::{NO_STORE, accept};
use super::origin::require_same_origin;
use super::session::AdministratorSession;
use crate::domain::{GroupName, GroupRejection, PublicOrigin};
use crate::schemas::{
    ApplicationListResponse, CreateGroupRequest, GroupListResponse, GroupMemberListResponse,
    GroupResponse, RenameGroupRequest,
};
use crate::services::{AccountError, GroupError, GroupService, SessionService};

#[derive(Clone)]
struct GroupsState {
    groups: Arc<GroupService>,
    sessions: Arc<SessionService>,
}

impl FromRef<GroupsState> for Arc<SessionService> {
    fn from_ref(state: &GroupsState) -> Self {
        state.sessions.clone()
    }
}

pub(super) fn groups_router<S>(
    groups: Arc<GroupService>,
    sessions: Arc<SessionService>,
    origin: PublicOrigin,
) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    Router::new()
        .route("/api/v1/groups", get(list).post(create))
        .route("/api/v1/groups/{group_id}", patch(rename).delete(delete))
        .route(
            "/api/v1/groups/{group_id}/applications",
            get(list_applications),
        )
        .route("/api/v1/groups/{group_id}/members", get(list_members))
        .route(
            "/api/v1/groups/{group_id}/members/{account_id}",
            put(add_member).delete(remove_member),
        )
        .route_layer(from_fn_with_state(origin, require_same_origin))
        .with_state(GroupsState { groups, sessions })
}

// `AdministratorSession` stays the first fallible extractor, as for accounts.
async fn list(
    State(state): State<GroupsState>,
    _: AdministratorSession,
    RawQuery(query): RawQuery,
) -> Result<impl IntoResponse, ApiError> {
    if query.is_some() {
        return Err(ApiError::InvalidRequest);
    }
    let groups = state.groups.list().await?;
    let groups = groups.into_iter().map(Into::into).collect();
    Ok((NO_STORE, Json(GroupListResponse { groups })))
}

async fn create(
    State(state): State<GroupsState>,
    AdministratorSession(session): AdministratorSession,
    RawQuery(query): RawQuery,
    body: Result<Json<CreateGroupRequest>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let request = accept(query, body)?;
    let name = GroupName::parse(&request.name).map_err(|_| ApiError::InvalidRequest)?;
    // Spawned so a client disconnect cannot drop the denial audit write.
    let create = async move { state.groups.create(&session, &name).await };
    let group = tokio::spawn(create.in_current_span())
        .await
        .map_err(|_| ApiError::Internal)??;
    Ok((
        StatusCode::CREATED,
        NO_STORE,
        Json(GroupResponse::from(group)),
    ))
}

async fn rename(
    State(state): State<GroupsState>,
    AdministratorSession(session): AdministratorSession,
    RawQuery(query): RawQuery,
    id: Result<Path<Uuid>, PathRejection>,
    body: Result<Json<RenameGroupRequest>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let request = accept(query, body)?;
    let Ok(Path(group)) = id else {
        return Err(ApiError::InvalidRequest);
    };
    let name = GroupName::parse(&request.name).map_err(|_| ApiError::InvalidRequest)?;
    // Spawned so a client disconnect cannot drop the denial audit write.
    let rename = async move { state.groups.rename(&session, group, &name).await };
    let group = tokio::spawn(rename.in_current_span())
        .await
        .map_err(|_| ApiError::Internal)??;
    Ok((NO_STORE, Json(GroupResponse::from(group))))
}

async fn delete(
    State(state): State<GroupsState>,
    AdministratorSession(session): AdministratorSession,
    RawQuery(query): RawQuery,
    id: Result<Path<Uuid>, PathRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let (None, Ok(Path(group))) = (query, id) else {
        return Err(ApiError::InvalidRequest);
    };
    // Spawned so a client disconnect cannot drop the denial audit write.
    let delete = async move { state.groups.delete(&session, group).await };
    tokio::spawn(delete.in_current_span())
        .await
        .map_err(|_| ApiError::Internal)??;
    Ok((StatusCode::NO_CONTENT, NO_STORE))
}

async fn list_applications(
    State(state): State<GroupsState>,
    AdministratorSession(session): AdministratorSession,
    RawQuery(query): RawQuery,
    id: Result<Path<Uuid>, PathRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let (None, Ok(Path(group))) = (query, id) else {
        return Err(ApiError::InvalidRequest);
    };
    let applications = state.groups.applications(session.account_id, group).await?;
    let applications = applications.into_iter().map(Into::into).collect();
    Ok((NO_STORE, Json(ApplicationListResponse { applications })))
}

async fn list_members(
    State(state): State<GroupsState>,
    AdministratorSession(session): AdministratorSession,
    RawQuery(query): RawQuery,
    id: Result<Path<Uuid>, PathRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let (None, Ok(Path(group))) = (query, id) else {
        return Err(ApiError::InvalidRequest);
    };
    let members = state.groups.members(session.account_id, group).await?;
    let members = members.into_iter().map(Into::into).collect();
    Ok((NO_STORE, Json(GroupMemberListResponse { members })))
}

async fn add_member(
    State(state): State<GroupsState>,
    AdministratorSession(session): AdministratorSession,
    RawQuery(query): RawQuery,
    ids: Result<Path<(Uuid, Uuid)>, PathRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let (None, Ok(Path((group, account)))) = (query, ids) else {
        return Err(ApiError::InvalidRequest);
    };
    // Spawned so a client disconnect cannot drop the denial audit write.
    let add = async move { state.groups.add_member(&session, group, account).await };
    tokio::spawn(add.in_current_span())
        .await
        .map_err(|_| ApiError::Internal)??;
    Ok((StatusCode::NO_CONTENT, NO_STORE))
}

async fn remove_member(
    State(state): State<GroupsState>,
    AdministratorSession(session): AdministratorSession,
    RawQuery(query): RawQuery,
    ids: Result<Path<(Uuid, Uuid)>, PathRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let (None, Ok(Path((group, account)))) = (query, ids) else {
        return Err(ApiError::InvalidRequest);
    };
    // Spawned so a client disconnect cannot drop the denial audit write.
    let remove = async move { state.groups.remove_member(&session, group, account).await };
    tokio::spawn(remove.in_current_span())
        .await
        .map_err(|_| ApiError::Internal)??;
    Ok((StatusCode::NO_CONTENT, NO_STORE))
}

impl From<GroupError> for ApiError {
    fn from(error: GroupError) -> Self {
        match error {
            GroupError::Rejected(GroupRejection::NameTaken) => Self::GroupNameTaken,
            GroupError::Rejected(GroupRejection::UnknownGroup) => Self::NotFound,
            GroupError::Rejected(GroupRejection::InUse) => Self::GroupInUse,
            GroupError::Rejected(GroupRejection::Account(rejection)) => {
                AccountError::Rejected(rejection).into()
            }
            GroupError::Unavailable(_) => Self::Unavailable,
        }
    }
}
