use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, PathRejection};
use axum::extract::{DefaultBodyLimit, Path, RawQuery, State};
use axum::http::StatusCode;
use axum::middleware::from_fn_with_state;
use axum::response::IntoResponse;
use axum::routing::{delete, put};
use axum::{Json, Router};
use tower_http::limit::RequestBodyLimitLayer;
use tracing::Instrument;
use uuid::Uuid;

use super::enrollment::NO_STORE;
use super::origin::require_same_origin;
use super::security::BODY_LIMIT_BYTES;
use super::session::AdministratorSession;
use super::themes::{ThemesState, base_of};
use super::{ApiError, unmatched};
use crate::domain::{
    ActiveSession, AssetName, FileRefusal, MAX_THEME_FILE, PublicOrigin, UploadedFile,
};
use crate::schemas::SavedThemeResponse;
use crate::services::theme::file_refused;
use crate::services::{SavedDraft, SessionService, ThemeService};

/// The one route that takes more than the common body limit, so it has a router of its own.
/// Only the upload does: removing keeps the common limit.
pub(super) fn theme_code_router<S>(
    themes: Arc<ThemeService>,
    sessions: Arc<SessionService>,
    origin: PublicOrigin,
) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    let removal = delete(remove).layer(RequestBodyLimitLayer::new(BODY_LIMIT_BYTES));
    Router::new()
        .route(
            "/api/v1/themes/{theme_id}/files/{file}",
            put(save).merge(removal),
        )
        .route_layer(from_fn_with_state(origin, require_same_origin))
        .layer(DefaultBodyLimit::max(MAX_THEME_FILE))
        .method_not_allowed_fallback(unmatched)
        .with_state(ThemesState { themes, sessions })
}

// The body stays the last extractor: nothing of it is read before the session is checked.
async fn save(
    State(state): State<ThemesState>,
    AdministratorSession(session): AdministratorSession,
    RawQuery(query): RawQuery,
    path: Result<Path<(Uuid, String)>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let body = body.map_err(|rejection| match rejection.status() {
        StatusCode::PAYLOAD_TOO_LARGE => ApiError::FileTooLarge,
        _ => ApiError::InvalidRequest,
    })?;
    let base = base_of(query.as_deref())?;
    let Path((theme, name)) = path.map_err(|_| ApiError::InvalidRequest)?;
    // Spawned so a client disconnect cannot leave a saved draft's old address cached.
    let save = async move {
        let file = UploadedFile::parse(&name, &body);
        let file = file.map_err(|refusal| refused(refusal, &session))?;
        let saved = state.themes.save(&session, theme, base, &file).await?;
        Ok::<_, ApiError>(saved)
    };
    let saved = tokio::spawn(save.in_current_span())
        .await
        .map_err(|_| ApiError::Internal)??;
    Ok(answer(saved))
}

async fn remove(
    State(state): State<ThemesState>,
    AdministratorSession(session): AdministratorSession,
    RawQuery(query): RawQuery,
    path: Result<Path<(Uuid, String)>, PathRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let base = base_of(query.as_deref())?;
    let Path((theme, name)) = path.map_err(|_| ApiError::InvalidRequest)?;
    let file = AssetName::parse(&name).map_err(|refusal| refused(refusal, &session))?;
    // Spawned so a client disconnect cannot leave a saved draft's old address cached.
    let remove = async move { state.themes.remove(&session, theme, base, &file).await };
    let saved = tokio::spawn(remove.in_current_span())
        .await
        .map_err(|_| ApiError::Internal)??;
    Ok(answer(saved))
}

fn answer(saved: SavedDraft) -> impl IntoResponse {
    let saved = SavedThemeResponse {
        version: saved.version,
        state: saved.state.into(),
    };
    (NO_STORE, Json(saved))
}

fn refused(refusal: FileRefusal, session: &ActiveSession) -> ApiError {
    file_refused(refusal, session);
    match refusal {
        FileRefusal::Name => ApiError::FileNameRefused,
        FileRefusal::Type => ApiError::FileTypeRefused,
        FileRefusal::Content => ApiError::FileContentRefused,
        FileRefusal::SettingsMalformed => ApiError::ThemeJsonMalformed,
        FileRefusal::SettingsRefused => ApiError::ThemeJsonRefused,
    }
}
