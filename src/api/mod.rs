mod accounts;
mod applications;
mod audit;
mod authorize;
mod cookies;
mod enrollment;
mod error;
mod groups;
mod health;
mod oidc;
mod origin;
mod passkeys;
mod security;
mod session;
mod sign_in;
mod sign_out;
mod theme_code;
mod theme_files;
mod theme_preview;
mod themes;
mod token;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::extract::{FromRef, State};
use axum::handler::HandlerWithoutStateExt;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderValue, Method, StatusCode};
use axum::middleware::map_response;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use tower_http::services::ServeDir;
use tower_http::set_header::SetResponseHeaderLayer;

use crate::domain::{PublicOrigin, SigningKey};
use crate::services::{
    AccountService, ApplicationService, AuditService, AuthorizationService, EnrollmentService,
    GroupService, PasskeyService, SessionService, SignInService, SignOutService, ThemeService,
    TokenService,
};
use session::{AdministratorSession, CurrentSession};

pub use error::ApiError;
pub use health::health_router;

const IMMUTABLE_CACHE: &str = "public, max-age=31536000, immutable";

#[derive(Clone)]
struct WebRoot {
    index: PathBuf,
    enroll: PathBuf,
    console: PathBuf,
    passkeys: PathBuf,
    groups: PathBuf,
    applications: PathBuf,
    audit: PathBuf,
    themes: PathBuf,
    sessions: Arc<SessionService>,
}

impl FromRef<WebRoot> for Arc<SessionService> {
    fn from_ref(web: &WebRoot) -> Self {
        web.sessions.clone()
    }
}

/// Everything the public listener serves besides static files.
pub struct PublicServices {
    pub enrollment: Arc<EnrollmentService>,
    pub sign_in: Arc<SignInService>,
    pub sessions: Arc<SessionService>,
    pub accounts: Arc<AccountService>,
    pub passkeys: Arc<PasskeyService>,
    pub groups: Arc<GroupService>,
    pub applications: Arc<ApplicationService>,
    pub audit: Arc<AuditService>,
    pub authorization: Arc<AuthorizationService>,
    pub token: Arc<TokenService>,
    pub sign_out: Arc<SignOutService>,
    pub themes: Arc<ThemeService>,
    pub origin: PublicOrigin,
    pub signing_key: Arc<SigningKey>,
}

pub fn public_router(web_dir: &Path, services: PublicServices) -> Router {
    let assets = ServeDir::new(web_dir.join("assets"))
        .append_index_html_on_directories(false)
        .call_fallback_on_method_not_allowed(true)
        .fallback(unmatched.into_service());
    let assets = Router::new()
        .fallback_service(assets)
        .layer(SetResponseHeaderLayer::if_not_present(
            CACHE_CONTROL,
            HeaderValue::from_static(IMMUTABLE_CACHE),
        ))
        .layer(map_response(allow_any_origin));

    let theme_code = theme_code::theme_code_router(
        services.themes.clone(),
        services.sessions.clone(),
        services.origin.clone(),
    );
    let router = Router::new()
        .route("/", get(index))
        .route("/enroll", get(enroll))
        .route("/console", get(console))
        .route("/passkeys", get(passkeys_page))
        .route("/groups", get(groups_page))
        .route("/applications", get(applications_page))
        .route("/audit", get(audit_page))
        .merge(audit::audit_router(
            services.audit,
            services.sessions.clone(),
        ))
        .merge(authorize::authorize_router(
            services.authorization,
            services.themes.clone(),
            web_dir,
        ))
        .route("/themes", get(themes_page))
        .merge(theme_files::theme_files_router(services.themes.clone()))
        .merge(theme_preview::theme_preview_router(
            services.themes.clone(),
            services.sessions.clone(),
            web_dir,
        ))
        .merge(themes::themes_router(
            services.themes,
            services.sessions.clone(),
            services.origin.clone(),
        ))
        .merge(oidc::oidc_router(
            services.origin.clone(),
            services.signing_key,
        ))
        .merge(token::token_router(services.token))
        .merge(sign_out::sign_out_router(
            services.sign_out,
            services.origin.clone(),
            web_dir,
        ))
        .merge(enrollment::enrollment_router(services.enrollment))
        .merge(sign_in::sign_in_router(
            services.sign_in,
            services.origin.clone(),
        ))
        .merge(session::session_router(
            services.sessions.clone(),
            services.origin.clone(),
        ))
        .merge(accounts::accounts_router(
            services.accounts,
            services.sessions.clone(),
            services.origin.clone(),
        ))
        .merge(passkeys::passkeys_router(
            services.passkeys,
            services.sessions.clone(),
            services.origin.clone(),
        ))
        .merge(groups::groups_router(
            services.groups,
            services.sessions.clone(),
            services.origin.clone(),
        ))
        .merge(applications::applications_router(
            services.applications,
            services.sessions.clone(),
            services.origin,
        ))
        .nest_service("/assets", assets)
        .method_not_allowed_fallback(unmatched)
        .fallback(unmatched)
        .with_state(WebRoot {
            index: web_dir.join("index.html"),
            enroll: web_dir.join("enroll.html"),
            console: web_dir.join("console.html"),
            passkeys: web_dir.join("passkeys.html"),
            groups: web_dir.join("groups.html"),
            applications: web_dir.join("applications.html"),
            audit: web_dir.join("audit.html"),
            themes: web_dir.join("themes.html"),
            sessions: services.sessions,
        });
    security::harden(router, theme_code)
}

/// A preview page has an opaque origin, from which a module loads only with this.
async fn allow_any_origin(mut response: Response) -> Response {
    if response.status().is_success() || response.status() == StatusCode::NOT_MODIFIED {
        response
            .extensions_mut()
            .insert(security::ResponsePolicy::Asset);
    }
    response
}

async fn index(State(web): State<WebRoot>) -> Result<impl IntoResponse, ApiError> {
    page(&web.index, "index_unreadable", "no-cache").await
}

async fn enroll(State(web): State<WebRoot>) -> Result<impl IntoResponse, ApiError> {
    page(&web.enroll, "enroll_page_unreadable", "no-cache").await
}

/// Without a session the browser is sent to the constant sign-in page.
async fn console(
    State(web): State<WebRoot>,
    session: Result<AdministratorSession, ApiError>,
) -> Result<Response, ApiError> {
    signed_in_page(session, &web.console, "console_page_unreadable").await
}

async fn groups_page(
    State(web): State<WebRoot>,
    session: Result<AdministratorSession, ApiError>,
) -> Result<Response, ApiError> {
    signed_in_page(session, &web.groups, "groups_page_unreadable").await
}

async fn applications_page(
    State(web): State<WebRoot>,
    session: Result<AdministratorSession, ApiError>,
) -> Result<Response, ApiError> {
    signed_in_page(session, &web.applications, "applications_page_unreadable").await
}

async fn audit_page(
    State(web): State<WebRoot>,
    session: Result<AdministratorSession, ApiError>,
) -> Result<Response, ApiError> {
    signed_in_page(session, &web.audit, "audit_page_unreadable").await
}

async fn themes_page(
    State(web): State<WebRoot>,
    session: Result<AdministratorSession, ApiError>,
) -> Result<Response, ApiError> {
    signed_in_page(session, &web.themes, "themes_page_unreadable").await
}

async fn passkeys_page(
    State(web): State<WebRoot>,
    session: Result<CurrentSession, ApiError>,
) -> Result<Response, ApiError> {
    signed_in_page(session, &web.passkeys, "passkeys_page_unreadable").await
}

async fn signed_in_page<S>(
    session: Result<S, ApiError>,
    path: &Path,
    event: &'static str,
) -> Result<Response, ApiError> {
    match session {
        Ok(_) => Ok(page(path, event, "no-store").await?.into_response()),
        Err(ApiError::Unauthenticated) => {
            Ok(([(CACHE_CONTROL, "no-store")], Redirect::to("/")).into_response())
        }
        Err(error) => Err(error),
    }
}

async fn page(
    path: &Path,
    event: &'static str,
    cache: &'static str,
) -> Result<impl IntoResponse + use<>, ApiError> {
    let body = tokio::fs::read(path).await.map_err(|_| {
        tracing::error!(event = event);
        ApiError::Internal
    })?;
    Ok((
        [
            (CONTENT_TYPE, "text/html; charset=utf-8"),
            (CACHE_CONTROL, cache),
        ],
        body,
    ))
}

pub(crate) async fn unmatched(method: Method) -> ApiError {
    if matches!(method, Method::GET | Method::HEAD) {
        ApiError::NotFound
    } else {
        ApiError::MethodNotAllowed
    }
}
