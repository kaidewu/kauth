mod common;

use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderValue, Method, Request, Response, StatusCode, header};
use common::assertion::{Assertion, USER_PRESENT_AND_VERIFIED, USER_PRESENT_ONLY};
use common::attestation::register;
use common::http::{
    ORIGIN, RP_ID, assert_not_in_audit_api, forwarder, redis_store, redis_url, router, text,
};
use common::{ActorAuditRow, TestDatabase, count, execute, session_audit_rows};
use kauth::domain::{PublicOrigin, Username, relying_party};
use kauth::storage::{BootstrapOutcome, EphemeralStore, PostgresStore};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use sqlx::types::Json;
use tower::ServiceExt;
use uuid::Uuid;
use webauthn_rs::Webauthn;
use webauthn_rs::prelude::PublicKeyCredential;

const OPTIONS: &str = "/api/v1/sign-in/options";
const CREDENTIAL: &str = "/api/v1/sign-in/credential";
const SESSION: &str = "/api/v1/session";
const REJECTED: &str = r#"{"error":"sign_in_rejected"}"#;
const UNAVAILABLE: &str = r#"{"error":"unavailable"}"#;
const CLEARED_CEREMONY: &str =
    "__Host-kauth_sign_in=; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age=0";
const CLEARED_SESSION: &str =
    "__Host-kauth_session=; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age=0";

#[derive(Clone, Copy)]
struct Account {
    id: Uuid,
    username: &'static str,
    credential_id: &'static [u8],
}

struct Ceremony {
    /// `name=value`, as a browser would send it back.
    cookie: String,
    challenge: String,
}

impl Ceremony {
    fn token(&self) -> &str {
        self.cookie.split_once('=').expect("cookie").1
    }

    fn key(&self) -> String {
        let mut bytes = [0u8; 32];
        for (i, byte) in bytes.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&self.token()[i * 2..i * 2 + 2], 16).expect("hex");
        }
        let digest = Sha256::new()
            .chain_update(b"kauth-sign-in-ceremony-token-v1")
            .chain_update(bytes)
            .finalize();
        format!("kauth:sign_in:ceremony:{}", hex(&digest))
    }

    fn assertion(&self, account: &Account, counter: u32) -> Assertion<'_> {
        Assertion {
            challenge: &self.challenge,
            origin: ORIGIN,
            rp_id: RP_ID,
            flags: USER_PRESENT_AND_VERIFIED,
            counter,
            credential_id: account.credential_id,
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn web_dir() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("kauth-sign-in-web-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("web dir");
        std::fs::write(dir.join("console.html"), "synthetic console").expect("console");
        dir
    })
    .clone()
}

struct Fixture {
    database: TestDatabase,
    store: PostgresStore,
    redis: EphemeralStore,
    raw: PgConnection,
    router: Router,
    webauthn: Webauthn,
    admin: Account,
}

impl Fixture {
    async fn new() -> Self {
        let database = TestDatabase::create().await;
        let store = database.store().await;
        store.migrate().await.expect("migrate");
        let raw = database.raw().await;
        let origin = PublicOrigin::parse(ORIGIN).expect("origin");
        let webauthn = relying_party(&origin).expect("relying party");
        let username = Username::parse("test-admin").expect("username");
        let outcome = store.bootstrap_administrator(&username).await;
        let BootstrapOutcome::Created(issued) = outcome.expect("bootstrap") else {
            panic!("expected a new administrator");
        };
        let admin = Account {
            id: issued.account_id,
            username: "test-admin",
            credential_id: b"synthetic-credential-1",
        };
        let verified = store
            .verify_code(&username, &issued.code)
            .await
            .expect("verify")
            .expect("accepted");
        store
            .complete_enrollment(
                admin.id,
                verified.code_id,
                &register(&webauthn, admin.id, admin.credential_id),
            )
            .await
            .expect("complete")
            .expect("enrolled");
        let redis = redis_store(&redis_url()).await;
        Self {
            router: router(store.clone(), redis.clone(), &web_dir()),
            database,
            store,
            redis,
            raw,
            webauthn,
            admin,
        }
    }

    async fn drop_database(self) {
        drop((self.store, self.router, self.raw));
        self.database.drop_database().await;
    }

    /// A second, non-administrator account, seeded with its passkey.
    async fn member(&mut self) -> Account {
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO accounts (username, status, activated_at) \
             VALUES ('test-member', 'active', now()) RETURNING id",
        )
        .fetch_one(&mut self.raw)
        .await
        .expect("member");
        let member = Account {
            id,
            username: "test-member",
            credential_id: b"synthetic-credential-2",
        };
        sqlx::query(
            "INSERT INTO passkeys (account_id, credential_id, credential) VALUES ($1, $2, $3)",
        )
        .bind(id)
        .bind(member.credential_id)
        .bind(Json(register(&self.webauthn, id, member.credential_id)))
        .execute(&mut self.raw)
        .await
        .expect("member passkey");
        member
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        origins: &[&str],
        cookie: Option<&str>,
        body: Option<Value>,
    ) -> Response<Body> {
        let mut request = Request::builder().method(method).uri(path);
        for origin in origins {
            request = request.header(header::ORIGIN, *origin);
        }
        if let Some(cookie) = cookie {
            request = request.header(header::COOKIE, cookie);
        }
        let body = match body {
            Some(body) => {
                request = request.header(header::CONTENT_TYPE, "application/json");
                Body::from(body.to_string())
            }
            None => Body::empty(),
        };
        let request = request.body(body).expect("request");
        self.router
            .clone()
            .oneshot(request)
            .await
            .expect("response")
    }

    async fn options(&self, username: &str) -> Response<Body> {
        let body = Some(json!({ "username": username }));
        self.send(Method::POST, OPTIONS, &[ORIGIN], None, body)
            .await
    }

    async fn begin(&self, account: &Account) -> Ceremony {
        ceremony(self.options(account.username).await).await
    }

    async fn finish(
        &self,
        cookie: Option<&str>,
        credential: &PublicKeyCredential,
    ) -> Response<Body> {
        let body = Some(json!({ "credential": credential }));
        self.send(Method::POST, CREDENTIAL, &[ORIGIN], cookie, body)
            .await
    }

    async fn attempt(&self, ceremony: &Ceremony, assertion: &Assertion<'_>) -> Response<Body> {
        self.finish(Some(&ceremony.cookie), &assertion.build())
            .await
    }

    /// Returns the session cookie as `name=value`.
    async fn sign_in(&self, account: &Account) -> String {
        let ceremony = self.begin(account).await;
        let response = self
            .attempt(&ceremony, &ceremony.assertion(account, 0))
            .await;
        session_cookie(&response)
    }

    async fn get(&self, path: &str, cookie: &str) -> Response<Body> {
        self.send(Method::GET, path, &[], Some(cookie), None).await
    }

    async fn status(&self, path: &str, cookie: &str) -> StatusCode {
        self.get(path, cookie).await.status()
    }

    async fn sign_out(&self, cookie: Option<&str>) -> Response<Body> {
        self.send(Method::DELETE, SESSION, &[ORIGIN], cookie, None)
            .await
    }

    async fn sessions(&mut self) -> i64 {
        count(&mut self.raw, "sso_sessions").await
    }

    async fn audits(&mut self) -> Vec<ActorAuditRow> {
        session_audit_rows(&mut self.raw).await
    }

    async fn last_reason(&mut self) -> Option<String> {
        self.audits().await.pop().expect("audit row").5
    }
}

fn set_cookies(response: &Response<Body>) -> Vec<String> {
    response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|value| value.to_str().expect("ascii").to_owned())
        .collect()
}

fn pair(set_cookie: &str) -> String {
    set_cookie.split(';').next().expect("pair").to_owned()
}

fn session_cookie(response: &Response<Body>) -> String {
    assert_eq!(response.status(), StatusCode::OK);
    pair(&set_cookies(response)[0])
}

async fn ceremony(response: Response<Body>) -> Ceremony {
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let cookies = set_cookies(&response);
    assert_eq!(cookies.len(), 1);
    let cookie = pair(&cookies[0]);
    let token = cookie
        .strip_prefix("__Host-kauth_sign_in=")
        .expect("ceremony cookie");
    assert_eq!(token.len(), 64);
    assert_eq!(
        cookies[0],
        format!("{cookie}; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age=300")
    );
    let body = text(response).await;
    assert!(!body.contains(token));
    let body: Value = serde_json::from_str(&body).expect("json");
    let options = &body["options"]["publicKey"];
    assert_eq!(options["rpId"], RP_ID);
    assert_eq!(options["userVerification"], "required");
    let challenge = options["challenge"].as_str().expect("challenge").to_owned();
    Ceremony { cookie, challenge }
}

/// 403, the ceremony cookie cleared and no session cookie.
async fn assert_denied(response: Response<Body>) {
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(set_cookies(&response), [CLEARED_CEREMONY]);
    assert_eq!(text(response).await, REJECTED);
}

async fn assert_unavailable(response: Response<Body>) {
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(set_cookies(&response).is_empty());
    assert_eq!(text(response).await, UNAVAILABLE);
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn sign_in_sets_the_session_cookie_and_stores_no_secrets() {
    let mut fixture = Fixture::new().await;
    let admin = fixture.admin;
    let ceremony = fixture.begin(&admin).await;
    let key = ceremony.key();
    let ttl = fixture.redis.ttl_millis(&key).await.expect("ttl");
    assert!((1..=300_000).contains(&ttl), "{ttl}");
    let state = fixture.redis.get(&key).await.expect("get").expect("state");
    assert!(!state.contains(admin.username) && !state.contains(ceremony.token()));
    let open = redis_entries().await;
    assert!(open.iter().any(|(name, _)| *name == key), "scan sees keys");

    let response = fixture
        .attempt(&ceremony, &ceremony.assertion(&admin, 0))
        .await;
    let cookie = session_cookie(&response);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let token = cookie
        .strip_prefix("__Host-kauth_session=")
        .expect("session cookie")
        .to_owned();
    assert_eq!(
        set_cookies(&response),
        [
            format!("{cookie}; Path=/; Secure; HttpOnly; SameSite=Lax"),
            CLEARED_CEREMONY.to_owned()
        ]
    );
    let body = r#"{"username":"test-admin","is_administrator":true}"#;
    assert_eq!(text(response).await, body);

    let read = fixture.get(SESSION, &cookie).await;
    assert_eq!(read.status(), StatusCode::OK);
    assert_eq!(read.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(text(read).await, body);
    let console = fixture.get("/console", &cookie).await;
    assert_eq!(console.status(), StatusCode::OK);
    assert_eq!(console.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(text(console).await, "synthetic console");
    let query = fixture.status("/api/v1/session?x=1", &cookie).await;
    assert_eq!(query, StatusCode::BAD_REQUEST);

    let id = Some(admin.id);
    let success = (
        "sign_in".into(),
        "success".into(),
        "account".into(),
        id,
        id,
        None,
    );
    assert_eq!(fixture.audits().await, [success]);
    assert_no_secrets(&mut fixture, &token, &ceremony).await;
    for (name, value) in redis_entries().await {
        assert!(!name.contains(&token) && !value.contains(&token), "{name}");
    }
    fixture.drop_database().await;
}

/// Every `kauth:` key in Redis with its value. A key that expired mid-scan reads as empty.
async fn redis_entries() -> Vec<(String, String)> {
    let certificates = redis::TlsCertificates {
        client_tls: None,
        root_cert: std::env::var_os("KAUTH_DEPENDENCY_CA_FILE")
            .map(|path| std::fs::read(path).expect("ca file")),
    };
    let client = redis::Client::build_with_tls(redis_url(), certificates).expect("client");
    let mut conn = client
        .get_multiplexed_async_connection()
        .await
        .expect("connect");
    let (mut cursor, mut entries) = (0u64, Vec::new());
    loop {
        let (next, keys): (u64, Vec<String>) = redis::cmd("SCAN")
            .arg(cursor)
            .arg("MATCH")
            .arg("kauth:*")
            .query_async(&mut conn)
            .await
            .expect("scan");
        for key in keys {
            let value: Option<String> = redis::cmd("GET")
                .arg(&key)
                .query_async(&mut conn)
                .await
                .expect("get");
            entries.push((key, value.unwrap_or_default()));
        }
        cursor = next;
        if cursor == 0 {
            return entries;
        }
    }
}

async fn assert_no_secrets(fixture: &mut Fixture, token: &str, ceremony: &Ceremony) {
    let ceremony_token = ceremony.token();
    let audit: Vec<String> = sqlx::query_scalar("SELECT e::text FROM audit_events e")
        .fetch_all(&mut fixture.raw)
        .await
        .expect("audit");
    let sessions: Vec<String> = sqlx::query_scalar("SELECT s::text FROM sso_sessions s")
        .fetch_all(&mut fixture.raw)
        .await
        .expect("sessions");
    let secrets: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT encode(s.token_hash, 'hex'), encode(p.credential_id, 'hex'), \
         p.credential->'cred'->>'cred_id' FROM sso_sessions s \
         JOIN passkeys p ON p.account_id = s.account_id",
    )
    .fetch_all(&mut fixture.raw)
    .await
    .expect("secrets");
    assert!(!secrets.is_empty());
    let audit = audit.join("\n");
    let username = fixture.admin.username;
    for (hash, credential_id, encoded) in &secrets {
        for secret in [
            token,
            hash,
            ceremony_token,
            username,
            credential_id,
            encoded,
        ] {
            assert!(!audit.contains(secret), "{secret}");
        }
    }
    assert!(!sessions.join("\n").contains(token));
    for (hash, credential_id, encoded) in &secrets {
        let secrets = [
            token,
            hash,
            ceremony_token,
            &ceremony.challenge,
            credential_id,
            encoded,
        ];
        let (router, raw) = (&fixture.router, &mut fixture.raw);
        assert_not_in_audit_api(router, raw, "sign_in", &secrets).await;
    }
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn each_broken_webauthn_property_is_denied() {
    let mut fixture = Fixture::new().await;
    let admin = fixture.admin;
    let elsewhere = fixture.begin(&admin).await;
    type Break = fn(&mut Assertion<'_>);
    let cases: [(&str, Break); 6] = [
        ("foreign origin", |a| a.origin = "https://evil.example.com"),
        ("subdomain", |a| a.origin = "https://sub.auth.kauth.test"),
        ("port", |a| a.origin = "https://auth.kauth.test:8443"),
        ("rp id", |a| a.rp_id = "kauth.test"),
        ("challenge", |a| {
            a.challenge = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
        }),
        ("no user verification", |a| a.flags = USER_PRESENT_ONLY),
    ];
    for (name, apply) in cases {
        let ceremony = fixture.begin(&admin).await;
        let mut assertion = ceremony.assertion(&admin, 0);
        apply(&mut assertion);
        let response = fixture.attempt(&ceremony, &assertion).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{name}");
        assert_denied(response).await;
    }
    let ceremony = fixture.begin(&admin).await;
    let mut assertion = ceremony.assertion(&admin, 0);
    assertion.challenge = &elsewhere.challenge;
    assert_denied(fixture.attempt(&ceremony, &assertion).await).await;

    assert_eq!(fixture.sessions().await, 0);
    let audits = fixture.audits().await;
    assert_eq!(audits.len(), 7);
    for row in audits {
        assert_eq!(row.1, "denied");
        assert_eq!(row.4, Some(admin.id));
        assert_eq!(row.5.as_deref(), Some("passkey_invalid"));
    }
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn a_ceremony_needs_its_own_cookie_and_state() {
    let mut fixture = Fixture::new().await;
    let admin = fixture.admin;

    let mine = fixture.begin(&admin).await;
    let credential = mine.assertion(&admin, 0).build();
    assert_denied(fixture.finish(None, &credential).await).await;
    let unknown = format!("__Host-kauth_sign_in={}", "ab".repeat(32));
    assert_denied(fixture.finish(Some(&unknown), &credential).await).await;
    let malformed = "__Host-kauth_sign_in=not-a-token";
    assert_denied(fixture.finish(Some(malformed), &credential).await).await;
    let twice = format!("{}; {}", mine.cookie, mine.cookie);
    assert_denied(fixture.finish(Some(&twice), &credential).await).await;

    let theirs = fixture.begin(&admin).await;
    assert_denied(fixture.finish(Some(&theirs.cookie), &credential).await).await;

    let lost = fixture.begin(&admin).await;
    let taken = fixture.redis.take(&lost.key()).await.expect("take");
    assert!(taken.is_some());
    let response = fixture.attempt(&lost, &lost.assertion(&admin, 0)).await;
    assert_denied(response).await;
    assert_eq!(fixture.sessions().await, 0);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn a_ceremony_is_spent_by_one_attempt() {
    let mut fixture = Fixture::new().await;
    let admin = fixture.admin;
    let spent = fixture.begin(&admin).await;
    let mut unverified = spent.assertion(&admin, 0);
    unverified.flags = USER_PRESENT_ONLY;
    assert_denied(fixture.attempt(&spent, &unverified).await).await;
    let response = fixture.attempt(&spent, &spent.assertion(&admin, 0)).await;
    assert_denied(response).await;
    assert_eq!(fixture.sessions().await, 0);

    let raced = fixture.begin(&admin).await;
    let assertion = raced.assertion(&admin, 0);
    let (a, b) = tokio::join!(
        fixture.attempt(&raced, &assertion),
        fixture.attempt(&raced, &assertion),
    );
    let mut statuses = [a.status(), b.status()];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::OK, StatusCode::FORBIDDEN]);
    assert_eq!(fixture.sessions().await, 1);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn verification_uses_the_current_account_and_credential() {
    let mut fixture = Fixture::new().await;
    let admin = fixture.admin;
    let member = fixture.member().await;

    // A well-formed signature over other data.
    let ceremony = fixture.begin(&admin).await;
    let mut forged = ceremony.assertion(&admin, 0).build();
    forged.response.signature = ceremony.assertion(&admin, 1).build().response.signature;
    assert_denied(fixture.finish(Some(&ceremony.cookie), &forged).await).await;
    assert_eq!(
        fixture.last_reason().await.as_deref(),
        Some("passkey_invalid")
    );

    let ceremony = fixture.begin(&admin).await;
    let response = fixture
        .attempt(&ceremony, &ceremony.assertion(&member, 0))
        .await;
    assert_denied(response).await;
    assert_eq!(
        fixture.last_reason().await.as_deref(),
        Some("passkey_invalid")
    );

    let ceremony = fixture.begin(&admin).await;
    execute(
        &mut fixture.raw,
        "UPDATE accounts SET status = 'pending' WHERE username = 'test-admin'",
    )
    .await;
    let response = fixture
        .attempt(&ceremony, &ceremony.assertion(&admin, 0))
        .await;
    assert_denied(response).await;
    assert_eq!(fixture.last_reason().await.as_deref(), Some("not_active"));

    let ceremony = fixture.begin(&member).await;
    execute(&mut fixture.raw, "DELETE FROM passkeys").await;
    let response = fixture
        .attempt(&ceremony, &ceremony.assertion(&member, 0))
        .await;
    assert_denied(response).await;
    let reason = fixture.last_reason().await;
    assert_eq!(reason.as_deref(), Some("passkey_removed"));
    assert_eq!(fixture.sessions().await, 0);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn the_counter_is_compared_with_the_stored_one() {
    let mut fixture = Fixture::new().await;
    let admin = fixture.admin;
    fixture.sign_in(&admin).await;
    fixture.sign_in(&admin).await;

    // Both ceremonies are opened at counter 0.
    let first = fixture.begin(&admin).await;
    let second = fixture.begin(&admin).await;
    let response = fixture.attempt(&first, &first.assertion(&admin, 7)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let response = fixture.attempt(&second, &second.assertion(&admin, 7)).await;
    assert_denied(response).await;
    let reason = fixture.last_reason().await;
    assert_eq!(reason.as_deref(), Some("counter_regressed"));
    let stored: i64 =
        sqlx::query_scalar("SELECT (credential->'cred'->>'counter')::bigint FROM passkeys")
            .fetch_one(&mut fixture.raw)
            .await
            .expect("counter");
    assert_eq!(stored, 7);
    assert_eq!(fixture.sessions().await, 3);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn a_counter_below_the_stored_one_is_audited_as_regressed() {
    let mut fixture = Fixture::new().await;
    let admin = fixture.admin;
    let ceremony = fixture.begin(&admin).await;
    let response = fixture
        .attempt(&ceremony, &ceremony.assertion(&admin, 7))
        .await;
    assert_eq!(response.status(), StatusCode::OK);

    let ceremony = fixture.begin(&admin).await;
    let response = fixture
        .attempt(&ceremony, &ceremony.assertion(&admin, 5))
        .await;
    assert_denied(response).await;
    let reason = fixture.last_reason().await;
    assert_eq!(reason.as_deref(), Some("counter_regressed"));
    assert_eq!(fixture.sessions().await, 1);
    fixture.drop_database().await;
}

/// Redis is down: an ineligible account is refused without it, so nothing was written for it.
#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn ineligible_accounts_open_no_ceremony_and_redis_loss_keeps_sessions() {
    let mut fixture = Fixture::new().await;
    let admin = fixture.admin;
    execute(
        &mut fixture.raw,
        "INSERT INTO accounts (username, status, activated_at) VALUES \
         ('test-pending', 'pending', NULL), ('test-keyless', 'active', now())",
    )
    .await;
    let (proxy, url) = forwarder().await;
    let proxied = redis_store(&url).await;
    fixture.router = router(fixture.store.clone(), proxied, &web_dir());
    let session = fixture.sign_in(&admin).await;
    let open = fixture.begin(&admin).await;
    proxy.abort();
    let _ = proxy.await;
    tokio::time::sleep(Duration::from_millis(100)).await;

    for username in ["test-nobody", "test-pending", "test-keyless", "no spaces"] {
        let response = fixture.options(username).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{username}");
        assert!(set_cookies(&response).is_empty(), "{username}");
        assert_eq!(text(response).await, REJECTED, "{username}");
    }
    assert_unavailable(fixture.options(admin.username).await).await;
    let response = fixture.attempt(&open, &open.assertion(&admin, 0)).await;
    assert_unavailable(response).await;
    assert_eq!(fixture.status(SESSION, &session).await, StatusCode::OK);
    assert_eq!(fixture.sessions().await, 1);
    let response = fixture.sign_out(Some(&session)).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn sign_in_stores_only_a_label_of_the_user_agent() {
    let mut fixture = Fixture::new().await;
    let admin = fixture.admin;
    let chrome = "Mozilla/5.0 (Linux; Android 10; K) Chrome/130.0 Mobile Safari/537.36";
    let cases = [
        (Some(chrome.as_bytes()), Some("Chrome on Android")),
        (None, None),
        (Some(&b"Chrome/130 \xff"[..]), None),
    ];
    for (user_agent, expected) in cases {
        let ceremony = fixture.begin(&admin).await;
        let credential = ceremony.assertion(&admin, 0).build();
        let mut request = Request::builder()
            .method(Method::POST)
            .uri(CREDENTIAL)
            .header(header::ORIGIN, ORIGIN)
            .header(header::COOKIE, &ceremony.cookie)
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(value) = user_agent {
            let value = HeaderValue::from_bytes(value).expect("header");
            request = request.header(header::USER_AGENT, value);
        }
        let body = json!({ "credential": credential }).to_string();
        let request = request.body(Body::from(body)).expect("request");
        let response = fixture.router.clone().oneshot(request).await;
        assert_eq!(response.expect("response").status(), StatusCode::OK);
        let client: Option<String> = sqlx::query_scalar(
            "SELECT client FROM sso_sessions ORDER BY authenticated_at DESC LIMIT 1",
        )
        .fetch_one(&mut fixture.raw)
        .await
        .expect("client");
        assert_eq!(client.as_deref(), expected, "{user_agent:?}");
    }
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn a_revoked_session_stays_ended_with_redis_down() {
    let mut fixture = Fixture::new().await;
    let admin = fixture.admin;
    let member = fixture.member().await;
    let (proxy, url) = forwarder().await;
    let proxied = redis_store(&url).await;
    fixture.router = router(fixture.store.clone(), proxied, &web_dir());
    let admin_session = fixture.sign_in(&admin).await;
    let revoked = fixture.sign_in(&member).await;
    let kept = fixture.sign_in(&member).await;
    let oldest: Uuid = sqlx::query_scalar(
        "SELECT id FROM sso_sessions WHERE account_id = $1 ORDER BY authenticated_at LIMIT 1",
    )
    .bind(member.id)
    .fetch_one(&mut fixture.raw)
    .await
    .expect("session id");
    proxy.abort();
    let _ = proxy.await;
    tokio::time::sleep(Duration::from_millis(100)).await;

    let path = format!("/api/v1/accounts/{}/sessions/{oldest}", member.id);
    let cookie = Some(admin_session.as_str());
    let response = fixture
        .send(Method::DELETE, &path, &[ORIGIN], cookie, None)
        .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let status = fixture.status(SESSION, &revoked).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(fixture.status(SESSION, &kept).await, StatusCode::OK);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn a_rename_keeps_the_passkey_sessions_and_open_ceremony() {
    let mut fixture = Fixture::new().await;
    let admin = fixture.admin;
    let member = fixture.member().await;
    let admin_session = fixture.sign_in(&admin).await;
    let session = fixture.sign_in(&member).await;
    let opened = fixture.begin(&member).await;

    let path = format!("/api/v1/accounts/{}", member.id);
    let body = Some(json!({ "username": "test-renamed" }));
    let cookie = Some(admin_session.as_str());
    let response = fixture
        .send(Method::PATCH, &path, &[ORIGIN], cookie, body)
        .await;
    assert_eq!(response.status(), StatusCode::OK);

    let finished = fixture
        .attempt(&opened, &opened.assertion(&member, 0))
        .await;
    assert_eq!(finished.status(), StatusCode::OK);
    let read = fixture.get(SESSION, &session).await;
    let body = r#"{"username":"test-renamed","is_administrator":false}"#;
    assert_eq!(text(read).await, body);

    let refused = fixture.options(member.username).await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    assert!(set_cookies(&refused).is_empty());
    assert_eq!(text(refused).await, REJECTED);
    let renamed = Account {
        username: "test-renamed",
        ..member
    };
    fixture.sign_in(&renamed).await;
    fixture.drop_database().await;
}

/// Sessions and account status live in PostgreSQL only, so a warm session and an open ceremony
/// do not outlive a disable made while Redis is down.
#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn disable_takes_effect_with_warm_sessions_and_redis_down() {
    let mut fixture = Fixture::new().await;
    let admin = fixture.admin;
    let member = fixture.member().await;
    let (proxy, url) = forwarder().await;
    let proxied = redis_store(&url).await;
    fixture.router = router(fixture.store.clone(), proxied, &web_dir());
    let admin_session = fixture.sign_in(&admin).await;
    let sessions = [
        fixture.sign_in(&member).await,
        fixture.sign_in(&member).await,
    ];
    for session in &sessions {
        assert_eq!(fixture.status(SESSION, session).await, StatusCode::OK);
    }
    let open = fixture.begin(&member).await;
    proxy.abort();
    let _ = proxy.await;
    tokio::time::sleep(Duration::from_millis(100)).await;

    let path = format!("/api/v1/accounts/{}/disable", member.id);
    let cookie = Some(admin_session.as_str());
    let response = fixture
        .send(Method::POST, &path, &[ORIGIN], cookie, None)
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    for session in &sessions {
        let status = fixture.status(SESSION, session).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    let status = fixture.status(SESSION, &admin_session).await;
    assert_eq!(status, StatusCode::OK);

    fixture.router = router(fixture.store.clone(), fixture.redis.clone(), &web_dir());
    let response = fixture.attempt(&open, &open.assertion(&member, 0)).await;
    assert_denied(response).await;
    assert_eq!(fixture.last_reason().await.as_deref(), Some("not_active"));
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn the_same_passkey_signs_in_after_a_reactivation() {
    let mut fixture = Fixture::new().await;
    let admin = fixture.admin;
    let member = fixture.member().await;
    let admin_session = fixture.sign_in(&admin).await;
    let old = fixture.sign_in(&member).await;
    let open = fixture.begin(&member).await;
    let cookie = Some(admin_session.as_str());
    for action in ["disable", "reactivate"] {
        let path = format!("/api/v1/accounts/{}/{action}", member.id);
        let response = fixture
            .send(Method::POST, &path, &[ORIGIN], cookie, None)
            .await;
        assert_eq!(response.status(), StatusCode::OK, "{action}");
    }
    assert_eq!(
        fixture.status(SESSION, &old).await,
        StatusCode::UNAUTHORIZED
    );

    // A sign-in opened before the disable still ends in one new session.
    let sessions = fixture.sessions().await;
    let response = fixture.attempt(&open, &open.assertion(&member, 0)).await;
    let new = session_cookie(&response);
    assert_eq!(fixture.status(SESSION, &new).await, StatusCode::OK);
    assert_eq!(fixture.sessions().await, sessions + 1);
    let again = fixture.sign_in(&member).await;
    assert_eq!(fixture.status(SESSION, &again).await, StatusCode::OK);
    assert_eq!(
        fixture.status(SESSION, &old).await,
        StatusCode::UNAUTHORIZED
    );
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn mutations_require_the_exact_origin_and_spend_nothing_without_it() {
    let fixture = Fixture::new().await;
    let admin = fixture.admin;
    let session = fixture.sign_in(&admin).await;
    let ceremony = fixture.begin(&admin).await;
    let credential = ceremony.assertion(&admin, 0).build();
    let bad: [&[&str]; 5] = [
        &[],
        &["null"],
        &["https://evil.example.com"],
        &["https://sub.auth.kauth.test"],
        &[ORIGIN, ORIGIN],
    ];
    for origins in bad {
        let requests = [
            (
                Method::POST,
                OPTIONS,
                Some(json!({ "username": admin.username })),
            ),
            (
                Method::POST,
                CREDENTIAL,
                Some(json!({ "credential": credential })),
            ),
            (Method::DELETE, SESSION, None),
        ];
        for (method, path, body) in requests {
            let cookies = format!("{}; {session}", ceremony.cookie);
            let response = fixture
                .send(method, path, origins, Some(&cookies), body)
                .await;
            assert_eq!(
                response.status(),
                StatusCode::FORBIDDEN,
                "{path} {origins:?}"
            );
            assert!(set_cookies(&response).is_empty());
            assert_eq!(text(response).await, r#"{"error":"forbidden"}"#);
        }
    }
    let read = fixture
        .send(
            Method::GET,
            SESSION,
            &["https://evil.example.com"],
            Some(&session),
            None,
        )
        .await;
    assert_eq!(read.status(), StatusCode::OK);
    assert_eq!(fixture.status(SESSION, &session).await, StatusCode::OK);
    let response = fixture.finish(Some(&ceremony.cookie), &credential).await;
    assert_eq!(response.status(), StatusCode::OK);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn the_console_is_for_administrators_on_every_request() {
    let mut fixture = Fixture::new().await;
    let admin = fixture.admin;
    let member = fixture.member().await;
    let member_session = fixture.sign_in(&member).await;
    let read = fixture.get(SESSION, &member_session).await;
    let body = r#"{"username":"test-member","is_administrator":false}"#;
    assert_eq!(text(read).await, body);
    let refused = fixture.get("/console", &member_session).await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    assert_eq!(text(refused).await, r#"{"error":"forbidden"}"#);

    let session = fixture.sign_in(&admin).await;
    assert_eq!(fixture.status("/console", &session).await, StatusCode::OK);
    execute(
        &mut fixture.raw,
        "UPDATE accounts SET is_administrator = false",
    )
    .await;
    let status = fixture.status("/console", &session).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn sign_out_ends_that_session_on_the_server() {
    let mut fixture = Fixture::new().await;
    let admin = fixture.admin;
    let ended = fixture.sign_in(&admin).await;
    let kept = fixture.sign_in(&admin).await;

    let query = fixture
        .send(
            Method::DELETE,
            "/api/v1/session?x=1",
            &[ORIGIN],
            Some(&ended),
            None,
        )
        .await;
    assert_eq!(query.status(), StatusCode::BAD_REQUEST);
    assert_eq!(fixture.status(SESSION, &ended).await, StatusCode::OK);

    for cookie in [Some(ended.as_str()), Some(ended.as_str()), None] {
        let response = fixture.sign_out(cookie).await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(set_cookies(&response), [CLEARED_SESSION]);
    }
    let replayed = fixture.get(SESSION, &ended).await;
    assert_eq!(replayed.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(text(replayed).await, r#"{"error":"unauthenticated"}"#);
    let console = fixture.get("/console", &ended).await;
    assert_eq!(console.status(), StatusCode::SEE_OTHER);
    assert_eq!(console.headers()[header::LOCATION], "/");
    assert_eq!(fixture.status(SESSION, &kept).await, StatusCode::OK);

    // A new sign-in in the same browser ends the session it presented.
    let ceremony = fixture.begin(&admin).await;
    let credential = ceremony.assertion(&admin, 0).build();
    let cookies = format!("{}; {kept}", ceremony.cookie);
    let replacement = session_cookie(&fixture.finish(Some(&cookies), &credential).await);
    assert_eq!(
        fixture.status(SESSION, &kept).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(fixture.status(SESSION, &replacement).await, StatusCode::OK);
    let audits = fixture.audits().await;
    let ends = audits.iter().filter(|row| row.0 == "session_end").count();
    assert_eq!(ends, 2);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn a_database_failure_neither_creates_nor_ends_a_session() {
    let mut fixture = Fixture::new().await;
    let admin = fixture.admin;
    let session = fixture.sign_in(&admin).await;

    execute(
        &mut fixture.raw,
        "ALTER TABLE audit_events ADD CONSTRAINT no_session_end \
         CHECK (operation <> 'session_end') NOT VALID",
    )
    .await;
    assert_unavailable(fixture.sign_out(Some(&session)).await).await;
    assert_eq!(fixture.status(SESSION, &session).await, StatusCode::OK);

    execute(
        &mut fixture.raw,
        "ALTER TABLE audit_events ADD CONSTRAINT no_sign_in \
         CHECK (operation <> 'sign_in') NOT VALID",
    )
    .await;
    let ceremony = fixture.begin(&admin).await;
    let response = fixture
        .attempt(&ceremony, &ceremony.assertion(&admin, 0))
        .await;
    assert_unavailable(response).await;
    assert_eq!(fixture.sessions().await, 1);

    // A failed verification stays denied when its audit row cannot be written.
    let ceremony = fixture.begin(&admin).await;
    let mut unverified = ceremony.assertion(&admin, 0);
    unverified.flags = USER_PRESENT_ONLY;
    assert_denied(fixture.attempt(&ceremony, &unverified).await).await;
    fixture.drop_database().await;
}
