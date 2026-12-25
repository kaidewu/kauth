mod common;

use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, Response, StatusCode, header};
use common::assertion::{Assertion, USER_PRESENT_AND_VERIFIED, USER_PRESENT_ONLY};
use common::attestation::{self, Attestation, register};
use common::http::{
    ORIGIN, RP_ID, assert_not_in_audit_api, forwarder, redis_store, redis_url, router, text,
};
use common::{PasskeyAuditRow, TestDatabase, count, execute, passkey_audit_rows};
use kauth::config::LogLevel;
use kauth::domain::{PublicOrigin, relying_party};
use kauth::schemas::{BeginEnrollmentResponse, PasskeyVerificationResponse};
use kauth::storage::{EphemeralStore, PostgresStore};
use serde_json::{Value, json};
use sqlx::PgConnection;
use sqlx::types::Json;
use tower::ServiceExt;
use uuid::Uuid;
use webauthn_rs::Webauthn;
use webauthn_rs::prelude::PublicKeyCredential;

const PASSKEYS: &str = "/api/v1/passkeys";
const VERIFICATION: &str = "/api/v1/passkeys/verification";
const OPTIONS: &str = "/api/v1/passkeys/options";
const SIGN_IN_OPTIONS: &str = "/api/v1/sign-in/options";
const SIGN_IN_CREDENTIAL: &str = "/api/v1/sign-in/credential";
const REJECTED: &str = r#"{"error":"passkey_rejected"}"#;
const LAST: &str = r#"{"error":"last_passkey"}"#;
const NOT_FOUND: &str = r#"{"error":"not_found"}"#;

const A: &[u8] = b"synthetic-credential-a";
const B: &[u8] = b"synthetic-credential-b";
const C: &[u8] = b"synthetic-credential-c";
const FOREIGN: &[u8] = b"synthetic-credential-f";
/// Enrolled through the API, unlike `A`, which the fixture member already owns.
const A_NEW: &[u8] = b"synthetic-credential-lost";

fn removal_verification(id: Uuid) -> String {
    format!("{PASSKEYS}/{id}/verification")
}

fn removal(id: Uuid) -> String {
    format!("{PASSKEYS}/{id}/removal")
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
        let dir = std::env::temp_dir().join(format!("kauth-passkeys-web-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("web dir");
        std::fs::write(dir.join("passkeys.html"), "synthetic passkeys").expect("page");
        dir
    })
    .clone()
}

/// An opened verification, as the page would hold it.
struct Opened {
    ceremony_id: Uuid,
    challenge: String,
    allowed: Vec<Vec<u8>>,
}

impl Opened {
    fn assertion<'a>(&'a self, credential_id: &'a [u8]) -> Assertion<'a> {
        Assertion {
            challenge: &self.challenge,
            origin: ORIGIN,
            rp_id: RP_ID,
            flags: USER_PRESENT_AND_VERIFIED,
            counter: 0,
            credential_id,
        }
    }

    fn body(&self, credential_id: &[u8]) -> Value {
        verify_body(self.ceremony_id, &self.assertion(credential_id).build())
    }
}

/// An opened registration.
struct Creating {
    response: BeginEnrollmentResponse,
    challenge: String,
}

impl Creating {
    fn body(&self, credential_id: &[u8]) -> Value {
        let credential = Attestation {
            challenge: &self.challenge,
            origin: ORIGIN,
            rp_id: RP_ID,
            flags: attestation::USER_PRESENT_AND_VERIFIED,
            credential_id,
        }
        .build();
        json!({ "ceremony_id": self.response.ceremony_id, "credential": credential })
    }

    fn excluded(&self) -> Vec<Vec<u8>> {
        let options = &self.response.options.public_key;
        let excluded = options.exclude_credentials.iter().flatten();
        excluded.map(|c| c.id.as_slice().to_vec()).collect()
    }
}

fn verify_body(ceremony_id: Uuid, credential: &PublicKeyCredential) -> Value {
    json!({ "ceremony_id": ceremony_id, "credential": credential })
}

#[derive(Clone, Copy)]
struct Account {
    id: Uuid,
    username: &'static str,
}

struct Fixture {
    database: TestDatabase,
    store: PostgresStore,
    redis: EphemeralStore,
    raw: PgConnection,
    router: Router,
    webauthn: Webauthn,
    member: Account,
    a: Uuid,
}

impl Fixture {
    /// A non-administrator with one passkey, `A`.
    async fn new() -> Self {
        logs();
        let database = TestDatabase::create().await;
        let store = database.store().await;
        store.migrate().await.expect("migrate");
        let raw = database.raw().await;
        let origin = PublicOrigin::parse(ORIGIN).expect("origin");
        let webauthn = relying_party(&origin).expect("relying party");
        let redis = redis_store(&redis_url()).await;
        let mut fixture = Self {
            router: router(store.clone(), redis.clone(), &web_dir()),
            database,
            store,
            redis,
            raw,
            webauthn,
            member: Account {
                id: Uuid::nil(),
                username: "test-member",
            },
            a: Uuid::nil(),
        };
        fixture.member = fixture.account("test-member").await;
        fixture.a = fixture.insert_passkey(fixture.member, A).await;
        fixture
    }

    async fn drop_database(self) {
        drop((self.store, self.router, self.raw));
        self.database.drop_database().await;
    }

    async fn account(&mut self, username: &'static str) -> Account {
        let id = sqlx::query_scalar(
            "INSERT INTO accounts (username, status, activated_at) \
             VALUES ($1, 'active', now()) RETURNING id",
        )
        .bind(username)
        .fetch_one(&mut self.raw)
        .await
        .expect("account");
        Account { id, username }
    }

    async fn insert_passkey(&mut self, account: Account, credential_id: &[u8]) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO passkeys (account_id, credential_id, credential) \
             VALUES ($1, $2, $3) RETURNING id",
        )
        .bind(account.id)
        .bind(credential_id)
        .bind(Json(register(&self.webauthn, account.id, credential_id)))
        .fetch_one(&mut self.raw)
        .await
        .expect("passkey")
    }

    async fn ids(&mut self) -> Vec<Uuid> {
        sqlx::query_scalar("SELECT id FROM passkeys WHERE account_id = $1 ORDER BY created_at, id")
            .bind(self.member.id)
            .fetch_all(&mut self.raw)
            .await
            .expect("passkeys")
    }

    async fn audits(&mut self) -> Vec<PasskeyAuditRow> {
        passkey_audit_rows(&mut self.raw).await
    }

    fn row(
        &self,
        operation: &str,
        passkey_id: Option<Uuid>,
        reason: Option<&str>,
    ) -> PasskeyAuditRow {
        let outcome = if reason.is_some() {
            "denied"
        } else {
            "success"
        };
        (
            operation.to_owned(),
            outcome.to_owned(),
            Some(self.member.id),
            Some(self.member.id),
            passkey_id,
            reason.map(str::to_owned),
        )
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        cookie: Option<&str>,
        body: Option<Value>,
    ) -> Response<Body> {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::ORIGIN, ORIGIN);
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

    async fn post(&self, path: &str, cookie: &str, body: Value) -> Response<Body> {
        self.send(Method::POST, path, Some(cookie), Some(body))
            .await
    }

    async fn sign_in_options(&self, account: Account) -> (String, String) {
        let body = json!({ "username": account.username });
        let response = self
            .send(Method::POST, SIGN_IN_OPTIONS, None, Some(body))
            .await;
        let cookie = first_cookie(&response);
        let body: Value = serde_json::from_str(&text(response).await).expect("json");
        let challenge = body["options"]["publicKey"]["challenge"].as_str();
        (cookie, challenge.expect("challenge").to_owned())
    }

    async fn sign_in_finish(
        &self,
        (cookie, challenge): &(String, String),
        credential_id: &[u8],
    ) -> Response<Body> {
        let opened = Opened {
            ceremony_id: Uuid::nil(),
            challenge: challenge.clone(),
            allowed: Vec::new(),
        };
        let body = json!({ "credential": opened.assertion(credential_id).build() });
        self.post(SIGN_IN_CREDENTIAL, cookie, body).await
    }

    /// Returns the session cookie as `name=value`.
    async fn sign_in(&self, account: Account, credential_id: &[u8]) -> String {
        let ceremony = self.sign_in_options(account).await;
        let response = self.sign_in_finish(&ceremony, credential_id).await;
        assert_eq!(response.status(), StatusCode::OK);
        first_cookie(&response)
    }

    async fn open(&self, path: &str, cookie: &str) -> Opened {
        let response = self.send(Method::POST, path, Some(cookie), None).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let body = text(response).await;
        let raw: Value = serde_json::from_str(&body).expect("json");
        let typed: PasskeyVerificationResponse = serde_json::from_str(&body).expect("typed");
        let options = &raw["options"]["publicKey"];
        assert_eq!(options["userVerification"], "required");
        let allowed = typed.options.public_key.allow_credentials.iter();
        Opened {
            ceremony_id: typed.ceremony_id,
            challenge: options["challenge"].as_str().expect("challenge").to_owned(),
            allowed: allowed.map(|c| c.id.as_slice().to_vec()).collect(),
        }
    }

    /// Steps 1 and 2 of an addition, confirmed with `with`.
    async fn creating(&self, cookie: &str, with: &[u8]) -> Creating {
        let opened = self.open(VERIFICATION, cookie).await;
        let response = self.post(OPTIONS, cookie, opened.body(with)).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = text(response).await;
        let raw: Value = serde_json::from_str(&body).expect("json");
        let challenge = raw["options"]["publicKey"]["challenge"].as_str();
        Creating {
            challenge: challenge.expect("challenge").to_owned(),
            response: serde_json::from_str(&body).expect("typed"),
        }
    }
}

fn first_cookie(response: &Response<Body>) -> String {
    let value = response.headers()[header::SET_COOKIE]
        .to_str()
        .expect("ascii");
    value.split(';').next().expect("pair").to_owned()
}

async fn assert_answer(response: Response<Body>, status: StatusCode, body: &str) {
    assert_eq!(response.status(), status);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(text(response).await, body);
}

async fn assert_rejected(response: Response<Body>) {
    assert_answer(response, StatusCode::FORBIDDEN, REJECTED).await;
}

fn fields(value: &Value) -> Vec<&str> {
    let object = value.as_object().expect("object");
    object.keys().map(String::as_str).collect()
}

async fn listed(fixture: &Fixture, cookie: &str) -> Vec<Uuid> {
    let response = fixture
        .send(Method::GET, PASSKEYS, Some(cookie), None)
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let body: Value = serde_json::from_str(&text(response).await).expect("json");
    assert_eq!(fields(&body), ["passkeys"]);
    let passkeys = body["passkeys"].as_array().expect("list");
    for passkey in passkeys {
        assert_eq!(fields(passkey), ["created_at", "id", "last_used_at"]);
    }
    let ids = passkeys.iter().map(|p| p["id"].as_str().expect("id"));
    ids.map(|id| id.parse().expect("uuid")).collect()
}

/// A1, A2, A5, A13 and A15.
#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn a_member_adds_and_removes_a_passkey() {
    let mut fixture = Fixture::new().await;
    let (member, a) = (fixture.member, fixture.a);
    let other = fixture.account("test-other").await;
    fixture.insert_passkey(other, FOREIGN).await;
    let cookie = fixture.sign_in(member, A).await;
    assert_eq!(listed(&fixture, &cookie).await, [a]);

    let creating = fixture.creating(&cookie, A).await;
    let user = &creating.response.options.public_key.user;
    assert_eq!(user.id.as_slice(), member.id.as_bytes());
    assert_eq!(user.name, member.username);
    assert_eq!(creating.excluded(), [A.to_vec()]);
    let response = fixture.post(PASSKEYS, &cookie, creating.body(B)).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let added: Value = serde_json::from_str(&text(response).await).expect("json");
    assert_eq!(fields(&added), ["created_at", "id", "last_used_at"]);
    let b: Uuid = added["id"].as_str().expect("id").parse().expect("uuid");
    assert_eq!(listed(&fixture, &cookie).await, [a, b]);

    let second = fixture.sign_in(member, B).await;
    let opened = fixture.open(&removal_verification(a), &cookie).await;
    assert_eq!(opened.allowed, [B.to_vec()]);
    let assertion = serde_json::to_value(opened.assertion(B).build()).expect("json");
    let response = fixture.post(&removal(a), &cookie, opened.body(B)).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(listed(&fixture, &cookie).await, [b]);
    let ended = fixture.send(Method::GET, PASSKEYS, Some(&second), None);
    assert_eq!(ended.await.status(), StatusCode::UNAUTHORIZED);

    let expected = [
        fixture.row("passkey_add", Some(b), None),
        fixture.row("passkey_remove", Some(a), None),
    ];
    assert_eq!(fixture.audits().await, expected);
    let audit: Vec<String> = sqlx::query_scalar("SELECT e::text FROM audit_events e")
        .fetch_all(&mut fixture.raw)
        .await
        .expect("audit");
    let log = String::from_utf8(logs().lock().expect("log lock").clone()).expect("utf-8");
    let member_id = member.id.to_string();
    for event in ["passkey_added", "passkey_removed"] {
        let found = |line: &str| line.contains(event) && line.contains(&member_id);
        assert!(log.lines().any(found), "{event}");
    }
    let secrets = [
        member.username,
        "synthetic-credential",
        assertion["rawId"].as_str().expect("rawId"),
        assertion["response"]["signature"].as_str().expect("sig"),
        &opened.challenge,
        &creating.challenge,
        cookie.split_once('=').expect("cookie").1,
    ];
    for secret in secrets {
        assert!(!audit.join("\n").contains(secret), "audit: {secret}");
        assert!(!log.contains(secret), "log: {secret}");
    }
    // The response names the member; every other value stays absent.
    let stored = stored_secrets(&mut fixture.raw).await;
    let mut absent = secrets[1..].to_vec();
    absent.extend(stored.iter().map(String::as_str));
    let (router, raw) = (&fixture.router, &mut fixture.raw);
    assert_not_in_audit_api(router, raw, "passkey_remove", &absent).await;
    fixture.drop_database().await;
}

/// Session token hashes and credential ids, as the database holds them.
async fn stored_secrets(raw: &mut PgConnection) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT encode(token_hash, 'hex') FROM sso_sessions UNION ALL \
         SELECT encode(credential_id, 'hex') FROM passkeys UNION ALL \
         SELECT credential->'cred'->>'cred_id' FROM passkeys",
    )
    .fetch_all(raw)
    .await
    .expect("secrets")
}

/// A3.
#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn a_verification_works_once_for_its_own_operation_and_session() {
    let mut fixture = Fixture::new().await;
    let (member, a) = (fixture.member, fixture.a);
    let b = fixture.insert_passkey(member, B).await;
    let c = fixture.insert_passkey(member, C).await;
    let cookie = fixture.sign_in(member, A).await;
    let other_session = fixture.sign_in(member, B).await;

    let sign_in = fixture.sign_in_options(member).await;
    let mut opened = fixture.open(VERIFICATION, &cookie).await;
    let challenge = std::mem::replace(&mut opened.challenge, sign_in.1);
    assert_rejected(fixture.post(OPTIONS, &cookie, opened.body(A)).await).await;
    let reverse = fixture.sign_in_options(member).await;
    let response = fixture.sign_in_finish(&(reverse.0, challenge), A).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let opened = fixture.open(VERIFICATION, &cookie).await;
    assert_rejected(fixture.post(&removal(b), &cookie, opened.body(A)).await).await;

    let opened = fixture.open(&removal_verification(b), &cookie).await;
    assert_rejected(fixture.post(&removal(c), &cookie, opened.body(A)).await).await;

    let opened = fixture.open(&removal_verification(b), &cookie).await;
    assert_rejected(fixture.post(OPTIONS, &cookie, opened.body(A)).await).await;

    let opened = fixture.open(&removal_verification(b), &cookie).await;
    let mut unverified = opened.assertion(A);
    unverified.flags = USER_PRESENT_ONLY;
    let body = verify_body(opened.ceremony_id, &unverified.build());
    assert_rejected(fixture.post(&removal(b), &cookie, body).await).await;
    // Spent by the refusal above.
    assert_rejected(fixture.post(&removal(b), &cookie, opened.body(A)).await).await;

    let mut missing = fixture.open(VERIFICATION, &cookie).await;
    missing.ceremony_id = Uuid::new_v4();
    assert_rejected(fixture.post(OPTIONS, &cookie, missing.body(A)).await).await;

    let opened = fixture.open(VERIFICATION, &cookie).await;
    let response = fixture.post(OPTIONS, &other_session, opened.body(A)).await;
    assert_rejected(response).await;
    let owner = fixture.post(OPTIONS, &cookie, opened.body(A)).await;
    assert_eq!(owner.status(), StatusCode::OK);

    assert_eq!(fixture.ids().await, [a, b, c]);
    let expected = [
        fixture.row("passkey_add", None, Some("passkey_invalid")),
        fixture.row("passkey_remove", Some(b), Some("purpose_mismatch")),
        fixture.row("passkey_remove", Some(c), Some("purpose_mismatch")),
        fixture.row("passkey_add", None, Some("purpose_mismatch")),
        fixture.row("passkey_remove", Some(b), Some("passkey_invalid")),
        fixture.row("passkey_remove", Some(b), Some("ceremony_missing")),
        fixture.row("passkey_add", None, Some("ceremony_missing")),
        fixture.row("passkey_add", None, Some("ceremony_missing")),
    ];
    assert_eq!(fixture.audits().await, expected);
    fixture.drop_database().await;
}

/// A4 and the refusals of A5.
#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn a_registration_needs_an_accepted_verification_and_a_new_credential() {
    let mut fixture = Fixture::new().await;
    let (member, a) = (fixture.member, fixture.a);
    let other = fixture.account("test-other").await;
    fixture.insert_passkey(other, FOREIGN).await;
    let cookie = fixture.sign_in(member, A).await;

    let opened = fixture.open(VERIFICATION, &cookie).await;
    for ceremony_id in [Uuid::new_v4(), opened.ceremony_id] {
        let mut forged = fixture.creating(&cookie, A).await;
        forged.response.ceremony_id = ceremony_id;
        assert_rejected(fixture.post(PASSKEYS, &cookie, forged.body(B)).await).await;
    }

    let accepted = fixture.post(OPTIONS, &cookie, opened.body(A)).await;
    assert_eq!(accepted.status(), StatusCode::OK);
    assert_rejected(fixture.post(OPTIONS, &cookie, opened.body(A)).await).await;

    let excluded = fixture.creating(&cookie, A).await;
    assert_rejected(fixture.post(PASSKEYS, &cookie, excluded.body(A)).await).await;
    assert_rejected(fixture.post(PASSKEYS, &cookie, excluded.body(B)).await).await;

    let taken = fixture.creating(&cookie, A).await;
    assert_rejected(fixture.post(PASSKEYS, &cookie, taken.body(FOREIGN)).await).await;

    assert_eq!(fixture.ids().await, [a]);
    let reasons = [
        "ceremony_missing",
        "ceremony_missing",
        "ceremony_missing",
        "registration_invalid",
        "ceremony_missing",
        "credential_in_use",
    ];
    let expected = reasons.map(|reason| fixture.row("passkey_add", None, Some(reason)));
    assert_eq!(fixture.audits().await, expected);
    fixture.drop_database().await;
}

/// A7.
#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn a_foreign_id_looks_like_a_random_one() {
    let mut fixture = Fixture::new().await;
    let (member, a) = (fixture.member, fixture.a);
    let b = fixture.insert_passkey(member, B).await;
    let other = fixture.account("test-other").await;
    let foreign = fixture.insert_passkey(other, FOREIGN).await;
    let cookie = fixture.sign_in(member, A).await;

    let targets = [foreign, Uuid::new_v4()];
    for target in targets {
        let path = removal_verification(target);
        let response = fixture.send(Method::POST, &path, Some(&cookie), None).await;
        assert_answer(response, StatusCode::NOT_FOUND, NOT_FOUND).await;
        let opened = fixture.open(&removal_verification(b), &cookie).await;
        let response = fixture
            .post(&removal(target), &cookie, opened.body(A))
            .await;
        assert_rejected(response).await;
    }

    assert_eq!(fixture.ids().await, [a, b]);
    let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM passkeys WHERE id = $1")
        .bind(foreign)
        .fetch_one(&mut fixture.raw)
        .await
        .expect("foreign");
    assert_eq!(kept, 1);
    let unknown = fixture.row("passkey_remove", None, Some("unknown_passkey"));
    let mismatch = fixture.row("passkey_remove", None, Some("purpose_mismatch"));
    let expected = [unknown.clone(), mismatch.clone(), unknown, mismatch];
    assert_eq!(fixture.audits().await, expected);
    let log = String::from_utf8(logs().lock().expect("log lock").clone()).expect("utf-8");
    assert!(log.contains(&member.id.to_string()));
    for target in targets {
        assert!(!log.contains(&target.to_string()));
    }
    fixture.drop_database().await;
}

/// A8, and a removal repeated after it already happened.
#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn the_last_passkey_stays() {
    let mut fixture = Fixture::new().await;
    let (member, a) = (fixture.member, fixture.a);
    let cookie = fixture.sign_in(member, A).await;
    let path = removal_verification(a);
    let response = fixture.send(Method::POST, &path, Some(&cookie), None).await;
    assert_answer(response, StatusCode::CONFLICT, LAST).await;

    let b = fixture.insert_passkey(member, B).await;
    let remove_a = fixture.open(&removal_verification(a), &cookie).await;
    let remove_b = fixture.open(&removal_verification(b), &cookie).await;
    let response = fixture.post(&removal(a), &cookie, remove_a.body(B)).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let response = fixture.post(&removal(b), &cookie, remove_b.body(A)).await;
    assert_answer(response, StatusCode::CONFLICT, LAST).await;
    assert_eq!(fixture.ids().await, [b]);

    let c = fixture.insert_passkey(member, C).await;
    let first = fixture.open(&removal_verification(b), &cookie).await;
    let again = fixture.open(&removal_verification(b), &cookie).await;
    let response = fixture.post(&removal(b), &cookie, first.body(C)).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let d = fixture
        .insert_passkey(member, b"synthetic-credential-d")
        .await;
    let response = fixture.post(&removal(b), &cookie, again.body(C)).await;
    assert_answer(response, StatusCode::NOT_FOUND, NOT_FOUND).await;
    assert_eq!(fixture.ids().await, [c, d]);

    let expected = [
        fixture.row("passkey_remove", Some(a), Some("last_passkey")),
        fixture.row("passkey_remove", Some(a), None),
        fixture.row("passkey_remove", Some(b), Some("last_passkey")),
        fixture.row("passkey_remove", Some(b), None),
        fixture.row("passkey_remove", None, Some("unknown_passkey")),
    ];
    assert_eq!(fixture.audits().await, expected);
    fixture.drop_database().await;
}

/// A11.
#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn a_removed_passkey_cannot_finish_an_opened_sign_in() {
    let mut fixture = Fixture::new().await;
    let (member, a) = (fixture.member, fixture.a);
    fixture.insert_passkey(member, B).await;
    let cookie = fixture.sign_in(member, B).await;
    let sign_in = fixture.sign_in_options(member).await;
    let opened = fixture.open(&removal_verification(a), &cookie).await;
    let response = fixture.post(&removal(a), &cookie, opened.body(B)).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);

    let sessions = count(&mut fixture.raw, "sso_sessions").await;
    let response = fixture.sign_in_finish(&sign_in, A).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(count(&mut fixture.raw, "sso_sessions").await, sessions);
    let reason: Option<String> = sqlx::query_scalar(
        "SELECT reason FROM audit_events WHERE operation = 'sign_in' ORDER BY id DESC LIMIT 1",
    )
    .fetch_one(&mut fixture.raw)
    .await
    .expect("sign-in audit");
    assert_eq!(reason.as_deref(), Some("passkey_removed"));
    fixture.drop_database().await;
}

const ADMIN_PASSKEY: &[u8] = b"synthetic-credential-admin";

async fn json_body(response: Response<Body>) -> Value {
    serde_json::from_str(&text(response).await).expect("json")
}

fn code_of(body: &Value) -> String {
    let code = body["activation"]["code"].as_str();
    code.expect("code").to_owned()
}

impl Fixture {
    /// An administrator signed in with a passkey, to recover others.
    async fn administrator(&mut self) -> String {
        let admin = self.account("test-admin").await;
        execute(
            &mut self.raw,
            "UPDATE accounts SET is_administrator = true WHERE username = 'test-admin'",
        )
        .await;
        self.insert_passkey(admin, ADMIN_PASSKEY).await;
        self.sign_in(admin, ADMIN_PASSKEY).await
    }

    /// A pending account created by the administrator, with its first code.
    async fn invite(&self, admin: &str, username: &'static str) -> (Account, String) {
        let body = json!({ "username": username });
        let response = self.post("/api/v1/accounts", admin, body).await;
        assert_eq!(response.status(), StatusCode::CREATED);
        let body = json_body(response).await;
        let id = body["account"]["id"].as_str().expect("id");
        let id = id.parse().expect("uuid");
        (Account { id, username }, code_of(&body))
    }

    /// The new code from recovery or reissue; `action` is the last path segment.
    async fn new_code(&self, admin: &str, id: Uuid, action: &str) -> String {
        let path = format!("/api/v1/accounts/{id}/{action}");
        let response = self.send(Method::POST, &path, Some(admin), None).await;
        assert_eq!(response.status(), StatusCode::OK, "{action}");
        code_of(&json_body(response).await)
    }

    async fn enrollment_options(&self, account: Account, code: &str) -> Response<Body> {
        let body = json!({ "username": account.username, "code": code });
        self.send(Method::POST, "/api/v1/enrollment/options", None, Some(body))
            .await
    }

    /// The ceremony id and its challenge.
    async fn enrolling(&self, account: Account, code: &str) -> (Uuid, String) {
        let response = self.enrollment_options(account, code).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = json_body(response).await;
        let id = body["ceremony_id"].as_str().expect("id");
        let challenge = body["options"]["publicKey"]["challenge"].as_str();
        (
            id.parse().expect("uuid"),
            challenge.expect("challenge").to_owned(),
        )
    }

    async fn enroll_finish(
        &self,
        (ceremony_id, challenge): &(Uuid, String),
        credential_id: &[u8],
        origin: &str,
    ) -> StatusCode {
        let credential = Attestation {
            challenge,
            origin,
            rp_id: RP_ID,
            flags: attestation::USER_PRESENT_AND_VERIFIED,
            credential_id,
        }
        .build();
        let body = json!({ "ceremony_id": ceremony_id, "credential": credential });
        let path = "/api/v1/enrollment/credential";
        let response = self.send(Method::POST, path, None, Some(body)).await;
        response.status()
    }

    async fn last_reason(&mut self) -> Option<String> {
        sqlx::query_scalar("SELECT reason FROM audit_events ORDER BY id DESC LIMIT 1")
            .fetch_one(&mut self.raw)
            .await
            .expect("audit")
    }

    async fn pending_without_passkeys(&mut self, account: Account) {
        let state: (String, i64) = sqlx::query_as(
            "SELECT status, (SELECT count(*) FROM passkeys WHERE account_id = a.id) \
             FROM accounts a WHERE id = $1",
        )
        .bind(account.id)
        .fetch_one(&mut self.raw)
        .await
        .expect("state");
        assert_eq!(state, ("pending".to_owned(), 0));
    }

    /// The finish of an opened sign-in is refused for `reason` and creates no session.
    async fn sign_in_refused(
        &mut self,
        ceremony: &(String, String),
        credential_id: &[u8],
        reason: &str,
    ) {
        let sessions = count(&mut self.raw, "sso_sessions").await;
        let response = self.sign_in_finish(ceremony, credential_id).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert_eq!(self.last_reason().await.as_deref(), Some(reason));
        assert_eq!(count(&mut self.raw, "sso_sessions").await, sessions);
    }
}

/// Every ceremony opened before a recovery is refused, while pending and after re-enrollment.
#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn ceremonies_opened_before_recovery_are_refused() {
    let mut fixture = Fixture::new().await;
    let admin = fixture.administrator().await;
    let (user, first) = fixture.invite(&admin, "test-lost").await;
    let enrolled = fixture.enrolling(user, &first).await;
    let stale_pending = fixture.enrolling(user, &first).await;
    let stale_active = fixture.enrolling(user, &first).await;
    let status = fixture.enroll_finish(&enrolled, A_NEW, ORIGIN).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let cookie = fixture.sign_in(user, A_NEW).await;

    let sign_in_pending = fixture.sign_in_options(user).await;
    let sign_in_active = fixture.sign_in_options(user).await;
    let verify_pending = fixture.open(VERIFICATION, &cookie).await;
    let verify_active = fixture.open(VERIFICATION, &cookie).await;
    let register_pending = fixture.creating(&cookie, A_NEW).await;
    let register_active = fixture.creating(&cookie, A_NEW).await;

    let code = fixture.new_code(&admin, user.id, "recover").await;

    fixture
        .sign_in_refused(&sign_in_pending, A_NEW, "not_active")
        .await;
    let status = fixture.enroll_finish(&stale_pending, C, ORIGIN).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(fixture.last_reason().await.as_deref(), Some("superseded"));
    let response = fixture
        .post(OPTIONS, &cookie, verify_pending.body(A_NEW))
        .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let response = fixture
        .post(PASSKEYS, &cookie, register_pending.body(C))
        .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    fixture.pending_without_passkeys(user).await;

    let ceremony = fixture.enrolling(user, &code).await;
    let status = fixture.enroll_finish(&ceremony, B, ORIGIN).await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    fixture
        .sign_in_refused(&sign_in_active, A_NEW, "passkey_removed")
        .await;
    let status = fixture.enroll_finish(&stale_active, C, ORIGIN).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(fixture.last_reason().await.as_deref(), Some("superseded"));
    let response = fixture
        .post(OPTIONS, &cookie, verify_active.body(A_NEW))
        .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let response = fixture
        .post(PASSKEYS, &cookie, register_active.body(C))
        .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    fixture.sign_in(user, B).await;
    fixture.drop_database().await;
}

/// A replacement that fails or expires restores nothing; a reissued code then works.
#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn a_failed_replacement_restores_nothing() {
    let mut fixture = Fixture::new().await;
    let admin = fixture.administrator().await;
    let member = fixture.member;
    let old_session = fixture.sign_in(member, A).await;
    let before_bad = fixture.sign_in_options(member).await;
    let before_expiry = fixture.sign_in_options(member).await;
    let code = fixture.new_code(&admin, member.id, "recover").await;

    let ceremony = fixture.enrolling(member, &code).await;
    let foreign = "https://sub.auth.kauth.test";
    let status = fixture.enroll_finish(&ceremony, B, foreign).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        fixture.last_reason().await.as_deref(),
        Some("passkey_invalid")
    );
    fixture.pending_without_passkeys(member).await;
    fixture.sign_in_refused(&before_bad, A, "not_active").await;

    execute(
        &mut fixture.raw,
        "UPDATE enrollment_codes SET issued_at = clock_timestamp() - interval '600 seconds' \
         WHERE consumed_at IS NULL",
    )
    .await;
    let refused = fixture.enrollment_options(member, &code).await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    assert_eq!(fixture.last_reason().await.as_deref(), Some("expired"));
    fixture.pending_without_passkeys(member).await;
    fixture
        .sign_in_refused(&before_expiry, A, "not_active")
        .await;

    let reissued = fixture.new_code(&admin, member.id, "activation-code").await;
    let ceremony = fixture.enrolling(member, &reissued).await;
    let status = fixture.enroll_finish(&ceremony, B, ORIGIN).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let response = fixture
        .send(Method::GET, PASSKEYS, Some(&old_session), None)
        .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    fixture.sign_in(member, B).await;

    let log = String::from_utf8(logs().lock().expect("log lock").clone()).expect("utf-8");
    let member_id = member.id.to_string();
    let found = |line: &str| line.contains("account_recovered") && line.contains(&member_id);
    assert!(log.lines().any(found));
    for code in [code, reissued] {
        assert!(!log.contains(&code) && !log.contains(&code.replace('-', "")));
    }
    fixture.drop_database().await;
}

/// A15 and A16: a regressed counter is audited, and an audit failure changes nothing.
#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn denials_stay_secret_and_changes_need_their_audit_row() {
    let mut fixture = Fixture::new().await;
    let (member, a) = (fixture.member, fixture.a);
    let b = fixture.insert_passkey(member, B).await;
    let cookie = fixture.sign_in(member, A).await;

    let mut challenges = Vec::new();
    for status in [StatusCode::OK, StatusCode::FORBIDDEN] {
        let opened = fixture.open(VERIFICATION, &cookie).await;
        let mut assertion = opened.assertion(A);
        assertion.counter = 5;
        let body = verify_body(opened.ceremony_id, &assertion.build());
        let response = fixture.post(OPTIONS, &cookie, body).await;
        assert_eq!(response.status(), status);
        challenges.push(opened.challenge);
    }
    let regressed = fixture.row("passkey_add", None, Some("counter_regressed"));
    assert_eq!(fixture.audits().await, [regressed]);
    let audit: Vec<String> = sqlx::query_scalar("SELECT e::text FROM audit_events e")
        .fetch_all(&mut fixture.raw)
        .await
        .expect("audit");
    let log = String::from_utf8(logs().lock().expect("log lock").clone()).expect("utf-8");
    assert!(log.contains("counter_regressed"));
    for secret in challenges
        .iter()
        .map(String::as_str)
        .chain([member.username])
    {
        assert!(!audit.join("\n").contains(secret), "audit: {secret}");
        assert!(!log.contains(secret), "log: {secret}");
    }

    let creating = fixture.creating(&cookie, B).await;
    let remove_a = fixture.open(&removal_verification(a), &cookie).await;
    let sessions = "SELECT count(*) FROM sso_sessions WHERE ended_at IS NULL";
    fixture.sign_in(member, B).await;
    execute(
        &mut fixture.raw,
        "ALTER TABLE audit_events ADD CONSTRAINT no_passkey \
         CHECK (operation NOT IN ('passkey_add', 'passkey_remove')) NOT VALID",
    )
    .await;
    let unavailable = r#"{"error":"unavailable"}"#;
    let response = fixture.post(&removal(a), &cookie, remove_a.body(B)).await;
    assert_answer(response, StatusCode::SERVICE_UNAVAILABLE, unavailable).await;
    let response = fixture.post(PASSKEYS, &cookie, creating.body(C)).await;
    assert_answer(response, StatusCode::SERVICE_UNAVAILABLE, unavailable).await;
    // A denial decided in the service stands even when its row cannot be written.
    assert_rejected(fixture.post(PASSKEYS, &cookie, creating.body(C)).await).await;

    assert_eq!(fixture.ids().await, [a, b]);
    let open: i64 = sqlx::query_scalar(sessions)
        .fetch_one(&mut fixture.raw)
        .await
        .expect("sessions");
    assert_eq!(open, 2);
    // Last, because it adds a session; the broken constraint does not stop reads.
    let stored = stored_secrets(&mut fixture.raw).await;
    let mut absent: Vec<&str> = stored.iter().map(String::as_str).collect();
    absent.extend(challenges.iter().map(String::as_str));
    absent.push(cookie.split_once('=').expect("cookie").1);
    let (router, raw) = (&fixture.router, &mut fixture.raw);
    assert_not_in_audit_api(router, raw, "passkey_add", &absent).await;
    fixture.drop_database().await;
}

/// A18, and the inputs refused before any ceremony is spent.
#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn access_input_and_outage() {
    let mut fixture = Fixture::new().await;
    let (member, a) = (fixture.member, fixture.a);
    fixture.insert_passkey(member, B).await;
    let cookie = fixture.sign_in(member, A).await;

    let (verify_a, remove_a) = (removal_verification(a), removal(a));
    for (method, path) in [
        (Method::GET, PASSKEYS),
        (Method::POST, PASSKEYS),
        (Method::POST, VERIFICATION),
        (Method::POST, OPTIONS),
        (Method::POST, verify_a.as_str()),
        (Method::POST, remove_a.as_str()),
    ] {
        let response = fixture.send(method, path, None, None).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{path}");
    }

    let page = fixture
        .send(Method::GET, "/passkeys", Some(&cookie), None)
        .await;
    assert_answer(page, StatusCode::OK, "synthetic passkeys").await;

    let opened = fixture.open(&verify_a, &cookie).await;
    let mut extra = opened.body(B);
    extra["canary"] = json!(1);
    let query = format!("{remove_a}?canary=1");
    let invalid = r#"{"error":"invalid_request"}"#;
    for (path, body) in [
        ("/api/v1/passkeys?canary=1", opened.body(B)),
        ("/api/v1/passkeys/x/removal", opened.body(B)),
        (query.as_str(), opened.body(B)),
        (remove_a.as_str(), extra),
        (OPTIONS, json!({ "ceremony_id": "canary" })),
    ] {
        let response = fixture.post(path, &cookie, body).await;
        assert_answer(response, StatusCode::BAD_REQUEST, invalid).await;
    }
    for path in [
        "/api/v1/passkeys/x/verification",
        "/api/v1/passkeys/verification?x=1",
    ] {
        let response = fixture.send(Method::POST, path, Some(&cookie), None).await;
        assert_answer(response, StatusCode::BAD_REQUEST, invalid).await;
    }
    assert!(fixture.audits().await.is_empty());

    let (forward, url) = forwarder().await;
    let redis = redis_store(&url).await;
    fixture.router = router(fixture.store.clone(), redis, &web_dir());
    forward.abort();
    let _ = forward.await;
    assert_eq!(listed(&fixture, &cookie).await.len(), 2);
    let unavailable = r#"{"error":"unavailable"}"#;
    for (path, body) in [
        (VERIFICATION, None),
        (verify_a.as_str(), None),
        (remove_a.as_str(), Some(opened.body(B))),
    ] {
        let response = fixture.send(Method::POST, path, Some(&cookie), body).await;
        assert_answer(response, StatusCode::SERVICE_UNAVAILABLE, unavailable).await;
    }
    assert_eq!(fixture.ids().await.len(), 2);
    assert!(fixture.redis.ping().await.is_ok());
    fixture.drop_database().await;
}
