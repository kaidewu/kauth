use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::get;
use tracing::Instrument;

use super::cookies::BrowserCookie;
use super::enrollment::NO_STORE;
use super::{ApiError, page};
use crate::services::{
    AuthorizationAnswer, AuthorizationFailure, AuthorizationService, ThemeService,
};

#[derive(Clone)]
struct Authorize {
    service: Arc<AuthorizationService>,
    sign_in: Arc<PathBuf>,
    denied: Arc<PathBuf>,
    invalid_request: Arc<PathBuf>,
    themes: Arc<ThemeService>,
    sign_in_shell: Arc<PathBuf>,
    denied_shell: Arc<PathBuf>,
}

/// No same-origin check: an application on another site opens this address.
pub(super) fn authorize_router<S>(
    service: Arc<AuthorizationService>,
    themes: Arc<ThemeService>,
    web_dir: &Path,
) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    let file = |name: &str| Arc::new(web_dir.join(name));
    Router::new()
        .route("/oidc/authorize", get(authorize))
        .with_state(Authorize {
            service,
            sign_in: file("index.html"),
            denied: file("denied.html"),
            invalid_request: file("invalid-request.html"),
            themes,
            sign_in_shell: file("login-sign-in.html"),
            denied_shell: file("login-denied.html"),
        })
}

async fn authorize(
    State(state): State<Authorize>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let session = BrowserCookie::Session.read(&headers);
    let service = state.service.clone();
    // Spawned so a client disconnect cannot drop the denial audit write.
    let decide = async move {
        service
            .authorize(query.as_deref().unwrap_or_default(), session.as_ref())
            .await
    };
    let answer = tokio::spawn(decide.in_current_span())
        .await
        .map_err(|_| ApiError::Internal)??;
    let (status, path, event, themed) = match answer {
        AuthorizationAnswer::Redirect(url) => {
            return Ok((NO_STORE, Redirect::to(&url)).into_response());
        }
        AuthorizationAnswer::SignInPage { theme } => (
            StatusCode::OK,
            &state.sign_in,
            "index_unreadable",
            Some((theme, &state.sign_in_shell)),
        ),
        AuthorizationAnswer::DeniedPage { theme } => (
            StatusCode::FORBIDDEN,
            &state.denied,
            "denied_page_unreadable",
            Some((theme, &state.denied_shell)),
        ),
        AuthorizationAnswer::InvalidRequestPage => (
            StatusCode::BAD_REQUEST,
            &state.invalid_request,
            "invalid_request_page_unreadable",
            None,
        ),
    };
    if let Some((theme, shell)) = themed
        && let Some(html) = state.themes.page(theme, shell).await
    {
        return Ok((status, NO_STORE, Html(html)).into_response());
    }
    let body = page(path, event, "no-store").await?;
    Ok((status, body).into_response())
}

impl From<AuthorizationFailure> for ApiError {
    fn from(error: AuthorizationFailure) -> Self {
        match error {
            AuthorizationFailure::Unavailable(_) => Self::Unavailable,
            AuthorizationFailure::Internal => Self::Internal,
        }
    }
}
