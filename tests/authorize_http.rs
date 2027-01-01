mod common;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, Response, StatusCode, header};
use common::attestation::register;
use common::contract::Call;
use common::http::{ORIGIN, assert_not_in_audit_api, forwarder, redis_store, router, text};
use common::{TestDatabase, count, execute, wait_for_lock_wait};
use kauth::config::LogLevel;
use kauth::domain::{
    ActiveSession, ApplicationName, BrowserToken, Callbacks, GRAPHITE, GroupName, NOSTROMO,
    PageAssets, PublicOrigin, TokenPurpose, assemble, relying_party,
};
use kauth::services::built_in_themes::built_in_themes;
use kauth::storage::PostgresStore;
use serde_json::json;
use sqlx::PgConnection;
use sqlx::types::Json;
use tokio::task::JoinHandle;
use tower::ServiceExt;
use url::form_urlencoded;
use uuid::Uuid;

const ADMIN: Uuid = Uuid::from_u128(1);
const MEMBER: Uuid = Uuid::from_u128(2);
const CALLBACK: &str = "https://app-one.kauth.test/cb?tenant=one";
const CHALLENGE: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";
const STATE: &str = "canary-state &=+%\"";
const NONCE: &str = "canary-nonce";

struct Session {
    token: String,
    cookie: String,
}

struct Fixture {
    database: TestDatabase,
    store: PostgresStore,
    raw: PgConnection,
    router: Router,
    redis: JoinHandle<()>,
    acting: ActiveSession,
    group: Uuid,
    application: Uuid,
}

/// The production log filter, captured once for the whole binary.
fn logs() -> Arc<Mutex<Vec<u8>>> {
    static LOGS: OnceLock<Arc<Mutex<Vec<u8>>>> = OnceLock::new();
    LOGS.get_or_init(|| {
        let buffer = Arc::new(Mutex::new(Vec::new()));
        let sink = buffer.clone();
        kauth::telemetry::init(LogLevel::Debug, move || Sink(sink.clone()));
        buffer
    })
    .clone()
}

struct Sink(Arc<Mutex<Vec<u8>>>);

impl Write for Sink {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("log lock").extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn web_dir() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("kauth-authorize-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("web dir");
        for name in ["index.html", "denied.html", "invalid-request.html"] {
            std::fs::write(dir.join(name), format!("synthetic {name}")).expect("page");
        }
        dir
    })
    .clone()
}

async fn open_session(raw: &mut PgConnection, account: Uuid) -> Session {
    let token = BrowserToken::generate().expect("token");
    sqlx::query("INSERT INTO sso_sessions (account_id, token_hash) VALUES ($1, $2)")
        .bind(account)
        .bind(token.hash(TokenPurpose::Session).as_slice())
        .execute(raw)
        .await
        .expect("session");
    Session {
        cookie: format!("__Host-kauth_session={}", token.expose()),
        token: token.expose(),
    }
}

impl Fixture {
    /// MEMBER, with a passkey, is in the one group allowed on the one application.
    async fn new() -> Self {
        Self::serving(&web_dir()).await
    }

    async fn serving(web: &Path) -> Self {
        logs();
        let database = TestDatabase::create().await;
        let store = database.store().await;
        store.migrate().await.expect("migrate");
        let mut raw = database.raw().await;
        execute(
            &mut raw,
            "INSERT INTO accounts (id, username, status, is_administrator, activated_at) VALUES \
             ('00000000-0000-0000-0000-000000000001', 'test-admin', 'active', true, now()), \
             ('00000000-0000-0000-0000-000000000002', 'test-member', 'active', false, now())",
        )
        .await;
        let origin = PublicOrigin::parse(ORIGIN).expect("origin");
        let webauthn = relying_party(&origin).expect("relying party");
        sqlx::query(
            "INSERT INTO passkeys (account_id, credential_id, credential) VALUES ($1, $2, $3)",
        )
        .bind(MEMBER)
        .bind(b"synthetic-credential".as_slice())
        .bind(Json(register(&webauthn, MEMBER, b"synthetic-credential")))
        .execute(&mut raw)
        .await
        .expect("passkey");
        let admin = open_session(&mut raw, ADMIN).await;
        let admin = BrowserToken::parse(&admin.token).expect("token");
        let acting = store.use_session(&admin.hash(TokenPurpose::Session)).await;
        let acting = acting.expect("use").expect("live session");
        let name = GroupName::parse("test-group").expect("synthetic group name");
        let group = store.create_group(&acting, &name).await;
        let group = group.expect("create").expect("accepted").id;
        let added = store.add_group_member(&acting, group, MEMBER).await;
        assert_eq!(added, Ok(Ok(true)));
        let name = ApplicationName::parse("test-wiki").expect("synthetic application name");
        let callbacks = Callbacks::parse(&[CALLBACK]).expect("synthetic callbacks");
        let registered = store
            .register_application(&acting, &name, &callbacks, &Default::default(), &[7; 32])
            .await;
        let application = registered.expect("register").expect("accepted").id;
        let added = store
            .add_application_group(&acting, application, group)
            .await;
        assert_eq!(added, Ok(Ok(true)));
        let (redis, url) = forwarder().await;
        let router = router(store.clone(), redis_store(&url).await, web);
        Self {
            database,
            store,
            raw,
            router,
            redis,
            acting,
            group,
            application,
        }
    }

    async fn drop_database(self) {
        self.redis.abort();
        drop((self.store, self.router, self.raw));
        self.database.drop_database().await;
    }

    /// A valid request with `extra` appended; `replaced` swaps one of its values.
    fn path(&self, replaced: Option<(&str, &str)>, extra: &[(&str, &str)]) -> String {
        let client = self.application.to_string();
        let mut pairs = vec![
            ("client_id", client.as_str()),
            ("redirect_uri", CALLBACK),
            ("response_type", "code"),
            ("scope", "openid"),
            ("state", STATE),
            ("nonce", NONCE),
            ("code_challenge_method", "S256"),
            ("code_challenge", CHALLENGE),
        ];
        if let Some((name, value)) = replaced {
            for pair in pairs.iter_mut().filter(|pair| pair.0 == name) {
                pair.1 = value;
            }
        }
        pairs.extend_from_slice(extra);
        let query = form_urlencoded::Serializer::new(String::new())
            .extend_pairs(pairs)
            .finish();
        format!("/oidc/authorize?{query}")
    }

    async fn get(&self, path: &str, session: Option<&Session>) -> Response<Body> {
        let mut request = Request::builder().method(Method::GET).uri(path);
        if let Some(session) = session {
            request = request.header(header::COOKIE, &session.cookie);
        }
        let request = request.body(Body::empty()).expect("request");
        let response = self.router.clone().oneshot(request).await;
        let response = response.expect("response");
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert!(response.headers().get(header::SET_COOKIE).is_none());
        response
    }

    async fn codes(&mut self) -> i64 {
        count(&mut self.raw, "authorization_codes").await
    }
}

/// The exact address the callback receives.
fn callback(first: (&str, &str)) -> String {
    let query = form_urlencoded::Serializer::new(String::new())
        .extend_pairs([first, ("state", STATE), ("iss", ORIGIN)])
        .finish();
    format!("{CALLBACK}&{query}")
}

fn location(response: &Response<Body>) -> String {
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let location = &response.headers()[header::LOCATION];
    location.to_str().expect("ascii").to_owned()
}

async fn assert_error(response: Response<Body>, error: &str) {
    assert_eq!(location(&response), callback(("error", error)));
    assert!(text(response).await.is_empty());
}

async fn assert_page(response: Response<Body>, status: StatusCode, name: &str) {
    assert_eq!(response.status(), status, "{name}");
    assert!(response.headers().get(header::LOCATION).is_none());
    assert_eq!(text(response).await, format!("synthetic {name}"));
}

/// The code of a grant, after checking the whole `Location`.
fn granted(response: &Response<Body>) -> String {
    let location = location(response);
    let url = url::Url::parse(&location).expect("location");
    let code = url.query_pairs().find(|(name, _)| name == "code");
    let code = code.expect("code").1.into_owned();
    assert!(location == callback(("code", &code)), "unexpected location");
    code
}

const PROMPTS: [&[(&str, &str)]; 2] = [&[], &[("prompt", "none")]];

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn refused_and_signed_out_requests_answer_as_the_table_says() {
    let mut fixture = Fixture::new().await;
    let ended = open_session(&mut fixture.raw, MEMBER).await;
    let token = BrowserToken::parse(&ended.token).expect("token");
    let ended_now = fixture
        .store
        .end_session(&token.hash(TokenPurpose::Session))
        .await;
    assert_eq!(ended_now, Ok(true));
    let live = open_session(&mut fixture.raw, MEMBER).await;
    let unknown = Uuid::from_u128(9).to_string();

    for prompt in PROMPTS {
        for (name, value) in [
            ("client_id", unknown.as_str()),
            ("client_id", "not-a-client"),
            ("redirect_uri", "https://app-two.kauth.test/cb"),
        ] {
            let mut extra = vec![("response_type", "token")];
            extra.extend_from_slice(prompt);
            let path = fixture.path(Some((name, value)), &extra);
            let response = fixture.get(&path, Some(&live)).await;
            assert_page(response, StatusCode::BAD_REQUEST, "invalid-request.html").await;
        }

        let mut extra = vec![("request", "synthetic")];
        extra.extend_from_slice(prompt);
        let path = fixture.path(None, &extra);
        let response = fixture.get(&path, Some(&live)).await;
        assert_error(response, "request_not_supported").await;
        let path = fixture.path(Some(("response_type", "token")), prompt);
        let response = fixture.get(&path, None).await;
        assert_error(response, "unsupported_response_type").await;
    }

    for session in [None, Some(&ended)] {
        let response = fixture.get(&fixture.path(None, &[]), session).await;
        assert_page(response, StatusCode::OK, "index.html").await;
        let path = fixture.path(None, PROMPTS[1]);
        let response = fixture.get(&path, session).await;
        assert_error(response, "login_required").await;
    }
    assert_eq!(fixture.codes().await, 0);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn a_code_stores_only_the_known_scopes() {
    let mut fixture = Fixture::new().await;
    let session = open_session(&mut fixture.raw, MEMBER).await;
    let scope = "groups unknown offline_access openid email profile openid";
    let path = fixture.path(Some(("scope", scope)), &[]);
    granted(&fixture.get(&path, Some(&session)).await);
    let stored: String = sqlx::query_scalar("SELECT scope FROM authorization_codes")
        .fetch_one(&mut fixture.raw)
        .await
        .expect("scope");
    assert_eq!(stored, "openid profile email groups offline_access");
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn access_decisions_answer_as_the_table_says() {
    let mut fixture = Fixture::new().await;
    let session = open_session(&mut fixture.raw, MEMBER).await;

    for prompt in PROMPTS {
        let path = fixture.path(None, prompt);
        let response = fixture.get(&path, Some(&session)).await;
        let code = granted(&response);
        assert!(text(response).await.is_empty());
        let hash = BrowserToken::parse(&code)
            .expect("code")
            .hash(TokenPurpose::AuthorizationCode);
        let stored: i64 =
            sqlx::query_scalar("SELECT count(*) FROM authorization_codes WHERE code_hash = $1")
                .bind(hash.as_slice())
                .fetch_one(&mut fixture.raw)
                .await
                .expect("code row");
        assert_eq!(stored, 1);
    }

    let (store, acting) = (&fixture.store, &fixture.acting);
    let removed = store
        .remove_group_member(acting, fixture.group, MEMBER)
        .await;
    assert_eq!(removed, Ok(Ok(true)));
    assert_denial(&fixture, &session).await;

    // A failed audit write gives no answer about access.
    execute(
        &mut fixture.raw,
        "ALTER TABLE audit_events ADD CONSTRAINT no_access \
         CHECK (operation <> 'application_access') NOT VALID",
    )
    .await;
    for prompt in PROMPTS {
        let path = fixture.path(None, prompt);
        let response = fixture.get(&path, Some(&session)).await;
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(response.headers().get(header::LOCATION).is_none());
        assert_eq!(text(response).await, r#"{"error":"unavailable"}"#);
    }
    execute(
        &mut fixture.raw,
        "ALTER TABLE audit_events DROP CONSTRAINT no_access",
    )
    .await;

    let added = fixture
        .store
        .add_group_member(&fixture.acting, fixture.group, MEMBER)
        .await;
    assert_eq!(added, Ok(Ok(true)));
    let disabled = fixture.store.disable_account(ADMIN, MEMBER).await;
    assert!(disabled.expect("disable").is_ok());
    assert_denial(&fixture, &session).await;
    assert_eq!(fixture.codes().await, 2);
    fixture.drop_database().await;
}

async fn assert_denial(fixture: &Fixture, session: &Session) {
    let response = fixture.get(&fixture.path(None, &[]), Some(session)).await;
    assert_page(response, StatusCode::FORBIDDEN, "denied.html").await;
    let path = fixture.path(None, PROMPTS[1]);
    let response = fixture.get(&path, Some(session)).await;
    assert_error(response, "access_denied").await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn without_redis_only_a_live_session_gets_a_code() {
    let mut fixture = Fixture::new().await;
    let session = open_session(&mut fixture.raw, MEMBER).await;
    fixture.redis.abort();
    assert!((&mut fixture.redis).await.is_err());

    let response = fixture.get(&fixture.path(None, &[]), None).await;
    assert_page(response, StatusCode::OK, "index.html").await;
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/sign-in/options")
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({"username": "test-member"}).to_string()))
        .expect("request");
    let response = fixture.router.clone().oneshot(request).await;
    let response = response.expect("response");
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(fixture.codes().await, 0);

    let response = fixture.get(&fixture.path(None, &[]), Some(&session)).await;
    granted(&response);
    assert_eq!(fixture.codes().await, 1);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn an_edit_moves_the_callback_that_gets_codes() {
    let mut fixture = Fixture::new().await;
    let admin = open_session(&mut fixture.raw, ADMIN).await;
    let session = open_session(&mut fixture.raw, MEMBER).await;
    let added = "https://app-two.kauth.test/cb";
    let uri = format!("/api/v1/applications/{}", fixture.application);
    let edit = Call::new(Method::PUT, "", uri, &admin.cookie).body(
        &json!({ "name": "test-wiki", "callbacks": [added], "sign_out_addresses": [] }).to_string(),
    );
    assert_eq!(edit.send(&fixture.router).await.status(), StatusCode::OK);

    let response = fixture.get(&fixture.path(None, &[]), Some(&session)).await;
    assert_page(response, StatusCode::BAD_REQUEST, "invalid-request.html").await;
    assert_eq!(fixture.codes().await, 0);
    let path = fixture.path(Some(("redirect_uri", added)), &[]);
    let response = fixture.get(&path, Some(&session)).await;
    assert!(location(&response).starts_with(&format!("{added}?code=")));
    assert_eq!(fixture.codes().await, 1);
    fixture.drop_database().await;
}

/// The untrusted page, with no redirect, no code and no new event.
async fn assert_unknown_client(fixture: &mut Fixture, response: Response<Body>, events: i64) {
    assert_page(response, StatusCode::BAD_REQUEST, "invalid-request.html").await;
    assert_eq!(fixture.codes().await, 0);
    assert_eq!(count(&mut fixture.raw, "audit_events").await, events);
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn a_deleted_application_is_never_redirected_to() {
    let mut fixture = Fixture::new().await;
    let admin = open_session(&mut fixture.raw, ADMIN).await;
    let session = open_session(&mut fixture.raw, MEMBER).await;
    let uri = format!("/api/v1/applications/{}", fixture.application);
    let delete = Call::new(Method::DELETE, "", uri, &admin.cookie);
    let status = delete.send(&fixture.router).await.status();
    assert_eq!(status, StatusCode::NO_CONTENT);
    let events = count(&mut fixture.raw, "audit_events").await;

    for prompt in PROMPTS {
        for session in [None, Some(&session)] {
            let response = fixture.get(&fixture.path(None, prompt), session).await;
            assert_unknown_client(&mut fixture, response, events).await;
        }
    }
    fixture.drop_database().await;
}

/// Only with a live session: without one, `prompt=none` answers `login_required` from the
/// application it has already read, as a request ordered before the delete.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn a_request_that_meets_a_delete_in_progress_is_never_redirected() {
    for prompt in PROMPTS {
        let mut fixture = Fixture::new().await;
        let session = open_session(&mut fixture.raw, MEMBER).await;
        let events = count(&mut fixture.raw, "audit_events").await;
        let mut holder = fixture.database.raw().await;
        let mut watcher = fixture.database.raw().await;
        execute(&mut holder, "BEGIN").await;
        for statement in [
            "DELETE FROM application_groups WHERE application_id = $1",
            "DELETE FROM applications WHERE id = $1",
        ] {
            let deleted = sqlx::query(statement).bind(fixture.application);
            deleted.execute(&mut holder).await.expect("raw delete");
        }
        let path = fixture.path(None, prompt);
        let (response, ()) = tokio::join!(fixture.get(&path, Some(&session)), async {
            wait_for_lock_wait(&mut watcher).await;
            execute(&mut holder, "COMMIT").await;
        });
        assert_unknown_client(&mut fixture, response, events).await;
        drop((holder, watcher));
        fixture.drop_database().await;
    }
    let log = String::from_utf8(logs().lock().expect("log lock").clone()).expect("utf-8");
    for value in ["app-one.kauth.test", "canary"] {
        assert!(!log.contains(value), "{value}");
    }
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn neither_the_log_nor_the_audit_holds_request_values() {
    let mut fixture = Fixture::new().await;
    let session = open_session(&mut fixture.raw, MEMBER).await;
    let path = fixture.path(None, &[]);
    let code = granted(&fixture.get(&path, Some(&session)).await);
    let refused = fixture.path(Some(("response_type", "canary-type")), &[]);
    fixture.get(&refused, Some(&session)).await;
    let untrusted = fixture.path(Some(("redirect_uri", "https://canary.test/cb")), &[]);
    fixture.get(&untrusted, Some(&session)).await;
    let removed = fixture
        .store
        .remove_group_member(&fixture.acting, fixture.group, MEMBER)
        .await;
    assert_eq!(removed, Ok(Ok(true)));
    assert_denial(&fixture, &session).await;

    let log = String::from_utf8(logs().lock().expect("log lock").clone()).expect("utf-8");
    let application = fixture.application.to_string();
    let member = MEMBER.to_string();
    for event in [
        "authorization_granted",
        "authorization_denied",
        "authorization_refused",
        "authorization_untrusted",
        "oidc_authorize",
        "no_allowed_group",
        application.as_str(),
        member.as_str(),
    ] {
        assert!(log.contains(event), "{event}");
    }
    let audit: Vec<String> = sqlx::query_scalar("SELECT e::text FROM audit_events e")
        .fetch_all(&mut fixture.raw)
        .await
        .expect("audit");
    let audit = audit.join("\n");
    assert!(audit.contains("application_access"));
    for (index, secret) in [
        code.as_str(),
        session.token.as_str(),
        "canary",
        CHALLENGE,
        "app-one.kauth.test",
    ]
    .into_iter()
    .enumerate()
    {
        assert!(!log.contains(secret), "log holds secret {index}");
        assert!(!audit.contains(secret), "audit holds secret {index}");
    }
    let session_hash: String =
        sqlx::query_scalar("SELECT encode(token_hash, 'hex') FROM sso_sessions")
            .fetch_one(&mut fixture.raw)
            .await
            .expect("session hash");
    let secrets = [
        code.as_str(),
        session.token.as_str(),
        &session_hash,
        "canary",
        CHALLENGE,
        "app-one.kauth.test",
    ];
    let (router, raw) = (&fixture.router, &mut fixture.raw);
    assert_not_in_audit_api(router, raw, "application_access", &secrets).await;
    fixture.drop_database().await;
}

const SHELL: &str = "<head><!--kauth:style--></head><body><!--kauth:layout-->\
                     <!--kauth:block--><h1>synthetic block</h1><!--kauth:end--></body>";

/// A web directory with today's pages and these two shells.
fn themed_web_dir(name: &str, shells: [Option<&str>; 2]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("kauth-theme-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("web dir");
    for name in [
        "index.html",
        "denied.html",
        "invalid-request.html",
        "enroll.html",
        "sign-out.html",
    ] {
        std::fs::write(dir.join(name), format!("synthetic {name}")).expect("page");
    }
    for (name, shell) in ["login-sign-in.html", "login-denied.html"]
        .into_iter()
        .zip(shells)
    {
        if let Some(shell) = shell {
            std::fs::write(dir.join(name), shell).expect("shell");
        }
    }
    dir
}

async fn assert_graphite(response: Response<Body>, status: StatusCode) {
    assert_eq!(response.status(), status);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "text/html; charset=utf-8"
    );
    assert_eq!(
        response.headers()["content-security-policy"],
        "default-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'; \
         object-src 'none'"
    );
    assert_eq!(
        response.headers()["cross-origin-opener-policy"],
        "same-origin"
    );
    let graphite = built_in_themes()
        .iter()
        .find(|theme| theme.theme == GRAPHITE)
        .expect("graphite");
    let assets = PageAssets {
        styles: vec![format!("/theme-files/{}/theme.css", graphite.version)],
        scene: None,
    };
    let layout = include_str!("../themes/graphite/login.html");
    let halves = layout.split_once("{{sign-in}}").expect("mark");
    let expected = assemble(SHELL, halves, &assets).expect("page");
    assert_eq!(text(response).await, expected);
}

/// The sign-in page of a browser without a session, and the denial of ADMIN, who is in no group.
async fn login_pages(fixture: &mut Fixture) -> [Response<Body>; 2] {
    let session = open_session(&mut fixture.raw, ADMIN).await;
    let path = fixture.path(None, &[]);
    [
        fixture.get(&path, None).await,
        fixture.get(&path, Some(&session)).await,
    ]
}

async fn assert_todays_pages(fixture: &mut Fixture) {
    let [sign_in, denied] = login_pages(fixture).await;
    assert_page(sign_in, StatusCode::OK, "index.html").await;
    assert_page(denied, StatusCode::FORBIDDEN, "denied.html").await;
}

async fn assert_graphite_pages(fixture: &mut Fixture) {
    let [sign_in, denied] = login_pages(fixture).await;
    assert_graphite(sign_in, StatusCode::OK).await;
    assert_graphite(denied, StatusCode::FORBIDDEN).await;
}

async fn give(fixture: &Fixture, theme: Option<Uuid>) {
    let changed = fixture
        .store
        .set_application_theme(&fixture.acting, fixture.application, theme)
        .await;
    assert_eq!(changed, Ok(Ok(true)));
}

async fn make_default(fixture: &Fixture, theme: Uuid) {
    let changed = fixture
        .store
        .set_default_theme(&fixture.acting, theme)
        .await;
    assert_eq!(changed, Ok(Ok(true)));
}

fn log_lines(needle: &str) -> Vec<String> {
    let log = String::from_utf8(logs().lock().expect("log lock").clone()).expect("utf-8");
    let lines = log.lines().filter(|line| line.contains(needle));
    lines.map(str::to_owned).collect()
}

/// Everything but the two login pages of an application.
async fn other_pages(fixture: &Fixture) -> Vec<(StatusCode, String)> {
    let invalid = fixture.path(Some(("client_id", "not-a-client")), &[]);
    let mut answers = Vec::new();
    for path in ["/", "/enroll", "/oidc/logout", &invalid] {
        let request = Request::get(path).body(Body::empty()).expect("request");
        let response = fixture.router.clone().oneshot(request).await;
        let response = response.expect("response");
        answers.push((response.status(), text(response).await));
    }
    answers
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn the_next_request_after_a_change_shows_the_new_theme() {
    let web = themed_web_dir("change", [Some(SHELL), Some(SHELL)]);
    let mut fixture = Fixture::serving(&web).await;
    assert_todays_pages(&mut fixture).await;
    let others = other_pages(&fixture).await;

    make_default(&fixture, GRAPHITE).await;
    assert_graphite_pages(&mut fixture).await;
    assert_eq!(other_pages(&fixture).await, others);

    give(&fixture, Some(NOSTROMO)).await;
    assert_todays_pages(&mut fixture).await;

    make_default(&fixture, NOSTROMO).await;
    give(&fixture, Some(GRAPHITE)).await;
    assert_graphite_pages(&mut fixture).await;
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn a_missing_or_broken_shell_serves_todays_page_and_says_so_once() {
    let web = themed_web_dir("broken", [None, Some("<body>no marks</body>")]);
    let mut fixture = Fixture::serving(&web).await;
    give(&fixture, Some(GRAPHITE)).await;
    assert_todays_pages(&mut fixture).await;
    for kind in [r#""kind":"shell_unreadable""#, r#""kind":"shell""#] {
        let lines = log_lines(kind);
        assert_eq!(lines.len(), 1, "{kind}");
        assert!(lines[0].contains("theme_page_failed"));
        assert!(lines[0].contains(&GRAPHITE.to_string()));
    }
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn a_theme_the_binary_does_not_know_serves_todays_page() {
    let web = themed_web_dir("unknown", [Some(SHELL), Some(SHELL)]);
    let mut fixture = Fixture::serving(&web).await;
    execute(
        &mut fixture.raw,
        "INSERT INTO themes (id, name) VALUES \
         ('00000000-0000-4000-8000-0000000000ff', 'synthetic')",
    )
    .await;
    let unknown = Uuid::from_u128(0x0000_0000_0000_4000_8000_0000_0000_00ff);
    // No operation assigns a theme that is neither built in nor published.
    execute(
        &mut fixture.raw,
        "UPDATE applications SET theme_id = '00000000-0000-4000-8000-0000000000ff'",
    )
    .await;
    assert_todays_pages(&mut fixture).await;
    let lines = log_lines(&unknown.to_string());
    let failed = lines.iter().filter(|line| line.contains("unknown_theme"));
    assert_eq!(failed.count(), 2);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn without_the_default_theme_row_sign_in_still_works() {
    let web = themed_web_dir("no-default", [Some(SHELL), Some(SHELL)]);
    let mut fixture = Fixture::serving(&web).await;
    execute(&mut fixture.raw, "DELETE FROM default_theme").await;
    assert_todays_pages(&mut fixture).await;

    give(&fixture, Some(GRAPHITE)).await;
    assert_graphite_pages(&mut fixture).await;

    let unknown = Uuid::from_u128(9).to_string();
    let path = fixture.path(Some(("client_id", &unknown)), &[]);
    let response = fixture.get(&path, None).await;
    assert_page(response, StatusCode::BAD_REQUEST, "invalid-request.html").await;
    fixture.drop_database().await;
}
