use std::sync::Arc;

use axum::extract::rejection::{JsonRejection, PathRejection};
use axum::extract::{FromRef, Path, RawQuery, State};
use axum::http::{HeaderName, StatusCode};
use axum::middleware::from_fn_with_state;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use tracing::Instrument;
use uuid::Uuid;

use super::ApiError;
use super::enrollment::{NO_STORE, accept};
use super::origin::require_same_origin;
use super::session::AdministratorSession;
use crate::domain::{ActiveSession, PublicOrigin, ThemeName};
use crate::schemas::{
    AssignThemeRequest, CreateThemeRequest, RenameThemeRequest, ThemeDetailResponse,
    ThemeDraftResponse, ThemeFaultyResponse, ThemeOverviewResponse,
};
use crate::services::{PublishError, SessionService, ThemeService};

#[derive(Clone)]
pub(super) struct ThemesState {
    pub(super) themes: Arc<ThemeService>,
    pub(super) sessions: Arc<SessionService>,
}

impl FromRef<ThemesState> for Arc<SessionService> {
    fn from_ref(state: &ThemesState) -> Self {
        state.sessions.clone()
    }
}

pub(super) fn themes_router<S>(
    themes: Arc<ThemeService>,
    sessions: Arc<SessionService>,
    origin: PublicOrigin,
) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    Router::new()
        .route("/api/v1/themes", get(list).post(create))
        .route(
            "/api/v1/themes/{theme_id}",
            get(read).patch(rename).delete(destroy),
        )
        .route("/api/v1/themes/{theme_id}/publication", post(publish))
        .route("/api/v1/themes/{theme_id}/draft", delete(discard))
        .route("/api/v1/default-theme", put(assign_default))
        .route(
            "/api/v1/applications/{client_id}/theme",
            put(assign).delete(clear),
        )
        .route_layer(from_fn_with_state(origin, require_same_origin))
        .with_state(ThemesState { themes, sessions })
}

// `AdministratorSession` stays the first fallible extractor, as for accounts.
async fn list(
    State(state): State<ThemesState>,
    _: AdministratorSession,
    RawQuery(query): RawQuery,
) -> Result<impl IntoResponse, ApiError> {
    if query.is_some() {
        return Err(ApiError::InvalidRequest);
    }
    let overview = state.themes.list().await?;
    Ok((NO_STORE, Json(ThemeOverviewResponse::from(overview))))
}

/// The one query of a change: `base`, the version it was made on.
pub(super) fn base_of(query: Option<&str>) -> Result<Uuid, ApiError> {
    query
        .and_then(|query| query.strip_prefix("base="))
        .and_then(|base| Uuid::try_parse(base).ok())
        .ok_or(ApiError::InvalidRequest)
}

async fn create(
    State(state): State<ThemesState>,
    AdministratorSession(session): AdministratorSession,
    RawQuery(query): RawQuery,
    body: Result<Json<CreateThemeRequest>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let request = accept(query, body)?;
    let name = ThemeName::parse(&request.name).map_err(|_| ApiError::InvalidRequest)?;
    // Spawned so a client disconnect cannot drop the denial audit write.
    let create = async move { state.themes.create(&session, &name, request.copy_of).await };
    let draft = tokio::spawn(create.in_current_span())
        .await
        .map_err(|_| ApiError::Internal)??;
    let draft = Json(ThemeDraftResponse::from(draft));
    Ok((StatusCode::CREATED, NO_STORE, draft))
}

async fn read(
    State(state): State<ThemesState>,
    _: AdministratorSession,
    RawQuery(query): RawQuery,
    id: Result<Path<Uuid>, PathRejection>,
) -> Result<Response, ApiError> {
    let (None, Ok(Path(theme))) = (query, id) else {
        return Err(ApiError::InvalidRequest);
    };
    // Spawned so a client disconnect cannot free the permit while the query still runs.
    let read = async move {
        let read = state.themes.read(theme).await?;
        let content = read.detail.content.as_ref().ok_or(ApiError::Internal)?;
        let detail = ThemeDetailResponse::new(&read.detail.theme, content);
        // Built while the permit is held.
        Ok::<_, ApiError>((NO_STORE, Json(detail)).into_response())
    };
    tokio::spawn(read.in_current_span())
        .await
        .map_err(|_| ApiError::Internal)?
}

async fn publish(
    State(state): State<ThemesState>,
    AdministratorSession(session): AdministratorSession,
    RawQuery(query): RawQuery,
    id: Result<Path<Uuid>, PathRejection>,
) -> Result<Response, ApiError> {
    let base = base_of(query.as_deref())?;
    let Ok(Path(theme)) = id else {
        return Err(ApiError::InvalidRequest);
    };
    // Spawned so a client disconnect cannot drop the denial audit write.
    let publish = async move { state.themes.publish(&session, theme, base).await };
    let published = tokio::spawn(publish.in_current_span())
        .await
        .map_err(|_| ApiError::Internal)?;
    match published {
        Ok(()) => Ok((StatusCode::NO_CONTENT, NO_STORE).into_response()),
        Err(PublishError::Theme(error)) => Err(error.into()),
        Err(PublishError::Faulty(faults)) => {
            let body = Json(ThemeFaultyResponse::from(faults));
            Ok((StatusCode::UNPROCESSABLE_ENTITY, NO_STORE, body).into_response())
        }
    }
}

async fn discard(
    State(state): State<ThemesState>,
    AdministratorSession(session): AdministratorSession,
    RawQuery(query): RawQuery,
    id: Result<Path<Uuid>, PathRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let base = base_of(query.as_deref())?;
    let Ok(Path(theme)) = id else {
        return Err(ApiError::InvalidRequest);
    };
    // Spawned so a client disconnect cannot drop the denial audit write.
    let discard = async move { state.themes.discard(&session, theme, base).await };
    tokio::spawn(discard.in_current_span())
        .await
        .map_err(|_| ApiError::Internal)??;
    Ok((StatusCode::NO_CONTENT, NO_STORE))
}

async fn rename(
    State(state): State<ThemesState>,
    AdministratorSession(session): AdministratorSession,
    RawQuery(query): RawQuery,
    id: Result<Path<Uuid>, PathRejection>,
    body: Result<Json<RenameThemeRequest>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let request = accept(query, body)?;
    let Ok(Path(theme)) = id else {
        return Err(ApiError::InvalidRequest);
    };
    let name = ThemeName::parse(&request.name).map_err(|_| ApiError::InvalidRequest)?;
    // Spawned so a client disconnect cannot drop the denial audit write.
    let rename = async move { state.themes.rename(&session, theme, &name).await };
    tokio::spawn(rename.in_current_span())
        .await
        .map_err(|_| ApiError::Internal)??;
    Ok((StatusCode::NO_CONTENT, NO_STORE))
}

async fn destroy(
    State(state): State<ThemesState>,
    AdministratorSession(session): AdministratorSession,
    RawQuery(query): RawQuery,
    id: Result<Path<Uuid>, PathRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let (None, Ok(Path(theme))) = (query, id) else {
        return Err(ApiError::InvalidRequest);
    };
    // Spawned so a client disconnect cannot drop the denial audit write.
    let destroy = async move { state.themes.delete(&session, theme).await };
    tokio::spawn(destroy.in_current_span())
        .await
        .map_err(|_| ApiError::Internal)??;
    Ok((StatusCode::NO_CONTENT, NO_STORE))
}

async fn assign_default(
    State(state): State<ThemesState>,
    AdministratorSession(session): AdministratorSession,
    RawQuery(query): RawQuery,
    body: Result<Json<AssignThemeRequest>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let request = accept(query, body)?;
    // Spawned so a client disconnect cannot drop the denial audit write.
    let assign = async move {
        state
            .themes
            .assign_default(&session, request.theme_id)
            .await
    };
    tokio::spawn(assign.in_current_span())
        .await
        .map_err(|_| ApiError::Internal)??;
    Ok((StatusCode::NO_CONTENT, NO_STORE))
}

async fn assign(
    State(state): State<ThemesState>,
    AdministratorSession(session): AdministratorSession,
    RawQuery(query): RawQuery,
    id: Result<Path<Uuid>, PathRejection>,
    body: Result<Json<AssignThemeRequest>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let request = accept(query, body)?;
    let Ok(Path(application)) = id else {
        return Err(ApiError::InvalidRequest);
    };
    change(state, session, application, Some(request.theme_id)).await
}

/// Back to the default.
async fn clear(
    State(state): State<ThemesState>,
    AdministratorSession(session): AdministratorSession,
    RawQuery(query): RawQuery,
    id: Result<Path<Uuid>, PathRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let (None, Ok(Path(application))) = (query, id) else {
        return Err(ApiError::InvalidRequest);
    };
    change(state, session, application, None).await
}

async fn change(
    state: ThemesState,
    session: ActiveSession,
    application: Uuid,
    theme: Option<Uuid>,
) -> Result<(StatusCode, [(HeaderName, &'static str); 1]), ApiError> {
    // Spawned so a client disconnect cannot drop the denial audit write.
    let assign = async move { state.themes.assign(&session, application, theme).await };
    tokio::spawn(assign.in_current_span())
        .await
        .map_err(|_| ApiError::Internal)??;
    Ok((StatusCode::NO_CONTENT, NO_STORE))
}
