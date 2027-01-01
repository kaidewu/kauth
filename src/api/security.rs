use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::header::{
    ACCESS_CONTROL_ALLOW_ORIGIN, CONTENT_SECURITY_POLICY, REFERRER_POLICY,
    STRICT_TRANSPORT_SECURITY, X_CONTENT_TYPE_OPTIONS,
};
use axum::http::{HeaderName, HeaderValue, Request, Response, StatusCode};
use axum::middleware::map_response;
use tower_http::limit::RequestBodyLimitLayer;
use tower_http::set_header::SetResponseHeaderLayer;
use tower_http::timeout::TimeoutLayer;
use tower_http::trace::TraceLayer;
use tracing::Span;

pub(super) const BODY_LIMIT_BYTES: usize = 16 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const CSP: &str = "default-src 'self'; base-uri 'none'; form-action 'none'; \
frame-ancestors 'none'; object-src 'none'";
const THEME_FILE_CSP: &str = "default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; \
form-action 'none'; frame-ancestors 'none'; sandbox";
/// The hash is of the script of `domain/scene.html`; `blob:` lets its worker load its own text.
/// No `frame-ancestors`: the console frames a scene from an opaque parent.
const SCENE_CSP: &str = "default-src 'none'; \
script-src 'sha256-/kNDM19ucPOGvb22UaqC32oQ8s2S5p6QeJ+5eqgIm6U=' blob:; style-src 'unsafe-inline'; \
worker-src blob:; base-uri 'none'; form-action 'none'; sandbox allow-scripts";
/// The draft of a theme is framed by the console: opaque, and without a way to call anything.
const PREVIEW_CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; \
font-src 'self'; img-src 'self'; frame-src 'self'; base-uri 'none'; form-action 'none'; \
frame-ancestors 'self'; sandbox allow-scripts";
const COOP: HeaderName = HeaderName::from_static("cross-origin-opener-policy");

/// A handler picks another policy by adding it to the response extensions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum ResponsePolicy {
    #[default]
    Strict,
    Asset,
    ThemeFile,
    Scene,
    Preview,
}

impl ResponsePolicy {
    fn content_security_policy(self) -> &'static str {
        match self {
            Self::Strict | Self::Asset => CSP,
            Self::ThemeFile => THEME_FILE_CSP,
            Self::Scene => SCENE_CSP,
            Self::Preview => PREVIEW_CSP,
        }
    }

    fn opener_policy(self) -> Option<&'static str> {
        match self {
            Self::Strict | Self::Asset => Some("same-origin"),
            Self::ThemeFile | Self::Scene | Self::Preview => None,
        }
    }

    fn allow_any_origin(self) -> bool {
        matches!(self, Self::Asset | Self::ThemeFile)
    }
}

/// Sets or removes each header, so that a handler cannot weaken a policy with one of its own.
async fn apply_policy<B>(mut response: Response<B>) -> Response<B> {
    let policy: ResponsePolicy = response.extensions().get().copied().unwrap_or_default();
    let headers = response.headers_mut();
    headers.insert(
        CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(policy.content_security_policy()),
    );
    match policy.opener_policy() {
        Some(value) => headers.insert(COOP, HeaderValue::from_static(value)),
        None => headers.remove(COOP),
    };
    if policy.allow_any_origin() {
        headers.insert(ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
    } else {
        headers.remove(ACCESS_CONTROL_ALLOW_ORIGIN);
    }
    response
}

/// The common body limit covers `small` and its fallback. `large` brings its own.
pub fn harden(small: Router, large: Router) -> Router {
    let secure = |name: HeaderName, value: &'static str| {
        SetResponseHeaderLayer::overriding(name, HeaderValue::from_static(value))
    };
    small
        .layer(RequestBodyLimitLayer::new(BODY_LIMIT_BYTES))
        .merge(large)
        .layer(
            TraceLayer::new_for_http()
                .make_span_with(request_span)
                .on_request(())
                .on_response(log_response)
                .on_failure(()),
        )
        .layer(TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            REQUEST_TIMEOUT,
        ))
        .layer(secure(X_CONTENT_TYPE_OPTIONS, "nosniff"))
        .layer(secure(REFERRER_POLICY, "no-referrer"))
        .layer(secure(STRICT_TRANSPORT_SECURITY, "max-age=31536000"))
        .layer(map_response(apply_policy::<Body>))
}

fn route_label(path: &str) -> &'static str {
    if path == "/" {
        "entry"
    } else if path == "/enroll" {
        "enroll_page"
    } else if path == "/api/v1/enrollment/options" {
        "enroll_options"
    } else if path == "/api/v1/enrollment/credential" {
        "enroll_credential"
    } else if path == "/console" {
        "console_page"
    } else if path == "/api/v1/sign-in/options" {
        "sign_in_options"
    } else if path == "/api/v1/sign-in/credential" {
        "sign_in_credential"
    } else if path == "/api/v1/session" {
        "session"
    } else if path == "/api/v1/accounts" {
        "accounts"
    } else if path.starts_with("/api/v1/accounts/") && path.ends_with("/activation-code") {
        "account_activation_code"
    } else if path.starts_with("/api/v1/accounts/") && path.ends_with("/disable") {
        "account_disable"
    } else if path.starts_with("/api/v1/accounts/") && path.ends_with("/reactivate") {
        "account_reactivate"
    } else if path.starts_with("/api/v1/accounts/") && path.ends_with("/groups") {
        "account_groups"
    } else if path.starts_with("/api/v1/accounts/") && path.ends_with("/recover") {
        "account_recover"
    } else if path.starts_with("/api/v1/accounts/") && path.ends_with("/administrator") {
        "account_administrator"
    } else if path.starts_with("/api/v1/accounts/") && path.ends_with("/email") {
        "account_email"
    } else if path.starts_with("/api/v1/accounts/") && path.ends_with("/sessions") {
        "account_sessions"
    } else if path.starts_with("/api/v1/accounts/") && path.contains("/sessions/") {
        "account_session"
    } else if path
        .strip_prefix("/api/v1/accounts/")
        .is_some_and(|id| !id.is_empty() && !id.contains('/'))
    {
        "account"
    } else if path == "/groups" {
        "groups_page"
    } else if path == "/api/v1/groups" {
        "groups"
    } else if path
        .strip_prefix("/api/v1/groups/")
        .is_some_and(|id| !id.is_empty() && !id.contains('/'))
    {
        "group"
    } else if path.starts_with("/api/v1/groups/") && path.ends_with("/applications") {
        "group_applications"
    } else if path.starts_with("/api/v1/groups/") && path.ends_with("/members") {
        "group_members"
    } else if path.starts_with("/api/v1/groups/") && path.contains("/members/") {
        "group_member"
    } else if path == "/applications" {
        "applications_page"
    } else if path == "/api/v1/applications" {
        "applications"
    } else if path.starts_with("/api/v1/applications/") && path.ends_with("/groups") {
        "application_groups"
    } else if path.starts_with("/api/v1/applications/") && path.contains("/groups/") {
        "application_group"
    } else if path
        .strip_prefix("/api/v1/applications/")
        .is_some_and(|id| !id.is_empty() && !id.contains('/'))
    {
        "application"
    } else if path.starts_with("/api/v1/applications/") && path.ends_with("/secret") {
        "application_secret"
    } else if path.starts_with("/api/v1/applications/") && path.ends_with("/theme") {
        "application_theme"
    } else if path == "/audit" {
        "audit_page"
    } else if path == "/api/v1/audit-events" {
        "audit_events"
    } else if path == "/passkeys" {
        "passkeys_page"
    } else if path == "/api/v1/passkeys" {
        "passkeys"
    } else if path == "/api/v1/passkeys/options" {
        "passkey_options"
    } else if path == "/api/v1/passkeys/verification"
        || (path.starts_with("/api/v1/passkeys/") && path.ends_with("/verification"))
    {
        "passkey_verification"
    } else if path.starts_with("/api/v1/passkeys/") && path.ends_with("/removal") {
        "passkey_removal"
    } else if path == "/api/v1/openapi.json" {
        "openapi"
    } else if path == "/.well-known/openid-configuration" {
        "oidc_discovery"
    } else if path == "/oidc/jwks" {
        "oidc_jwks"
    } else if path == "/oidc/authorize" {
        "oidc_authorize"
    } else if path == "/oidc/token" {
        "oidc_token"
    } else if path == "/oidc/logout" {
        "oidc_logout"
    } else if path == "/api/v1/sign-out" {
        "sign_out"
    } else if path.starts_with("/assets/") {
        "asset"
    } else if path.starts_with("/theme-files/") {
        "theme_file"
    } else if path == "/themes" {
        "themes_page"
    } else if path == "/api/v1/themes" {
        "themes"
    } else if path.starts_with("/api/v1/themes/") && path.contains("/files/") {
        "theme_code_file"
    } else if path.starts_with("/api/v1/themes/") && path.contains("/preview/") {
        "theme_preview"
    } else if path.starts_with("/api/v1/themes/") && path.ends_with("/publication") {
        "theme_publication"
    } else if path.starts_with("/api/v1/themes/") && path.ends_with("/draft") {
        "theme_draft"
    } else if path
        .strip_prefix("/api/v1/themes/")
        .is_some_and(|id| !id.is_empty() && !id.contains('/'))
    {
        "theme"
    } else if path == "/api/v1/default-theme" {
        "default_theme"
    } else {
        "unmatched"
    }
}

fn request_span<B>(request: &Request<B>) -> Span {
    tracing::info_span!(
        "request",
        method = %request.method(),
        route = route_label(request.uri().path()),
    )
}

fn log_response<B>(response: &Response<B>, latency: Duration, _span: &Span) {
    tracing::info!(
        event = "http_request",
        status = response.status().as_u16(),
        latency_ms = u64::try_from(latency.as_millis()).unwrap_or(u64::MAX),
    );
}

#[cfg(test)]
mod tests {
    use axum::Router;
    use axum::body::Body;
    use axum::http::{Request, Response, StatusCode};
    use axum::routing::get;
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use sha2::{Digest, Sha256};
    use tower::ServiceExt;

    use super::{ResponsePolicy, SCENE_CSP, apply_policy, harden, route_label};

    const STRICT: &str = "default-src 'self'; base-uri 'none'; form-action 'none'; \
                          frame-ancestors 'none'; object-src 'none'";

    fn weakened(policy: Option<ResponsePolicy>) -> Response<()> {
        let mut response = Response::builder()
            .header("content-security-policy", "default-src *")
            .header("content-security-policy", "script-src *")
            .header("cross-origin-opener-policy", "unsafe-none")
            .header("access-control-allow-origin", "https://other.example")
            .body(())
            .expect("response");
        if let Some(policy) = policy {
            response.extensions_mut().insert(policy);
        }
        response
    }

    fn all<'a, B>(response: &'a Response<B>, name: &str) -> Vec<&'a str> {
        let values = response.headers().get_all(name).iter();
        values.map(|value| value.to_str().expect("ascii")).collect()
    }

    #[tokio::test]
    async fn a_handler_cannot_weaken_a_policy() {
        let strict = apply_policy(weakened(None)).await;
        assert_eq!(all(&strict, "content-security-policy"), [STRICT]);
        assert_eq!(all(&strict, "cross-origin-opener-policy"), ["same-origin"]);
        assert!(all(&strict, "access-control-allow-origin").is_empty());

        let file = apply_policy(weakened(Some(ResponsePolicy::ThemeFile))).await;
        assert_eq!(
            all(&file, "content-security-policy"),
            [
                "default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; \
              form-action 'none'; frame-ancestors 'none'; sandbox"
            ]
        );
        assert!(all(&file, "cross-origin-opener-policy").is_empty());
        assert_eq!(all(&file, "access-control-allow-origin"), ["*"]);

        let scene = apply_policy(weakened(Some(ResponsePolicy::Scene))).await;
        assert_eq!(all(&scene, "content-security-policy"), [SCENE_CSP]);
        assert!(all(&scene, "cross-origin-opener-policy").is_empty());
        assert!(all(&scene, "access-control-allow-origin").is_empty());

        let asset = apply_policy(weakened(Some(ResponsePolicy::Asset))).await;
        assert_eq!(all(&asset, "content-security-policy"), [STRICT]);
        assert_eq!(all(&asset, "cross-origin-opener-policy"), ["same-origin"]);
        assert_eq!(all(&asset, "access-control-allow-origin"), ["*"]);

        let preview = apply_policy(weakened(Some(ResponsePolicy::Preview))).await;
        assert_eq!(
            all(&preview, "content-security-policy"),
            [
                "default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; \
                 img-src 'self'; frame-src 'self'; base-uri 'none'; form-action 'none'; \
                 frame-ancestors 'self'; sandbox allow-scripts"
            ]
        );
        assert!(all(&preview, "cross-origin-opener-policy").is_empty());
        assert!(all(&preview, "access-control-allow-origin").is_empty());
    }

    const SCENE_DOCUMENT: &str = include_str!("../domain/scene.html");

    fn digest(parts: &[&str]) -> String {
        STANDARD.encode(Sha256::digest(parts.concat()))
    }

    #[test]
    fn the_scene_policy_allows_the_script_of_the_document() {
        let (_, rest) = SCENE_DOCUMENT.split_once("<script>").expect("script");
        let (script, rest) = rest.split_once("</script>").expect("end of script");
        assert!(!rest.contains("<script"));
        let source = format!("'sha256-{}'", digest(&[script]));
        assert!(SCENE_CSP.contains(&source), "{source}");
    }

    #[test]
    fn the_scene_document_and_policy_are_pinned() {
        assert_eq!(
            digest(&[SCENE_DOCUMENT, SCENE_CSP]),
            "iMdXMaYqsci5srUUTzv/w2It54Npc5S8nxDJFmrsWBo=",
            "browsers keep a scene for a year: raise REVISION in services/built_in_themes.rs, \
             add a migration `UPDATE theme_versions SET address = gen_random_uuid()` for the \
             stored versions, then pin the new digest"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_timeout_is_strict() {
        let never = get(std::future::pending::<()>);
        let router = harden(Router::new().route("/", never), Router::new());
        let request = Request::get("/").body(Body::empty()).expect("request");
        let response = router.oneshot(request).await.expect("response");
        assert_eq!(response.status(), StatusCode::REQUEST_TIMEOUT);
        assert_eq!(all(&response, "content-security-policy"), [STRICT]);
        assert_eq!(
            all(&response, "cross-origin-opener-policy"),
            ["same-origin"]
        );
        assert!(all(&response, "access-control-allow-origin").is_empty());
    }

    #[test]
    fn labels_are_fixed() {
        assert_eq!(route_label("/"), "entry");
        assert_eq!(route_label("/assets/app-1a2b.js"), "asset");
        assert_eq!(route_label("/theme-files/x/theme.css"), "theme_file");
        assert_eq!(route_label("/admin"), "unmatched");
        for (path, label) in [
            ("/api/v1/themes", "themes"),
            ("/api/v1/themes/x", "theme"),
            ("/api/v1/themes/x/files/theme.css", "theme_code_file"),
            ("/api/v1/themes/x/publication", "theme_publication"),
            ("/api/v1/themes/x/draft", "theme_draft"),
            ("/api/v1/themes/", "unmatched"),
            ("/api/v1/themes/x/y", "unmatched"),
        ] {
            assert_eq!(route_label(path), label);
        }
        assert_eq!(route_label("/enroll"), "enroll_page");
        assert_eq!(route_label("/api/v1/enrollment/options"), "enroll_options");
        assert_eq!(
            route_label("/api/v1/enrollment/credential"),
            "enroll_credential"
        );
        assert_eq!(route_label("/console"), "console_page");
        assert_eq!(route_label("/api/v1/sign-in/options"), "sign_in_options");
        assert_eq!(
            route_label("/api/v1/sign-in/credential"),
            "sign_in_credential"
        );
        assert_eq!(route_label("/api/v1/session"), "session");
        assert_eq!(route_label("/api/v1/accounts"), "accounts");
        assert_eq!(
            route_label("/api/v1/accounts/00000000-0000-0000-0000-000000000002/activation-code"),
            "account_activation_code"
        );
        assert_eq!(route_label("/api/v1/openapi.json"), "openapi");
        assert_eq!(
            route_label("/.well-known/openid-configuration"),
            "oidc_discovery"
        );
        assert_eq!(route_label("/oidc/jwks"), "oidc_jwks");
        assert_eq!(route_label("/oidc/authorize"), "oidc_authorize");
        assert_eq!(route_label("/oidc/token"), "oidc_token");
        assert_eq!(route_label("/oidc/logout"), "oidc_logout");
        assert_eq!(route_label("/api/v1/sign-out"), "sign_out");
        assert_eq!(
            route_label("/api/v1/themes/x/preview/sign-in"),
            "theme_preview"
        );
        assert_eq!(route_label("/passkeys"), "passkeys_page");
        assert_eq!(route_label("/api/v1/passkeys"), "passkeys");
        assert_eq!(route_label("/api/v1/passkeys/options"), "passkey_options");
        for path in [
            "/api/v1/passkeys/verification",
            "/api/v1/passkeys/x/verification",
        ] {
            assert_eq!(route_label(path), "passkey_verification");
        }
        assert_eq!(route_label("/api/v1/passkeys/x/removal"), "passkey_removal");
        assert_eq!(route_label("/api/v1/accounts/x"), "account");
        assert_eq!(
            route_label("/api/v1/accounts/00000000-0000-0000-0000-000000000002/disable"),
            "account_disable"
        );
        assert_eq!(route_label("/api/v1/accounts/x/recover"), "account_recover");
        assert_eq!(route_label("/api/v1/accounts/x/email"), "account_email");
        assert_eq!(
            route_label("/api/v1/accounts/x/reactivate"),
            "account_reactivate"
        );
        assert_eq!(route_label("/api/v1/accounts/x/groups"), "account_groups");
        assert_eq!(
            route_label("/api/v1/accounts/x/administrator"),
            "account_administrator"
        );
        assert_eq!(
            route_label("/api/v1/accounts/x/sessions"),
            "account_sessions"
        );
        assert_eq!(
            route_label("/api/v1/accounts/x/sessions/y"),
            "account_session"
        );
        assert_eq!(route_label("/groups"), "groups_page");
        assert_eq!(route_label("/api/v1/groups"), "groups");
        assert_eq!(route_label("/api/v1/groups/x"), "group");
        assert_eq!(
            route_label("/api/v1/groups/x/applications"),
            "group_applications"
        );
        assert_eq!(route_label("/api/v1/groups/"), "unmatched");
        assert_eq!(route_label("/api/v1/groups/x/y"), "unmatched");
        assert_eq!(route_label("/api/v1/groups/x/members"), "group_members");
        assert_eq!(route_label("/api/v1/groups/x/members/y"), "group_member");
        assert_eq!(route_label("/applications"), "applications_page");
        assert_eq!(route_label("/api/v1/applications"), "applications");
        assert_eq!(
            route_label("/api/v1/applications/x/groups"),
            "application_groups"
        );
        assert_eq!(
            route_label("/api/v1/applications/x/groups/y"),
            "application_group"
        );
        assert_eq!(route_label("/api/v1/applications/x"), "application");
        assert_eq!(route_label("/api/v1/applications/secret"), "application");
        assert_eq!(
            route_label("/api/v1/applications/x/secret"),
            "application_secret"
        );
        assert_eq!(route_label("/api/v1/applications/"), "unmatched");
        assert_eq!(route_label("/api/v1/applications/x/y"), "unmatched");
        assert_eq!(route_label("/audit"), "audit_page");
        assert_eq!(route_label("/api/v1/audit-events"), "audit_events");
        assert_eq!(route_label("/api/v1/accounts/x/y"), "unmatched");
        assert_eq!(route_label("/api/v1/accounts/"), "unmatched");
        assert_eq!(route_label("/assets"), "unmatched");
    }
}
