use std::time::Duration;

use axum::Router;
use axum::http::header::{
    CONTENT_SECURITY_POLICY, REFERRER_POLICY, STRICT_TRANSPORT_SECURITY, X_CONTENT_TYPE_OPTIONS,
};
use axum::http::{HeaderName, HeaderValue, Request, Response, StatusCode};
use tower_http::limit::RequestBodyLimitLayer;
use tower_http::set_header::SetResponseHeaderLayer;
use tower_http::timeout::TimeoutLayer;
use tower_http::trace::TraceLayer;
use tracing::Span;

const BODY_LIMIT_BYTES: usize = 16 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const CSP: &str = "default-src 'self'; base-uri 'none'; form-action 'none'; \
frame-ancestors 'none'; object-src 'none'";
const COOP: HeaderName = HeaderName::from_static("cross-origin-opener-policy");

pub fn harden(router: Router) -> Router {
    let secure = |name: HeaderName, value: &'static str| {
        SetResponseHeaderLayer::overriding(name, HeaderValue::from_static(value))
    };
    router
        .layer(
            TraceLayer::new_for_http()
                .make_span_with(request_span)
                .on_request(())
                .on_response(log_response)
                .on_failure(()),
        )
        .layer(RequestBodyLimitLayer::new(BODY_LIMIT_BYTES))
        .layer(TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            REQUEST_TIMEOUT,
        ))
        .layer(secure(CONTENT_SECURITY_POLICY, CSP))
        .layer(secure(X_CONTENT_TYPE_OPTIONS, "nosniff"))
        .layer(secure(REFERRER_POLICY, "no-referrer"))
        .layer(secure(STRICT_TRANSPORT_SECURITY, "max-age=31536000"))
        .layer(secure(COOP, "same-origin"))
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
    use super::route_label;

    #[test]
    fn labels_are_fixed() {
        assert_eq!(route_label("/"), "entry");
        assert_eq!(route_label("/assets/app-1a2b.js"), "asset");
        assert_eq!(route_label("/admin"), "unmatched");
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
