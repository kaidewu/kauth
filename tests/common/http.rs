//! Router construction and request helpers shared by the HTTP tests.

use std::path::Path;
use std::sync::{Arc, OnceLock};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, Response, StatusCode, header};
use kauth::api::{PublicServices, public_router};
use kauth::domain::{
    BrowserToken, PublicOrigin, SecretUrl, SigningKey, TokenPurpose, relying_party,
};
use kauth::services::{
    AccountService, ApplicationService, AuditService, AuthorizationService, EnrollmentService,
    GroupService, PasskeyService, SessionService, SignInService, SignOutService, ThemeService,
    TokenService,
};
use kauth::storage::{Dependencies, EphemeralStore, PostgresStore, SharedDependencies};
use serde_json::Value;
use sqlx::PgConnection;
use tokio::net::{TcpListener, TcpStream};
use tokio::task::{JoinHandle, JoinSet};
use tower::ServiceExt;
use uuid::Uuid;

pub const ORIGIN: &str = "https://auth.kauth.test";
pub const RP_ID: &str = "auth.kauth.test";

pub fn redis_url() -> String {
    std::env::var("KAUTH_TEST_REDIS_URL").expect("KAUTH_TEST_REDIS_URL must be set")
}

pub async fn redis_store(url: &str) -> EphemeralStore {
    let url = SecretUrl::redis(url).expect("fixture url");
    let ca = std::env::var_os("KAUTH_DEPENDENCY_CA_FILE").map(std::path::PathBuf::from);
    EphemeralStore::connect(&url, ca.as_deref())
        .await
        .expect("verified connection to fixture")
}

pub fn router_for(dependencies: SharedDependencies, origin: &str, web_dir: &Path) -> Router {
    let origin = PublicOrigin::parse(origin).expect("origin");
    let webauthn = relying_party(&origin).expect("relying party");
    let signing_key =
        Arc::new(SigningKey::from_pem(super::signing_key::signing_key_pem()).expect("test key"));
    let services = PublicServices {
        enrollment: Arc::new(EnrollmentService::new(
            dependencies.clone(),
            webauthn.clone(),
        )),
        sign_in: Arc::new(SignInService::new(dependencies.clone(), webauthn.clone())),
        passkeys: Arc::new(PasskeyService::new(dependencies.clone(), webauthn)),
        sessions: Arc::new(SessionService::new(dependencies.clone())),
        accounts: Arc::new(AccountService::new(dependencies.clone())),
        groups: Arc::new(GroupService::new(dependencies.clone())),
        applications: Arc::new(ApplicationService::new(dependencies.clone())),
        audit: Arc::new(AuditService::new(dependencies.clone())),
        authorization: Arc::new(AuthorizationService::new(
            dependencies.clone(),
            origin.clone(),
        )),
        token: Arc::new(TokenService::new(
            dependencies.clone(),
            origin.clone(),
            signing_key.clone(),
        )),
        sign_out: Arc::new(SignOutService::new(
            dependencies.clone(),
            origin.clone(),
            signing_key.clone(),
        )),
        themes: Arc::new(ThemeService::new(dependencies)),
        origin,
        signing_key,
    };
    public_router(web_dir, services)
}

pub fn router(postgres: PostgresStore, redis: EphemeralStore, web_dir: &Path) -> Router {
    let dependencies = Arc::new(OnceLock::from(Dependencies { postgres, redis }));
    router_for(dependencies, ORIGIN, web_dir)
}

pub async fn post(router: &Router, path: &str, body: &Value) -> Response<Body> {
    let request = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .expect("request");
    router.clone().oneshot(request).await.expect("response")
}

pub async fn text(response: Response<Body>) -> String {
    let bytes = to_bytes(response.into_body(), usize::MAX).await;
    String::from_utf8(bytes.expect("body").to_vec()).expect("utf-8")
}

/// Inserts an active account with a session and returns its id and cookie.
pub async fn signed_in(raw: &mut PgConnection, username: &str, admin: bool) -> (Uuid, String) {
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO accounts (username, status, is_administrator, activated_at) \
         VALUES ($1, 'active', $2, now()) RETURNING id",
    )
    .bind(username)
    .bind(admin)
    .fetch_one(&mut *raw)
    .await
    .expect("account");
    let token = BrowserToken::generate().expect("token");
    sqlx::query("INSERT INTO sso_sessions (account_id, token_hash) VALUES ($1, $2)")
        .bind(id)
        .bind(&token.hash(TokenPurpose::Session)[..])
        .execute(raw)
        .await
        .expect("session");
    (id, format!("__Host-kauth_session={}", token.expose()))
}

/// Every page of the audit API, read by an added administrator. It changes the account and
/// session tables, so call it after a test's last row count.
pub async fn audit_responses(router: &Router, raw: &mut PgConnection) -> String {
    let username = format!("auditor-{}", Uuid::new_v4().simple());
    let (_, cookie) = signed_in(raw, &username, true).await;
    let mut all = String::new();
    let mut uri = "/api/v1/audit-events".to_owned();
    loop {
        let request = Request::get(&uri).header(header::COOKIE, &cookie);
        let request = request.body(Body::empty()).expect("request");
        let response = router.clone().oneshot(request).await.expect("response");
        assert_eq!(response.status(), StatusCode::OK);
        let body = text(response).await;
        let page: Value = serde_json::from_str(&body).expect("json");
        all.push_str(&body);
        let Some(before) = page["next_before"].as_i64() else {
            return all;
        };
        uri = format!("/api/v1/audit-events?before={before}");
    }
}

/// The audit API answers for the flow (`operation` is one of it) and repeats none of `secrets`.
pub async fn assert_not_in_audit_api(
    router: &Router,
    raw: &mut PgConnection,
    operation: &str,
    secrets: &[&str],
) {
    let all = audit_responses(router, raw).await;
    let present = format!(r#""operation":"{operation}""#);
    assert!(all.contains(&present), "{operation} missing");
    for (index, secret) in secrets.iter().enumerate() {
        assert!(!secret.is_empty(), "secret {index} is empty");
        assert!(!all.contains(secret), "the audit API holds secret {index}");
    }
}

/// TCP forwarder to the Redis fixture; aborting it drops the listener and every live connection.
/// The hostname is unchanged, so TLS still validates.
pub async fn forwarder() -> (JoinHandle<()>, String) {
    let mut url = url::Url::parse(&redis_url()).expect("url");
    let upstream = format!(
        "{}:{}",
        url.host_str().expect("host"),
        url.port().expect("port")
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    url.set_port(Some(listener.local_addr().expect("addr").port()))
        .expect("port");
    let task = tokio::spawn(async move {
        let mut connections = JoinSet::new();
        while let Ok((mut inbound, _)) = listener.accept().await {
            let upstream = upstream.clone();
            connections.spawn(async move {
                if let Ok(mut outbound) = TcpStream::connect(upstream).await {
                    let _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound).await;
                }
            });
        }
    });
    (task, url.to_string())
}
