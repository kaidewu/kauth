mod common;

use std::path::PathBuf;
use std::sync::OnceLock;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, Response, StatusCode, header};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use common::http::{ORIGIN, redis_store, redis_url, router, router_for, text};
use common::signing_key::{rsa_pem, signing_key_pem};
use common::{TestDatabase, captured_log, count, execute};
use kauth::domain::{
    ApplicationName, AuthorizationDecision, AuthorizationRequest, BrowserToken, Callbacks,
    GroupName, MAX_SIGN_OUT_REQUEST_BYTES, Scopes, SignOutAddresses, SigningKey, TokenPurpose,
};
use kauth::storage::{PostgresStore, SharedDependencies};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use tower::ServiceExt;
use url::form_urlencoded;
use uuid::Uuid;

const FORM: &str = "application/x-www-form-urlencoded";
const CALLBACK: &str = "https://client-one.test/cb";
/// The bare address of a site, without its slash.
const BACK: &str = "https://client-one.test";
const STATE: &str = "canary-state a&b=#+%";
const VERIFIER: &str = "canary-verifier-0123456789-0123456789-0123456789";
const CALL: &str = "/api/v1/sign-out";
const MEMBER: Uuid = Uuid::from_u128(2);

fn page_dir(name: &str, content: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("kauth-sign-out-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("web dir");
    std::fs::write(dir.join("sign-out.html"), content).expect("page");
    dir
}

fn web_dir() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| page_dir("page", r#"<meta content="end-session-request">"#))
        .clone()
}

/// A router without PostgreSQL or Redis.
fn down() -> Router {
    router_for(SharedDependencies::default(), ORIGIN, &web_dir())
}

async fn send(
    router: &Router,
    method: Method,
    uri: &str,
    headers: &[(header::HeaderName, &str)],
    body: &str,
) -> Response<Body> {
    let mut request = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        request = request.header(name, *value);
    }
    let request = request.body(Body::from(body.to_owned())).expect("request");
    router.clone().oneshot(request).await.expect("response")
}

/// The request the page carries, decoded.
async fn carried(response: Response<Body>) -> (String, Vec<u8>) {
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "text/html; charset=utf-8"
    );
    assert!(response.headers().get(header::SET_COOKIE).is_none());
    let page = text(response).await;
    let encoded = page
        .strip_prefix(r#"<meta content=""#)
        .and_then(|rest| rest.strip_suffix(r#"">"#))
        .expect("the page around the request");
    let raw = URL_SAFE_NO_PAD.decode(encoded).expect("base64url only");
    (encoded.to_owned(), raw)
}

async fn get_page(router: &Router, query: &str) -> Vec<u8> {
    let uri = format!("/oidc/logout?{query}");
    carried(send(router, Method::GET, &uri, &[], "").await)
        .await
        .1
}

async fn post_page(router: &Router, uri: &str, content_type: &str, body: &str) -> Vec<u8> {
    let headers = [(header::CONTENT_TYPE, content_type)];
    carried(send(router, Method::POST, uri, &headers, body).await)
        .await
        .1
}

fn call_body(request: &str, confirmed: bool) -> String {
    let request = URL_SAFE_NO_PAD.encode(request);
    json!({ "request": request, "confirmed": confirmed }).to_string()
}

#[tokio::test]
async fn get_and_post_give_the_same_page_and_keep_hostile_bytes_encoded() {
    let router = down();
    let hostile = "state=%22%3E%3Cscript%3E&x=\"'<>";
    let uri_safe = "state=%22%3E%3Cscript%3E&x=1";
    assert_eq!(get_page(&router, uri_safe).await, uri_safe.as_bytes());
    for content_type in [FORM, "application/x-www-form-urlencoded; charset=UTF-8"] {
        let raw = post_page(&router, "/oidc/logout", content_type, hostile).await;
        assert_eq!(raw, hostile.as_bytes(), "{content_type}");
    }
    let raw = post_page(&router, "/oidc/logout", "text/plain", hostile).await;
    assert_eq!(raw, b"");
    // A `POST` reads only its body.
    let raw = post_page(&router, "/oidc/logout?id_token_hint=canary", FORM, "").await;
    assert_eq!(raw, b"");
    let head = send(&router, Method::HEAD, "/oidc/logout", &[], "").await;
    assert_eq!(head.status(), StatusCode::OK);
    assert!(head.headers().get(header::SET_COOKIE).is_none());
}

#[tokio::test]
async fn a_request_of_eleven_kib_fits_the_call_and_a_longer_one_travels_empty() {
    let router = down();
    let longest = format!("x={}", "a".repeat(MAX_SIGN_OUT_REQUEST_BYTES - 2));
    let uri = format!("/oidc/logout?{longest}");
    let response = send(&router, Method::GET, &uri, &[], "").await;
    let (encoded, raw) = carried(response).await;
    assert_eq!(raw, longest.as_bytes());
    // Past the body limit and the parser: only the missing store is left to answer.
    let body = json!({ "request": encoded, "confirmed": false }).to_string();
    let response = send(&router, Method::POST, CALL, &json_headers(ORIGIN), &body).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let over = format!("{longest}a");
    assert_eq!(get_page(&router, &over).await, b"");
    assert_eq!(post_page(&router, "/oidc/logout", FORM, &over).await, b"");
}

fn json_headers(origin: &str) -> [(header::HeaderName, &str); 2] {
    [
        (header::CONTENT_TYPE, "application/json"),
        (header::ORIGIN, origin),
    ]
}

#[tokio::test]
async fn a_page_without_exactly_one_placeholder_is_not_served() {
    let log = captured_log();
    for (name, content) in [
        ("none", "<main></main>"),
        ("two", "end-session-request end-session-request"),
    ] {
        let web = page_dir(name, content);
        let router = router_for(SharedDependencies::default(), ORIGIN, &web);
        let response = send(&router, Method::GET, "/oidc/logout", &[], "").await;
        assert_eq!(
            response.status(),
            StatusCode::INTERNAL_SERVER_ERROR,
            "{name}"
        );
    }
    let log = log.lock().expect("log lock").clone();
    assert!(String::from_utf8_lossy(&log).contains("sign_out_page_unreadable"));
}

#[tokio::test]
async fn the_log_of_the_page_holds_no_part_of_the_request() {
    let log = captured_log();
    let router = down();
    let request = "id_token_hint=page-token&state=page-state\
                   &post_logout_redirect_uri=https://page-address.test";
    get_page(&router, request).await;
    post_page(&router, "/oidc/logout", FORM, request).await;
    let log = log.lock().expect("log lock").clone();
    let log = String::from_utf8_lossy(&log);
    assert!(log.contains(r#""route":"oidc_logout""#));
    for canary in ["page-token", "page-state", "page-address"] {
        assert!(!log.contains(canary), "{canary}");
    }
}

#[tokio::test]
async fn the_call_refuses_what_is_not_its_page_and_keeps_the_cookie_on_failure() {
    let router = down();
    let good = call_body("", true);
    let cookie = format!("__Host-kauth_session={}", "ab".repeat(32));
    let cookie = (header::COOKIE, cookie.as_str());
    for origin in [
        None,
        Some("null"),
        Some("https://sub.auth.kauth.test"),
        Some("https://client-one.test"),
    ] {
        let mut headers = vec![(header::CONTENT_TYPE, "application/json"), cookie.clone()];
        headers.extend(origin.map(|origin| (header::ORIGIN, origin)));
        let response = send(&router, Method::POST, CALL, &headers, &good).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{origin:?}");
        assert!(response.headers().get(header::SET_COOKIE).is_none());
    }
    let extra = json!({ "request": "", "confirmed": true, "x": 1 }).to_string();
    let not_base64 = json!({ "request": "a b", "confirmed": false }).to_string();
    let queried = format!("{CALL}?x=1");
    for (uri, body) in [
        (CALL, extra.as_str()),
        (CALL, &not_base64),
        (CALL, r#"{"request":""}"#),
        (CALL, "{"),
        (&queried, &good),
    ] {
        let response = send(&router, Method::POST, uri, &json_headers(ORIGIN), body).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{uri} {body}");
        assert!(response.headers().get(header::SET_COOKIE).is_none());
    }
    let headers = [json_headers(ORIGIN).as_slice(), &[cookie]].concat();
    let response = send(&router, Method::POST, CALL, &headers, &good).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(response.headers().get(header::SET_COOKIE).is_none());
}

fn encoded(pairs: &[(&str, &str)]) -> String {
    form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs)
        .finish()
}

fn cookie(session: &BrowserToken) -> String {
    format!("__Host-kauth_session={}", session.expose())
}

fn part(token: &str, index: usize) -> &str {
    token.split('.').nth(index).expect("compact form")
}

struct Fixture {
    database: TestDatabase,
    store: PostgresStore,
    raw: PgConnection,
    router: Router,
    application: Uuid,
    secret: String,
}

impl Fixture {
    /// MEMBER is in the one group allowed on the one application.
    async fn new() -> Self {
        captured_log();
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
        let admin = BrowserToken::generate().expect("token");
        sqlx::query("INSERT INTO sso_sessions (account_id, token_hash) VALUES ($1, $2)")
            .bind(Uuid::from_u128(1))
            .bind(admin.hash(TokenPurpose::Session).as_slice())
            .execute(&mut raw)
            .await
            .expect("session");
        let acting = store.use_session(&admin.hash(TokenPurpose::Session)).await;
        let acting = acting.expect("use").expect("live session");
        let group = GroupName::parse("test-group").expect("group name");
        let group = store.create_group(&acting, &group).await;
        let group = group.expect("create").expect("accepted").id;
        let added = store.add_group_member(&acting, group, MEMBER).await;
        assert_eq!(added, Ok(Ok(true)));
        let name = ApplicationName::parse("test-wiki").expect("application name");
        let callbacks = Callbacks::parse(&[CALLBACK]).expect("callbacks");
        let addresses = SignOutAddresses::parse(&[BACK]).expect("addresses");
        let secret = BrowserToken::generate().expect("secret");
        let hash = secret.hash(TokenPurpose::ClientSecret);
        let registered = store
            .register_application(&acting, &name, &callbacks, &addresses, &hash)
            .await;
        let application = registered.expect("register").expect("accepted").id;
        let added = store
            .add_application_group(&acting, application, group)
            .await;
        assert_eq!(added, Ok(Ok(true)));
        execute(&mut raw, "UPDATE sso_sessions SET ended_at = now()").await;
        let redis = redis_store(&redis_url()).await;
        let router = router(store.clone(), redis, &web_dir());
        Self {
            database,
            store,
            raw,
            router,
            application,
            secret: secret.expose(),
        }
    }

    async fn drop_database(self) {
        drop((self.store, self.router, self.raw));
        self.database.drop_database().await;
    }

    async fn session(&mut self) -> BrowserToken {
        let token = BrowserToken::generate().expect("token");
        sqlx::query("INSERT INTO sso_sessions (account_id, token_hash) VALUES ($1, $2)")
            .bind(MEMBER)
            .bind(token.hash(TokenPurpose::Session).as_slice())
            .execute(&mut self.raw)
            .await
            .expect("session");
        token
    }

    async fn live(&mut self, session: &BrowserToken) -> bool {
        sqlx::query_scalar("SELECT ended_at IS NULL FROM sso_sessions WHERE token_hash = $1")
            .bind(session.hash(TokenPurpose::Session).as_slice())
            .fetch_one(&mut self.raw)
            .await
            .expect("session")
    }

    async fn token_request(&self, body: &str) -> (StatusCode, Value) {
        let basic = STANDARD.encode(format!("{}:{}", self.application, self.secret));
        let basic = format!("Basic {basic}");
        let headers = [
            (header::AUTHORIZATION, basic.as_str()),
            (header::CONTENT_TYPE, FORM),
        ];
        let response = send(&self.router, Method::POST, "/oidc/token", &headers, body).await;
        let status = response.status();
        let answer = serde_json::from_str(&text(response).await).expect("json");
        (status, answer)
    }

    /// The token answer of an authorization in this session.
    async fn tokens(&self, session: &BrowserToken) -> Value {
        let code = BrowserToken::generate().expect("code");
        let request = AuthorizationRequest {
            application_id: self.application,
            callback: CALLBACK.to_owned(),
            state: "test-state".to_owned(),
            nonce: None,
            code_challenge: Sha256::digest(VERIFIER).into(),
            prompt_none: false,
            max_age: None,
            scopes: Scopes::parse("openid offline_access").expect("scope"),
        };
        let hash = code.hash(TokenPurpose::AuthorizationCode);
        let session = session.hash(TokenPurpose::Session);
        let decision = self.store.authorize(&session, &request, &hash).await;
        assert_eq!(decision, Ok(AuthorizationDecision::Granted));
        let code = code.expose();
        let body = encoded(&[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("redirect_uri", CALLBACK),
            ("code_verifier", VERIFIER),
        ]);
        let (status, answer) = self.token_request(&body).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        answer
    }

    /// The call of the page, with the request of the application as it arrived.
    async fn act(
        &self,
        session: Option<&BrowserToken>,
        request: &str,
        confirmed: bool,
    ) -> (HeaderMap, Value) {
        let cookie = session.map(cookie);
        let mut headers = json_headers(ORIGIN).to_vec();
        headers.extend(cookie.iter().map(|value| (header::COOKIE, value.as_str())));
        let body = call_body(request, confirmed);
        let response = send(&self.router, Method::POST, CALL, &headers, &body).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let headers = response.headers().clone();
        let answer = serde_json::from_str(&text(response).await).expect("json");
        (headers, answer)
    }

    /// The request of an application that asks to get the person back.
    fn request(&self, id_token: Option<&str>) -> String {
        let client_id = self.application.to_string();
        let mut pairs = vec![
            ("client_id", client_id.as_str()),
            ("post_logout_redirect_uri", BACK),
            ("state", STATE),
        ];
        pairs.extend(id_token.map(|token| ("id_token_hint", token)));
        encoded(&pairs)
    }

    async fn end_events(&mut self) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM audit_events WHERE operation = 'session_end'")
            .fetch_one(&mut self.raw)
            .await
            .expect("events")
    }
}

fn confirm() -> Value {
    json!({ "outcome": "confirm", "username": "test-member" })
}

/// Signed out, and returned to the registered address with exactly the `state` sent.
#[track_caller]
fn assert_returned(headers: &HeaderMap, answer: &Value) {
    assert_eq!(answer["outcome"], "signed_out", "{answer}");
    let cleared = headers[header::SET_COOKIE].to_str().expect("cookie");
    assert!(cleared.starts_with("__Host-kauth_session=;"), "{cleared}");
    let address = answer["return_to"].as_str().expect("address");
    assert!(address.starts_with("https://client-one.test"), "{address}");
    let address = url::Url::parse(address).expect("url");
    assert_eq!(address.path(), "/");
    assert_eq!(address.fragment(), None);
    let pairs: Vec<_> = address.query_pairs().collect();
    assert_eq!(pairs, [("state".into(), STATE.into())]);
}

fn signed_out_nowhere() -> Value {
    json!({ "outcome": "signed_out", "return_to": null })
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn a_real_id_token_signs_out_at_once_and_returns_with_the_state() {
    let mut fixture = Fixture::new().await;
    let session = fixture.session().await;
    let tokens = fixture.tokens(&session).await;
    let id_token = tokens["id_token"].as_str().expect("id token");
    let request = fixture.request(Some(id_token));

    let (headers, answer) = fixture.act(Some(&session), &request, false).await;
    assert_returned(&headers, &answer);
    assert!(!fixture.live(&session).await);
    // The answer was lost and the person tries again.
    let (headers, again) = fixture.act(Some(&session), &request, false).await;
    assert_returned(&headers, &again);
    assert_eq!(again, answer);
    assert_eq!(fixture.end_events().await, 1);

    let renewal = encoded(&[
        ("grant_type", "refresh_token"),
        (
            "refresh_token",
            tokens["refresh_token"].as_str().expect("token"),
        ),
    ]);
    let (status, refused) = fixture.token_request(&renewal).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(refused, json!({ "error": "invalid_grant" }));

    let log = captured_log().lock().expect("log lock").clone();
    let log = String::from_utf8(log).expect("utf-8");
    for event in [
        "sign_out_by_application",
        "\"proven\":true",
        "\"route\":\"sign_out\"",
    ] {
        assert!(log.contains(event), "{event}");
    }
    let secret = session.expose();
    for (index, value) in [id_token, "canary-state", "client-one.test", &secret]
        .into_iter()
        .enumerate()
    {
        assert!(!log.contains(value), "log holds secret {index}");
    }
    let events: String = sqlx::query_scalar("SELECT string_agg(e::text, ' ') FROM audit_events e")
        .fetch_one(&mut fixture.raw)
        .await
        .expect("events");
    for value in [id_token, "canary-state", "client-one.test"] {
        assert!(!events.contains(value));
    }
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn a_forged_token_asks_and_returns_nowhere() {
    let mut fixture = Fixture::new().await;
    let session = fixture.session().await;
    let tokens = fixture.tokens(&session).await;
    let real = tokens["id_token"].as_str().expect("id token");
    let claims = URL_SAFE_NO_PAD.decode(part(real, 1)).expect("payload");
    let claims: Value = serde_json::from_slice(&claims).expect("claims");
    let key = SigningKey::from_pem(signing_key_pem()).expect("test key");
    let other = SigningKey::from_pem(&rsa_pem(2048)).expect("other key");
    let changed = |name: &str, value: Value| {
        let mut claims = claims.clone();
        claims[name] = value;
        claims.to_string().into_bytes()
    };
    let same = claims.to_string().into_bytes();
    let signed = |payload: &[u8]| key.sign(payload).expect("sign");
    let header_of = |header: String| URL_SAFE_NO_PAD.encode(header);
    let none = header_of(r#"{"alg":"none"}"#.to_owned());
    let hs256 = header_of(format!(r#"{{"alg":"HS256","kid":"{}"}}"#, key.kid()));
    let other_signature = other.sign(&same).expect("sign");
    let body = part(real, 1);
    let forgeries = [
        (
            "other issuer",
            signed(&changed("iss", json!("https://other.test"))),
        ),
        ("aud not a UUID", signed(&changed("aud", json!("canary")))),
        (
            "another RSA key",
            format!("{}.{body}.{}", part(real, 0), part(&other_signature, 2)),
        ),
        ("alg none", format!("{none}.{body}.")),
        ("HS256", format!("{hs256}.{body}.{}", part(real, 2))),
        ("access token", key.sign_access_token(&same).expect("sign")),
    ];
    for (name, token) in &forgeries {
        let request = fixture.request(Some(token));
        let (_, answer) = fixture.act(Some(&session), &request, false).await;
        assert_eq!(answer, confirm(), "{name}");
        let (_, answer) = fixture.act(None, &request, false).await;
        assert_eq!(answer, signed_out_nowhere(), "{name}");
    }
    assert!(fixture.live(&session).await);
    // A "yes" inside the request of the application is not one.
    let request = format!("{}&confirmed=true", fixture.request(None));
    let (headers, answer) = fixture.act(Some(&session), &request, false).await;
    assert_eq!(answer, confirm());
    assert!(headers.get(header::SET_COOKIE).is_none());
    assert_eq!(fixture.end_events().await, 0);

    // Expiry is not read: the same claims, long expired, sign out at once.
    let request = fixture.request(Some(&signed(&changed("exp", json!(1)))));
    let (headers, answer) = fixture.act(Some(&session), &request, false).await;
    assert_returned(&headers, &answer);
    assert!(!fixture.live(&session).await);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn a_confirmation_ends_the_session_the_browser_has() {
    let mut fixture = Fixture::new().await;
    let asked = fixture.session().await;
    let later = fixture.session().await;
    let request = fixture.request(None);
    let (_, answer) = fixture.act(Some(&asked), &request, false).await;
    assert_eq!(answer, confirm());

    // Another origin cannot say yes.
    let cookie = cookie(&later);
    let body = call_body(&request, true);
    for origin in [None, Some("null"), Some("https://client-one.test")] {
        let mut headers = vec![
            (header::CONTENT_TYPE, "application/json"),
            (header::COOKIE, cookie.as_str()),
        ];
        headers.extend(origin.map(|origin| (header::ORIGIN, origin)));
        let response = send(&fixture.router, Method::POST, CALL, &headers, &body).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{origin:?}");
    }
    assert!(fixture.live(&later).await);

    // The question was about one session; the cookie now holds another, and that one ends.
    let (headers, answer) = fixture.act(Some(&later), &request, true).await;
    assert_returned(&headers, &answer);
    assert!(!fixture.live(&later).await);
    assert!(fixture.live(&asked).await);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn the_token_of_a_deleted_application_proves_nothing() {
    let mut fixture = Fixture::new().await;
    let session = fixture.session().await;
    let tokens = fixture.tokens(&session).await;
    let request = fixture.request(tokens["id_token"].as_str());
    // By hand: the rows that hang on it go first.
    for statement in [
        "DELETE FROM refresh_tokens",
        "DELETE FROM authorization_codes",
        "DELETE FROM application_groups",
        "DELETE FROM applications",
    ] {
        execute(&mut fixture.raw, statement).await;
    }
    let (_, answer) = fixture.act(Some(&session), &request, false).await;
    assert_eq!(answer, confirm());
    let (_, answer) = fixture.act(Some(&session), &request, true).await;
    assert_eq!(answer, signed_out_nowhere());
    assert!(!fixture.live(&session).await);
    assert_eq!(count(&mut fixture.raw, "applications").await, 0);
    fixture.drop_database().await;
}
