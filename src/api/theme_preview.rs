use std::path::{Path as FilePath, PathBuf};
use std::sync::Arc;

use axum::extract::rejection::PathRejection;
use axum::extract::{FromRef, Path, RawQuery, State};
use axum::http::StatusCode;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Json, Router};
use tracing::Instrument;
use uuid::Uuid;

use super::ApiError;
use super::enrollment::NO_STORE;
use super::security::ResponsePolicy;
use super::session::AdministratorSession;
use super::themes::base_of;
use crate::domain::PreviewPage;
use crate::schemas::ThemeFaultyResponse;
use crate::services::{PreviewError, SessionService, ThemeService};

#[derive(Clone)]
struct PreviewState {
    themes: Arc<ThemeService>,
    sessions: Arc<SessionService>,
    sign_in: PathBuf,
    denied: PathBuf,
}

impl FromRef<PreviewState> for Arc<SessionService> {
    fn from_ref(state: &PreviewState) -> Self {
        state.sessions.clone()
    }
}

pub(super) fn theme_preview_router<S>(
    themes: Arc<ThemeService>,
    sessions: Arc<SessionService>,
    web_dir: &FilePath,
) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    Router::new()
        .route("/api/v1/themes/{theme_id}/preview/{page}", get(preview))
        .with_state(PreviewState {
            themes,
            sessions,
            sign_in: web_dir.join("login-preview-sign-in.html"),
            denied: web_dir.join("login-preview-denied.html"),
        })
}

// `AdministratorSession` stays the first fallible extractor, as for accounts.
async fn preview(
    State(state): State<PreviewState>,
    _: AdministratorSession,
    RawQuery(query): RawQuery,
    path: Result<Path<(Uuid, String)>, PathRejection>,
) -> Result<Response, ApiError> {
    let base = base_of(query.as_deref())?;
    let Path((theme, page)) = path.map_err(|_| ApiError::InvalidRequest)?;
    let shell = match PreviewPage::parse(&page).ok_or(ApiError::InvalidRequest)? {
        PreviewPage::SignIn => state.sign_in,
        PreviewPage::Denied => state.denied,
    };
    // Spawned so a client disconnect cannot free the permit while the query still runs.
    let preview = async move { state.themes.preview(theme, base, &shell).await };
    let preview = tokio::spawn(preview.in_current_span())
        .await
        .map_err(|_| ApiError::Internal)?;
    match preview {
        Ok(page) => {
            let headers = [
                (CONTENT_TYPE, "text/html; charset=utf-8"),
                (CACHE_CONTROL, "no-store"),
            ];
            Ok((Extension(ResponsePolicy::Preview), headers, page).into_response())
        }
        Err(PreviewError::Theme(error)) => Err(error.into()),
        Err(PreviewError::Faulty(faults)) => {
            let body = Json(ThemeFaultyResponse::from(faults));
            Ok((StatusCode::UNPROCESSABLE_ENTITY, NO_STORE, body).into_response())
        }
        Err(PreviewError::Page) => Err(ApiError::Internal),
    }
}
