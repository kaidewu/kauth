use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, JsonRejection};
use axum::extract::{RawQuery, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, SET_COOKIE};
use axum::http::{HeaderMap, HeaderValue};
use axum::middleware::from_fn_with_state;
use axum::response::{AppendHeaders, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use tracing::Instrument;

use super::ApiError;
use super::cookies::BrowserCookie;
use super::enrollment::{NO_STORE, accept};
use super::origin::require_same_origin;
use super::token::is_form;
use crate::domain::{MAX_SIGN_OUT_REQUEST_BYTES, PublicOrigin};
use crate::schemas::{SignOutCallRequest, SignOutCallResponse};
use crate::services::{SignOutAnswer, SignOutFailure, SignOutService};

/// Where the page takes the request of the application.
const PLACEHOLDER: &str = "end-session-request";

/// The two halves of an application sign-out. `/oidc/logout` has no same-origin check, because an
/// application on another site opens it, and so it changes nothing. Its page makes the call that
/// acts.
pub(super) fn sign_out_router<S>(
    service: Arc<SignOutService>,
    origin: PublicOrigin,
    web_dir: &Path,
) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    let end_session = Router::new()
        .route("/oidc/logout", get(opened).post(posted))
        .with_state(Arc::new(web_dir.join("sign-out.html")));
    let action = Router::new()
        .route("/api/v1/sign-out", post(sign_out))
        .route_layer(from_fn_with_state(origin, require_same_origin))
        .with_state(service);
    end_session.merge(action)
}

async fn opened(
    State(page): State<Arc<PathBuf>>,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    sign_out_page(&page, query.as_deref().unwrap_or_default().as_bytes()).await
}

/// The body only: a query of a `POST` is ignored.
async fn posted(
    State(page): State<Arc<PathBuf>>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, ApiError> {
    let form = body.ok().filter(|_| is_form(&headers));
    sign_out_page(&page, form.as_deref().unwrap_or_default()).await
}

/// The same page whatever the request and the cookie. A request too large to come back travels
/// empty, and the person can still sign out.
async fn sign_out_page(path: &Path, request: &[u8]) -> Result<Response, ApiError> {
    let unreadable = || {
        tracing::error!(event = "sign_out_page_unreadable");
        ApiError::Internal
    };
    let page = tokio::fs::read_to_string(path)
        .await
        .map_err(|_| unreadable())?;
    if page.matches(PLACEHOLDER).count() != 1 {
        return Err(unreadable());
    }
    let request = if request.len() > MAX_SIGN_OUT_REQUEST_BYTES {
        &[]
    } else {
        request
    };
    let body = page.replace(PLACEHOLDER, &URL_SAFE_NO_PAD.encode(request));
    let html = HeaderValue::from_static("text/html; charset=utf-8");
    let uncached = HeaderValue::from_static("no-store");
    Ok(([(CONTENT_TYPE, html), (CACHE_CONTROL, uncached)], body).into_response())
}

/// The cookie is kept unless the answer is that the person is signed out.
async fn sign_out(
    State(service): State<Arc<SignOutService>>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Result<Json<SignOutCallRequest>, JsonRejection>,
) -> Result<Response, ApiError> {
    let call = accept(query, body)?;
    let request = URL_SAFE_NO_PAD
        .decode(&call.request)
        .map_err(|_| ApiError::InvalidRequest)?;
    let session = BrowserCookie::Session.read(&headers);
    // Spawned so a client disconnect cannot drop the change half done.
    let end = async move {
        service
            .sign_out(&request, session.as_ref(), call.confirmed)
            .await
    };
    let answer = tokio::spawn(end.in_current_span())
        .await
        .map_err(|_| ApiError::Internal)??;
    Ok(match answer {
        SignOutAnswer::Confirm { username } => {
            let username = username.as_str().to_owned();
            (NO_STORE, Json(SignOutCallResponse::Confirm { username })).into_response()
        }
        SignOutAnswer::SignedOut { return_to } => {
            let cleared = AppendHeaders([(SET_COOKIE, BrowserCookie::Session.clear())]);
            let response = SignOutCallResponse::SignedOut { return_to };
            (NO_STORE, cleared, Json(response)).into_response()
        }
    })
}

impl From<SignOutFailure> for ApiError {
    fn from(error: SignOutFailure) -> Self {
        match error {
            SignOutFailure::Unavailable(_) => Self::Unavailable,
        }
    }
}
