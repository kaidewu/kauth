use std::sync::Arc;

use axum::extract::rejection::PathRejection;
use axum::extract::{Path, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Router};
use uuid::Uuid;

use super::security::ResponsePolicy;
use super::{ApiError, IMMUTABLE_CACHE};
use crate::domain::{ThemeFileName, ThemeRejection};
use crate::services::{AccountError, ThemeError, ThemeService};

/// Public: a sign-in page loads these without a session.
pub(super) fn theme_files_router<S>(themes: Arc<ThemeService>) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    Router::new()
        .route("/theme-files/{version}/scene", get(scene))
        .route("/theme-files/{version}/{file}", get(theme_file))
        .with_state(themes)
}

/// A path that does not parse is a plain 404: the rejection would repeat what was sent.
async fn theme_file(
    State(themes): State<Arc<ThemeService>>,
    path: Result<Path<(Uuid, String)>, PathRejection>,
) -> Result<Response, ApiError> {
    let Path((version, name)) = path.map_err(|_| ApiError::NotFound)?;
    let name = ThemeFileName::parse(&name).ok_or(ApiError::NotFound)?;
    let file = themes.file(version, &name).await?;
    let file = file.ok_or(ApiError::NotFound)?;
    let headers = [
        (CONTENT_TYPE, file.content_type),
        (CACHE_CONTROL, IMMUTABLE_CACHE),
    ];
    Ok((Extension(ResponsePolicy::ThemeFile), headers, file.body).into_response())
}

async fn scene(
    State(themes): State<Arc<ThemeService>>,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<Response, ApiError> {
    let Path(version) = path.map_err(|_| ApiError::NotFound)?;
    let document = themes.scene(version).await?;
    let document = document.ok_or(ApiError::NotFound)?;
    let headers = [
        (CONTENT_TYPE, "text/html; charset=utf-8"),
        (CACHE_CONTROL, IMMUTABLE_CACHE),
    ];
    Ok((Extension(ResponsePolicy::Scene), headers, document).into_response())
}

impl From<ThemeError> for ApiError {
    fn from(error: ThemeError) -> Self {
        match error {
            ThemeError::Rejected(ThemeRejection::Account(rejection)) => {
                AccountError::Rejected(rejection).into()
            }
            ThemeError::Rejected(
                ThemeRejection::UnknownTheme | ThemeRejection::UnknownApplication,
            ) => Self::NotFound,
            ThemeError::Rejected(ThemeRejection::NameTaken) => Self::ThemeNameTaken,
            ThemeError::Rejected(ThemeRejection::LimitReached) => Self::ThemeLimitReached,
            ThemeError::Rejected(ThemeRejection::BuiltIn) => Self::ThemeBuiltIn,
            ThemeError::Rejected(ThemeRejection::NotPublished) => Self::ThemeNotPublished,
            ThemeError::Rejected(ThemeRejection::Changed) => Self::ThemeChanged,
            ThemeError::Rejected(ThemeRejection::TooLarge) => Self::ThemeTooLarge,
            ThemeError::Rejected(ThemeRejection::Faulty) => Self::ThemeFaulty,
            ThemeError::Rejected(ThemeRejection::TooManyFiles) => Self::ThemeTooManyFiles,
            ThemeError::Rejected(ThemeRejection::InUse) => Self::ThemeInUse,
            ThemeError::Unavailable(_) | ThemeError::Busy => Self::Unavailable,
        }
    }
}
