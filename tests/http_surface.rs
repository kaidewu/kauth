mod common;

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, Response, StatusCode, header};
use kauth::api::health_router;
use kauth::domain::{GRAPHITE, NOSTROMO, scene_document};
use kauth::services::HealthService;
use kauth::services::built_in_themes::{BuiltInTheme, built_in_themes};
use kauth::storage::SharedDependencies;
use tower::ServiceExt;

const INDEX: &str = "<!doctype html><main><h1>Kauth</h1></main>";
const ENROLL: &str = "<!doctype html><main><h1>Enroll</h1></main>";
const ASSET: &str = "console.log('synthetic');";

fn web_dir() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("kauth-web-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("assets")).unwrap();
        std::fs::write(dir.join("index.html"), INDEX).unwrap();
        std::fs::write(dir.join("enroll.html"), ENROLL).unwrap();
        std::fs::write(dir.join("console.html"), "synthetic console").unwrap();
        std::fs::write(dir.join("passkeys.html"), "synthetic passkeys").unwrap();
        std::fs::write(dir.join("groups.html"), "synthetic groups").unwrap();
        std::fs::write(dir.join("applications.html"), "synthetic applications").unwrap();
        std::fs::write(dir.join("audit.html"), "synthetic audit").unwrap();
        std::fs::write(dir.join("themes.html"), "synthetic themes").unwrap();
        std::fs::write(dir.join("denied.html"), "synthetic denial").unwrap();
        std::fs::write(dir.join("sign-out.html"), "end-session-request").unwrap();
        std::fs::write(
            dir.join("invalid-request.html"),
            "synthetic invalid request",
        )
        .unwrap();
        std::fs::write(dir.join("assets/app-1a2b3c.js"), ASSET).unwrap();
        dir
    })
    .clone()
}

async fn call(router: &Router, method: Method, path: &str) -> Response<Body> {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .body(Body::empty())
        .unwrap();
    router.clone().oneshot(request).await.unwrap()
}

async fn text(response: Response<Body>) -> String {
    String::from_utf8(
        to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap()
}

const ORIGIN: &str = "https://auth.example.com";

fn router_for(dir: &std::path::Path) -> Router {
    common::http::router_for(SharedDependencies::default(), ORIGIN, dir)
}

fn public() -> Router {
    router_for(&web_dir())
}

fn health() -> Router {
    health_router(Arc::new(HealthService::new(SharedDependencies::default())))
}

fn header_of<'a>(response: &'a Response<Body>, name: &str) -> &'a str {
    response
        .headers()
        .get(name)
        .unwrap_or_else(|| panic!("missing {name}"))
        .to_str()
        .unwrap()
}

#[tokio::test]
async fn root_serves_index_with_no_cache() {
    let response = call(&public(), Method::GET, "/").await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(header_of(&response, "cache-control"), "no-cache");
    assert!(header_of(&response, "content-type").starts_with("text/html"));
    assert_eq!(text(response).await, INDEX);
}

#[tokio::test]
async fn head_root_has_no_body() {
    let response = call(&public(), Method::HEAD, "/").await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(text(response).await.is_empty());
}

#[tokio::test]
async fn assets_are_immutable() {
    let response = call(&public(), Method::GET, "/assets/app-1a2b3c.js").await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        header_of(&response, "cache-control"),
        "public, max-age=31536000, immutable"
    );
    assert_eq!(text(response).await, ASSET);
}

#[tokio::test]
async fn unlisted_paths_return_json_404() {
    let paths = [
        "/admin",
        "/bootstrap",
        "/register",
        "/signup",
        "/enroll/",
        "/enroll.html",
        "/console/",
        "/console.html",
        "/passkeys/",
        "/passkeys.html",
        "/groups/",
        "/groups.html",
        "/applications/",
        "/applications.html",
        "/audit/",
        "/audit.html",
        "/themes/",
        "/themes.html",
        "/denied.html",
        "/invalid-request.html",
        "/oidc/authorize/",
        "/oidc/token",
        "/api/v1/sign-in/options",
        "/api/v1/sign-in/credential",
        "/api/v1/enrollment/options",
        "/api/v1/enrollment/credential",
        "/healthz/live",
        "/healthz/ready",
        "/index.html",
        "/assets",
        "/assets/",
        "/assets/missing.js",
        "/assets/../index.html",
        "/assets/%2e%2e/index.html",
    ];
    for path in paths {
        let response = call(&public(), Method::GET, path).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
        assert_eq!(
            header_of(&response, "content-type"),
            "application/json",
            "{path}"
        );
        assert_eq!(text(response).await, r#"{"error":"not_found"}"#, "{path}");
    }
}

#[tokio::test]
async fn writes_return_json_405() {
    for path in [
        "/",
        "/enroll",
        "/console",
        "/passkeys",
        "/groups",
        "/applications",
        "/audit",
        "/api/v1/audit-events",
        "/themes",
        "/oidc/authorize",
        "/assets/app-1a2b3c.js",
        "/admin",
    ] {
        for method in [Method::POST, Method::PUT, Method::DELETE, Method::PATCH] {
            let response = call(&public(), method.clone(), path).await;
            assert_eq!(
                response.status(),
                StatusCode::METHOD_NOT_ALLOWED,
                "{method} {path}"
            );
            assert_eq!(text(response).await, r#"{"error":"method_not_allowed"}"#);
        }
    }
}

/// `POST` is the create operation of themes; a file takes only `PUT` and `DELETE`.
#[tokio::test]
async fn theme_operations_accept_no_other_write() {
    for (path, methods) in [
        (
            "/api/v1/themes",
            vec![Method::PUT, Method::DELETE, Method::PATCH],
        ),
        (
            "/api/v1/themes/x/files/theme.css",
            vec![Method::POST, Method::PATCH],
        ),
    ] {
        for method in methods {
            let response = call(&public(), method.clone(), path).await;
            let status = response.status();
            assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{method} {path}");
            assert_eq!(text(response).await, r#"{"error":"method_not_allowed"}"#);
        }
    }
}

/// The 16 KB limit stays on everything but the save of a theme file, unknown paths included.
#[tokio::test]
async fn only_a_theme_file_takes_more_than_the_common_limit() {
    const COMMON: usize = 16 * 1024;
    let theme = "/api/v1/themes/x";
    for (method, path) in [
        (Method::POST, "/admin".to_owned()),
        (Method::POST, "/api/v1/themes".to_owned()),
        (Method::POST, format!("{theme}/publication")),
        (Method::DELETE, format!("{theme}/draft")),
        (Method::PUT, format!("{theme}/files")),
        (Method::DELETE, format!("{theme}/files/logo.png")),
    ] {
        let request = Request::builder()
            .method(method.clone())
            .uri(&path)
            // The route of a theme file checks the origin before the limit of its removal.
            .header(header::ORIGIN, ORIGIN)
            .header(header::CONTENT_LENGTH, COMMON + 1)
            .body(Body::from(vec![0u8; COMMON + 1]))
            .unwrap();
        let response = public().oneshot(request).await.unwrap();
        let status = response.status();
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{method} {path}");
        assert_strict(&response);
    }
}

/// `POST` is the create operation; every other write stays unrouted.
#[tokio::test]
async fn accounts_accept_no_other_write() {
    for method in [Method::PUT, Method::DELETE, Method::PATCH] {
        for origin in [None, Some(ORIGIN)] {
            let headers: Vec<_> = origin.map(|o| (header::ORIGIN, o)).into_iter().collect();
            let response = with_headers(method.clone(), "/api/v1/accounts", &headers, "").await;
            assert_eq!(
                response.status(),
                StatusCode::METHOD_NOT_ALLOWED,
                "{method} {origin:?}"
            );
            assert_eq!(text(response).await, r#"{"error":"method_not_allowed"}"#);
        }
    }
}

#[tokio::test]
async fn missing_index_is_internal_error() {
    let dir = std::env::temp_dir().join(format!("kauth-empty-web-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let response = call(&router_for(&dir), Method::GET, "/").await;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(text(response).await, r#"{"error":"internal"}"#);
    let response = call(&router_for(&dir), Method::GET, "/enroll").await;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn security_headers_on_every_response() {
    for (method, path) in [
        (Method::GET, "/"),
        (Method::GET, "/enroll"),
        (Method::GET, "/console"),
        (Method::GET, "/passkeys"),
        (Method::GET, "/groups"),
        (Method::GET, "/api/v1/groups"),
        (Method::GET, "/applications"),
        (Method::GET, "/api/v1/applications"),
        (Method::GET, "/audit"),
        (Method::GET, "/api/v1/audit-events"),
        (Method::GET, "/themes"),
        (Method::GET, "/api/v1/themes"),
        (Method::PUT, "/api/v1/default-theme"),
        (
            Method::DELETE,
            "/api/v1/applications/00000000-0000-0000-0000-000000000005/theme",
        ),
        (Method::GET, "/api/v1/passkeys"),
        (Method::GET, "/api/v1/session"),
        (Method::POST, "/api/v1/sign-in/options"),
        (Method::POST, "/api/v1/enrollment/options"),
        (Method::GET, "/admin"),
        (Method::POST, "/"),
        (Method::GET, "/.well-known/openid-configuration"),
        (Method::GET, "/oidc/jwks"),
        (Method::GET, "/oidc/authorize"),
        (Method::POST, "/oidc/token"),
        (Method::GET, "/oidc/logout"),
        (Method::POST, "/oidc/logout"),
        (Method::POST, "/api/v1/sign-out"),
        (Method::GET, "/assets/missing.js"),
        (Method::GET, "/theme-files/x/theme.css"),
        (Method::POST, "/theme-files/x/theme.css"),
        (Method::GET, "/theme-files/x/scene"),
        (Method::POST, "/theme-files/x/scene"),
    ] {
        let response = call(&public(), method, path).await;
        assert_strict(&response);
    }
}

#[tokio::test]
async fn an_asset_may_be_read_from_an_opaque_page() {
    let path = "/assets/app-1a2b3c.js";
    let found = call(&public(), Method::GET, path).await;
    assert_eq!(found.status(), StatusCode::OK);
    let request = Request::get(path)
        .header(header::IF_MODIFIED_SINCE, "Fri, 01 Jan 2100 00:00:00 GMT")
        .body(Body::empty())
        .unwrap();
    let kept = public().oneshot(request).await.unwrap();
    assert_eq!(kept.status(), StatusCode::NOT_MODIFIED);
    for response in [found, kept] {
        assert_eq!(header_of(&response, "access-control-allow-origin"), "*");
        assert_eq!(
            header_of(&response, "content-security-policy"),
            "default-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'; \
             object-src 'none'"
        );
        assert_eq!(
            header_of(&response, "cross-origin-opener-policy"),
            "same-origin"
        );
        assert_eq!(header_of(&response, "x-content-type-options"), "nosniff");
        assert!(response.headers().get(header::SET_COOKIE).is_none());
    }
}

fn assert_strict(response: &Response<Body>) {
    let policies: Vec<_> = response
        .headers()
        .get_all("content-security-policy")
        .iter()
        .collect();
    assert_eq!(
        policies,
        [
            "default-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'; object-src 'none'"
        ]
    );
    assert_eq!(header_of(response, "x-content-type-options"), "nosniff");
    assert_eq!(header_of(response, "referrer-policy"), "no-referrer");
    assert_eq!(
        header_of(response, "strict-transport-security"),
        "max-age=31536000"
    );
    assert_eq!(
        header_of(response, "cross-origin-opener-policy"),
        "same-origin"
    );
    assert!(response.headers().get(header::SET_COOKIE).is_none());
    assert!(
        response
            .headers()
            .get("access-control-allow-origin")
            .is_none()
    );
}

fn built_in(id: uuid::Uuid) -> &'static BuiltInTheme {
    built_in_themes()
        .iter()
        .find(|theme| theme.theme == id)
        .expect("built-in theme")
}

fn graphite_version() -> uuid::Uuid {
    built_in(GRAPHITE).version
}

#[tokio::test]
async fn a_scene_is_public_immutable_and_isolated() {
    let nostromo = built_in(NOSTROMO);
    let path = format!("/theme-files/{}/scene", nostromo.version);
    let response = call(&public(), Method::GET, &path).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        header_of(&response, "content-type"),
        "text/html; charset=utf-8"
    );
    assert_eq!(
        header_of(&response, "cache-control"),
        "public, max-age=31536000, immutable"
    );
    assert_eq!(
        header_of(&response, "content-security-policy"),
        "default-src 'none'; script-src 'sha256-/kNDM19ucPOGvb22UaqC32oQ8s2S5p6QeJ+5eqgIm6U=' blob:; \
         style-src 'unsafe-inline'; worker-src blob:; base-uri 'none'; form-action 'none'; \
         sandbox allow-scripts"
    );
    assert!(
        response
            .headers()
            .get("cross-origin-opener-policy")
            .is_none()
    );
    assert!(
        response
            .headers()
            .get("access-control-allow-origin")
            .is_none()
    );
    assert_eq!(header_of(&response, "x-content-type-options"), "nosniff");
    let script = nostromo.file("scene.js").expect("scene");
    assert_eq!(text(response).await, scene_document(script));
}

#[tokio::test]
async fn a_theme_file_is_public_immutable_and_sandboxed() {
    for (name, content_type) in [
        ("theme.css", "text/css; charset=utf-8"),
        ("host-grotesk.woff2", "font/woff2"),
    ] {
        let path = format!("/theme-files/{}/{name}", graphite_version());
        let response = call(&public(), Method::GET, &path).await;
        assert_eq!(response.status(), StatusCode::OK, "{name}");
        assert_eq!(header_of(&response, "content-type"), content_type);
        assert_eq!(
            header_of(&response, "cache-control"),
            "public, max-age=31536000, immutable"
        );
        assert_eq!(header_of(&response, "access-control-allow-origin"), "*");
        assert_eq!(
            header_of(&response, "content-security-policy"),
            "default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; \
             frame-ancestors 'none'; sandbox"
        );
        assert!(
            response
                .headers()
                .get("cross-origin-opener-policy")
                .is_none()
        );
        assert_eq!(header_of(&response, "x-content-type-options"), "nosniff");
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert_eq!(Some(body.as_ref()), built_in(GRAPHITE).file(name));
    }
}

#[tokio::test]
async fn anything_else_under_theme_files_is_the_usual_404() {
    let log = common::captured_log();
    let version = graphite_version();
    let unknown = uuid::Uuid::from_u128(9);
    let paths = [
        format!("/theme-files/{version}/login.html"),
        format!("/theme-files/{version}/theme.json"),
        format!("/theme-files/{version}/scene.js"),
        format!("/theme-files/{}/scene.js", built_in(NOSTROMO).version),
        format!("/theme-files/{version}/scene"),
        // A name that is never served needs no database, whatever the version.
        format!("/theme-files/{unknown}/login.html"),
        "/theme-files/canary-version/scene".to_owned(),
        "/theme-files/canary%ff/scene".to_owned(),
        format!("/theme-files/{version}/basics.css"),
        "/theme-files/canary-version/theme.css".to_owned(),
        format!("/theme-files/{version}/%2e%2e%2fcanary"),
        format!("/theme-files/{version}/canary%ff.css"),
        "/theme-files/canary%ff/theme.css".to_owned(),
    ];
    for path in paths {
        let response = call(&public(), Method::GET, &path).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
        assert_strict(&response);
        assert_eq!(header_of(&response, "cache-control"), "no-store");
        assert_eq!(text(response).await, r#"{"error":"not_found"}"#, "{path}");
    }
    let log = String::from_utf8(log.lock().unwrap().clone()).unwrap();
    assert!(log.contains("theme_file"));
    assert!(!log.contains("canary"));
}

#[tokio::test]
async fn a_version_that_is_not_built_in_needs_the_database() {
    let unknown = uuid::Uuid::from_u128(9);
    for name in ["theme.css", "scene"] {
        let path = format!("/theme-files/{unknown}/{name}");
        let response = call(&public(), Method::GET, &path).await;
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE, "{path}");
        assert_strict(&response);
        assert_eq!(header_of(&response, "cache-control"), "no-store");
    }
}

#[tokio::test]
async fn authorization_without_dependencies() {
    let refused = call(&public(), Method::GET, "/oidc/authorize").await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    assert_eq!(header_of(&refused, "cache-control"), "no-store");
    assert_eq!(text(refused).await, "synthetic invalid request");

    let path = "/oidc/authorize?client_id=00000000-0000-0000-0000-000000000005";
    let response = call(&public(), Method::GET, path).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(header_of(&response, "cache-control"), "no-store");
    assert_eq!(text(response).await, r#"{"error":"unavailable"}"#);
}

#[tokio::test]
async fn token_exchange_without_dependencies() {
    // Base64 of a canonical client id and 64 hex digits.
    let basic = "Basic MDAwMDAwMDAtMDAwMC0wMDAwLTAwMDAtMDAwMDAwMDAwMDA1OmFiYWJhYmFiYWJhYmFiYWJhYmFiYWJh\
                 YmFiYWJhYmFiYWJhYmFiYWJhYmFiYWJhYmFiYWJhYmFiYWJhYmFiYWI=";
    for (authorization, status, body) in [
        (
            None,
            StatusCode::UNAUTHORIZED,
            r#"{"error":"invalid_client"}"#,
        ),
        (
            Some(basic),
            StatusCode::SERVICE_UNAVAILABLE,
            r#"{"error":"unavailable"}"#,
        ),
    ] {
        let headers: Vec<_> = authorization
            .map(|value| (header::AUTHORIZATION, value))
            .into_iter()
            .collect();
        let response = with_headers(Method::POST, "/oidc/token", &headers, "").await;
        assert_eq!(response.status(), status);
        assert_eq!(header_of(&response, "cache-control"), "no-store");
        assert_eq!(text(response).await, body);
    }
}

#[tokio::test]
async fn oversized_body_is_rejected() {
    let request = Request::builder()
        .method(Method::POST)
        .uri("/")
        .header(header::CONTENT_LENGTH, 32 * 1024)
        .body(Body::from(vec![0u8; 32 * 1024]))
        .unwrap();
    let response = public().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_strict(&response);
}

#[tokio::test]
async fn health_without_dependencies() {
    let live = call(&health(), Method::GET, "/healthz/live").await;
    assert_eq!(live.status(), StatusCode::OK);
    assert_eq!(text(live).await, r#"{"status":"ok"}"#);

    let ready = call(&health(), Method::GET, "/healthz/ready").await;
    assert_eq!(ready.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(text(ready).await, r#"{"status":"unavailable"}"#);
}

#[tokio::test]
async fn health_listener_serves_only_health_paths() {
    let response = call(&health(), Method::GET, "/").await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(text(response).await, r#"{"error":"not_found"}"#);

    let response = call(&health(), Method::POST, "/healthz/live").await;
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test]
async fn enroll_page_is_served_with_no_cache() {
    let response = call(&public(), Method::GET, "/enroll").await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(header_of(&response, "cache-control"), "no-cache");
    assert!(header_of(&response, "content-type").starts_with("text/html"));
    assert_eq!(text(response).await, ENROLL);
}

async fn post_body(path: &str, content_type: &str, body: &str) -> (StatusCode, String) {
    let request = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(header::CONTENT_TYPE, content_type)
        .body(Body::from(body.to_owned()))
        .unwrap();
    let response = public().oneshot(request).await.unwrap();
    assert_eq!(header_of(&response, "cache-control"), "no-store");
    assert!(response.headers().get(header::SET_COOKIE).is_none());
    (response.status(), text(response).await)
}

const BEGIN: &str = r#"{"username":"test-admin","code":"0123-4567-89AB-CDEF"}"#;
const FINISH: &str = r#"{"ceremony_id":"00000000-0000-0000-0000-000000000001","credential":{
    "id":"AAAA","rawId":"AAAA","type":"public-key","clientExtensionResults":{},
    "authenticatorAttachment":"platform",
    "response":{"attestationObject":"AAAA","clientDataJSON":"AAAA"}}}"#;

#[tokio::test]
async fn enrollment_is_unavailable_without_dependencies() {
    for (path, body) in [
        ("/api/v1/enrollment/options", BEGIN),
        ("/api/v1/enrollment/credential", FINISH),
    ] {
        let (status, text) = post_body(path, "application/json", body).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{path}");
        assert_eq!(text, r#"{"error":"unavailable"}"#);
    }
}

#[tokio::test]
async fn invalid_requests_get_a_fixed_body_that_echoes_nothing() {
    let options = "/api/v1/enrollment/options";
    let credential = "/api/v1/enrollment/credential";
    let extra = r#"{"username":"a","code":"b","canary":1}"#;
    let json = "application/json";
    for (path, content_type, body) in [
        (options, json, r#"{"username":"canary""#),
        (options, json, r#"{"username":"canary"}"#),
        (options, json, r#"{"username":1,"code":"canary"}"#),
        (options, json, extra),
        (options, "text/plain", BEGIN),
        (
            credential,
            json,
            r#"{"ceremony_id":"canary","credential":{}}"#,
        ),
        (credential, "text/plain", FINISH),
        ("/api/v1/enrollment/options?code=canary", json, BEGIN),
    ] {
        let (status, text) = post_body(path, content_type, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path} {body}");
        assert_eq!(text, r#"{"error":"invalid_request"}"#);
    }
}

async fn with_headers(
    method: Method,
    path: &str,
    headers: &[(header::HeaderName, &str)],
    body: &str,
) -> Response<Body> {
    let mut request = Request::builder().method(method).uri(path);
    for (name, value) in headers {
        request = request.header(name, *value);
    }
    let request = request.body(Body::from(body.to_owned())).unwrap();
    public().oneshot(request).await.unwrap()
}

const SIGN_IN_OPTIONS: &str = "/api/v1/sign-in/options";
const SIGN_IN_CREDENTIAL: &str = "/api/v1/sign-in/credential";
const SIGN_IN_BEGIN: &str = r#"{"username":"test-admin"}"#;
const SIGN_IN_FINISH: &str = r#"{"credential":{"id":"AAAA","rawId":"AAAA","type":"public-key",
    "response":{"authenticatorData":"AAAA","clientDataJSON":"AAAA","signature":"AAAA"}}}"#;

#[tokio::test]
async fn invalid_sign_in_requests_get_a_fixed_body_that_echoes_nothing() {
    let json = "application/json";
    let query = "/api/v1/sign-in/options?username=canary";
    for (path, content_type, body) in [
        (SIGN_IN_OPTIONS, json, r#"{"username":"canary""#),
        (SIGN_IN_OPTIONS, json, r#"{"username":1}"#),
        (SIGN_IN_OPTIONS, json, r#"{"username":"a","canary":1}"#),
        (SIGN_IN_OPTIONS, "text/plain", SIGN_IN_BEGIN),
        (query, json, SIGN_IN_BEGIN),
        (
            SIGN_IN_CREDENTIAL,
            json,
            r#"{"credential":{"id":"canary"}}"#,
        ),
        (SIGN_IN_CREDENTIAL, "text/plain", SIGN_IN_FINISH),
    ] {
        let headers = [
            (header::CONTENT_TYPE, content_type),
            (header::ORIGIN, ORIGIN),
        ];
        let response = with_headers(Method::POST, path, &headers, body).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{path} {body}");
        assert_eq!(header_of(&response, "cache-control"), "no-store");
        assert!(response.headers().get(header::SET_COOKIE).is_none());
        assert_eq!(text(response).await, r#"{"error":"invalid_request"}"#);
    }
}

#[tokio::test]
async fn mutations_without_the_exact_origin_are_forbidden() {
    for (method, path) in [
        (Method::POST, SIGN_IN_OPTIONS),
        (Method::POST, SIGN_IN_CREDENTIAL),
        (Method::DELETE, "/api/v1/session"),
        (Method::POST, "/api/v1/accounts"),
        (
            Method::PATCH,
            "/api/v1/accounts/00000000-0000-0000-0000-000000000002",
        ),
        (
            Method::POST,
            "/api/v1/accounts/00000000-0000-0000-0000-000000000002/disable",
        ),
        (
            Method::POST,
            "/api/v1/accounts/00000000-0000-0000-0000-000000000002/recover",
        ),
        (
            Method::POST,
            "/api/v1/accounts/00000000-0000-0000-0000-000000000002/reactivate",
        ),
        (
            Method::DELETE,
            "/api/v1/accounts/00000000-0000-0000-0000-000000000002/sessions/\
             00000000-0000-0000-0000-000000000003",
        ),
        (Method::POST, "/api/v1/groups"),
        (
            Method::PATCH,
            "/api/v1/groups/00000000-0000-0000-0000-000000000004",
        ),
        (
            Method::DELETE,
            "/api/v1/groups/00000000-0000-0000-0000-000000000004",
        ),
        (Method::POST, "/api/v1/applications"),
        (
            Method::PUT,
            "/api/v1/applications/00000000-0000-0000-0000-000000000005",
        ),
        (
            Method::DELETE,
            "/api/v1/applications/00000000-0000-0000-0000-000000000005",
        ),
        (
            Method::POST,
            "/api/v1/applications/00000000-0000-0000-0000-000000000005/secret",
        ),
        (
            Method::PUT,
            "/api/v1/applications/00000000-0000-0000-0000-000000000005/groups/\
             00000000-0000-0000-0000-000000000004",
        ),
        (
            Method::DELETE,
            "/api/v1/applications/00000000-0000-0000-0000-000000000005/groups/\
             00000000-0000-0000-0000-000000000004",
        ),
        (
            Method::PUT,
            "/api/v1/groups/00000000-0000-0000-0000-000000000004/members/\
             00000000-0000-0000-0000-000000000002",
        ),
        (
            Method::DELETE,
            "/api/v1/groups/00000000-0000-0000-0000-000000000004/members/\
             00000000-0000-0000-0000-000000000002",
        ),
        (Method::PUT, "/api/v1/default-theme"),
        (
            Method::PUT,
            "/api/v1/applications/00000000-0000-0000-0000-000000000005/theme",
        ),
        (
            Method::DELETE,
            "/api/v1/applications/00000000-0000-0000-0000-000000000005/theme",
        ),
        (Method::DELETE, "/api/v1/themes/x/files/logo.png"),
        (Method::POST, "/api/v1/passkeys"),
        (Method::POST, "/api/v1/passkeys/verification"),
        (Method::POST, "/api/v1/passkeys/options"),
        (
            Method::POST,
            "/api/v1/passkeys/00000000-0000-0000-0000-000000000002/verification",
        ),
        (
            Method::POST,
            "/api/v1/passkeys/00000000-0000-0000-0000-000000000002/removal",
        ),
    ] {
        for origin in [None, Some("null"), Some("https://sub.auth.example.com")] {
            let headers: Vec<_> = origin.map(|o| (header::ORIGIN, o)).into_iter().collect();
            let response = with_headers(method.clone(), path, &headers, "").await;
            assert_eq!(
                response.status(),
                StatusCode::FORBIDDEN,
                "{path} {origin:?}"
            );
            assert_eq!(header_of(&response, "cache-control"), "no-store");
            assert_eq!(text(response).await, r#"{"error":"forbidden"}"#);
        }
    }
}

#[tokio::test]
async fn sessions_without_dependencies() {
    let origin = (header::ORIGIN, ORIGIN);
    let json = (header::CONTENT_TYPE, "application/json");
    for (path, body) in [
        (SIGN_IN_OPTIONS, SIGN_IN_BEGIN),
        (SIGN_IN_CREDENTIAL, SIGN_IN_FINISH),
    ] {
        let headers = [origin.clone(), json.clone()];
        let response = with_headers(Method::POST, path, &headers, body).await;
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE, "{path}");
        assert!(response.headers().get(header::SET_COOKIE).is_none());
    }

    // Without a cookie nothing consults the dependencies.
    let read = with_headers(Method::GET, "/api/v1/session", &[], "").await;
    assert_eq!(read.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(text(read).await, r#"{"error":"unauthenticated"}"#);
    let console = with_headers(Method::GET, "/console", &[], "").await;
    assert_eq!(console.status(), StatusCode::SEE_OTHER);
    assert_eq!(header_of(&console, "location"), "/");
    assert_eq!(header_of(&console, "cache-control"), "no-store");
    let accounts = with_headers(Method::GET, "/api/v1/accounts", &[], "").await;
    assert_eq!(accounts.status(), StatusCode::UNAUTHORIZED);
    let path = "/api/v1/accounts/00000000-0000-0000-0000-000000000002/sessions";
    let listed = with_headers(Method::GET, path, &[], "").await;
    assert_eq!(listed.status(), StatusCode::UNAUTHORIZED);
    let page = with_headers(Method::GET, "/passkeys", &[], "").await;
    assert_eq!(page.status(), StatusCode::SEE_OTHER);
    assert_eq!(header_of(&page, "location"), "/");
    assert_eq!(header_of(&page, "cache-control"), "no-store");
    let passkeys = with_headers(Method::GET, "/api/v1/passkeys", &[], "").await;
    assert_eq!(passkeys.status(), StatusCode::UNAUTHORIZED);
    let page = with_headers(Method::GET, "/groups", &[], "").await;
    assert_eq!(page.status(), StatusCode::SEE_OTHER);
    assert_eq!(header_of(&page, "location"), "/");
    assert_eq!(header_of(&page, "cache-control"), "no-store");
    let groups = with_headers(Method::GET, "/api/v1/groups", &[], "").await;
    assert_eq!(groups.status(), StatusCode::UNAUTHORIZED);
    let page = with_headers(Method::GET, "/applications", &[], "").await;
    assert_eq!(page.status(), StatusCode::SEE_OTHER);
    assert_eq!(header_of(&page, "location"), "/");
    assert_eq!(header_of(&page, "cache-control"), "no-store");
    let applications = with_headers(Method::GET, "/api/v1/applications", &[], "").await;
    assert_eq!(applications.status(), StatusCode::UNAUTHORIZED);
    let page = with_headers(Method::GET, "/audit", &[], "").await;
    assert_eq!(page.status(), StatusCode::SEE_OTHER);
    assert_eq!(header_of(&page, "location"), "/");
    assert_eq!(header_of(&page, "cache-control"), "no-store");
    let events = with_headers(Method::GET, "/api/v1/audit-events", &[], "").await;
    assert_eq!(events.status(), StatusCode::UNAUTHORIZED);
    let page = with_headers(Method::GET, "/themes", &[], "").await;
    assert_eq!(page.status(), StatusCode::SEE_OTHER);
    assert_eq!(header_of(&page, "location"), "/");
    assert_eq!(header_of(&page, "cache-control"), "no-store");
    let themes = with_headers(Method::GET, "/api/v1/themes", &[], "").await;
    assert_eq!(themes.status(), StatusCode::UNAUTHORIZED);
    // Who asks comes before what is asked.
    let refused = "/api/v1/audit-events?group_id=test";
    let events = with_headers(Method::GET, refused, &[], "").await;
    assert_eq!(events.status(), StatusCode::UNAUTHORIZED);
    let origins = [origin.clone()];
    let ended = with_headers(Method::DELETE, "/api/v1/session", &origins, "").await;
    assert_eq!(ended.status(), StatusCode::NO_CONTENT);

    let cookie = format!("__Host-kauth_session={}", "ab".repeat(32));
    let cookie = (header::COOKIE, cookie.as_str());
    for (method, path) in [
        (Method::GET, "/api/v1/session"),
        (Method::GET, "/console"),
        (Method::GET, "/passkeys"),
        (Method::GET, "/groups"),
        (Method::GET, "/api/v1/groups"),
        (Method::GET, "/applications"),
        (Method::GET, "/api/v1/applications"),
        (Method::GET, "/audit"),
        (Method::GET, "/api/v1/audit-events"),
        (Method::GET, "/themes"),
        (Method::GET, "/api/v1/themes"),
        (Method::GET, "/api/v1/passkeys"),
        (Method::DELETE, "/api/v1/session"),
    ] {
        let headers = [origin.clone(), cookie.clone()];
        let response = with_headers(method, path, &headers, "").await;
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE, "{path}");
        assert!(response.headers().get(header::SET_COOKIE).is_none());
    }
}
