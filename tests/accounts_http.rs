mod common;

use std::collections::BTreeSet;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, Response, StatusCode, header};
use common::attestation::{Attestation, USER_PRESENT_AND_VERIFIED};
use common::contract::{Call, DOCUMENT, Exercised, JSON, conforms, documented, read};
use common::http::{
    ORIGIN, RP_ID, assert_not_in_audit_api, post, redis_store, redis_url, router, router_for, text,
};
use common::{TestDatabase, audit_rows, captured_log, revoke_audit_rows};
use kauth::domain::{BrowserToken, EnrollmentCode, TokenPurpose, Username};
use kauth::storage::SharedDependencies;
use serde_json::{Value, json};
use sqlx::PgConnection;
use tower::ServiceExt;
use uuid::Uuid;

const ACCOUNTS: &str = "/api/v1/accounts";
const REISSUE: &str = "/api/v1/accounts/{account_id}/activation-code";
const ACCOUNT: &str = "/api/v1/accounts/{account_id}";
const DISABLE: &str = "/api/v1/accounts/{account_id}/disable";
const RECOVER: &str = "/api/v1/accounts/{account_id}/recover";
const REACTIVATE: &str = "/api/v1/accounts/{account_id}/reactivate";
const GROUPS: &str = "/api/v1/accounts/{account_id}/groups";
const ADMINISTRATOR: &str = "/api/v1/accounts/{account_id}/administrator";
const EMAIL: &str = "/api/v1/accounts/{account_id}/email";
const SESSIONS: &str = "/api/v1/accounts/{account_id}/sessions";
const SESSION: &str = "/api/v1/accounts/{account_id}/sessions/{session_id}";

fn activation_code_uri(id: Uuid) -> String {
    REISSUE.replace("{account_id}", &id.to_string())
}

/// The account requests; each builds one that would succeed.
impl Call {
    fn list(cookie: &str) -> Self {
        Self::new(Method::GET, ACCOUNTS, ACCOUNTS.to_owned(), cookie)
    }

    fn create(cookie: &str, username: &str) -> Self {
        let call = Self::new(Method::POST, ACCOUNTS, ACCOUNTS.to_owned(), cookie);
        call.body(&json!({ "username": username }).to_string())
    }

    fn reissue(cookie: &str, id: Uuid) -> Self {
        Self::new(Method::POST, REISSUE, activation_code_uri(id), cookie)
    }

    fn rename(cookie: &str, id: Uuid, username: &str) -> Self {
        let uri = ACCOUNT.replace("{account_id}", &id.to_string());
        let call = Self::new(Method::PATCH, ACCOUNT, uri, cookie);
        call.body(&json!({ "username": username }).to_string())
    }

    fn disable(cookie: &str, id: Uuid) -> Self {
        let uri = DISABLE.replace("{account_id}", &id.to_string());
        Self::new(Method::POST, DISABLE, uri, cookie)
    }

    fn recover(cookie: &str, id: Uuid) -> Self {
        let uri = RECOVER.replace("{account_id}", &id.to_string());
        Self::new(Method::POST, RECOVER, uri, cookie)
    }

    fn reactivate(cookie: &str, id: Uuid) -> Self {
        let uri = REACTIVATE.replace("{account_id}", &id.to_string());
        Self::new(Method::POST, REACTIVATE, uri, cookie)
    }

    fn groups(cookie: &str, id: Uuid) -> Self {
        let uri = GROUPS.replace("{account_id}", &id.to_string());
        Self::new(Method::GET, GROUPS, uri, cookie)
    }

    /// `PUT` gives the role and `DELETE` removes it.
    fn role(method: Method, cookie: &str, id: Uuid) -> Self {
        let uri = ADMINISTRATOR.replace("{account_id}", &id.to_string());
        Self::new(method, ADMINISTRATOR, uri, cookie)
    }

    fn email(cookie: &str, id: Uuid, email: &str) -> Self {
        let uri = EMAIL.replace("{account_id}", &id.to_string());
        let call = Self::new(Method::PUT, EMAIL, uri, cookie);
        call.body(&json!({ "email": email }).to_string())
    }

    fn remove_email(cookie: &str, id: Uuid) -> Self {
        let uri = EMAIL.replace("{account_id}", &id.to_string());
        Self::new(Method::DELETE, EMAIL, uri, cookie)
    }

    fn sessions(cookie: &str, id: Uuid) -> Self {
        let uri = SESSIONS.replace("{account_id}", &id.to_string());
        Self::new(Method::GET, SESSIONS, uri, cookie)
    }

    fn revoke(cookie: &str, id: Uuid, session: Uuid) -> Self {
        let uri = SESSION
            .replace("{account_id}", &id.to_string())
            .replace("{session_id}", &session.to_string());
        Self::new(Method::DELETE, SESSION, uri, cookie)
    }
}

struct Fixture {
    database: TestDatabase,
    raw: PgConnection,
    router: Router,
    admin_id: Uuid,
    admin: String,
}

struct Ceremony {
    id: Uuid,
    challenge: String,
}

impl Ceremony {
    fn finish_body(&self, credential_id: &str) -> Value {
        let attestation = Attestation {
            challenge: &self.challenge,
            origin: ORIGIN,
            rp_id: RP_ID,
            flags: USER_PRESENT_AND_VERIFIED,
            credential_id: credential_id.as_bytes(),
        };
        json!({ "ceremony_id": self.id, "credential": attestation.build() })
    }
}

impl Fixture {
    async fn new() -> Self {
        let database = TestDatabase::create().await;
        let store = database.store().await;
        store.migrate().await.expect("migrate");
        let raw = database.raw().await;
        let redis = redis_store(&redis_url()).await;
        let mut fixture = Self {
            router: router(store, redis, &std::env::temp_dir()),
            database,
            raw,
            admin_id: Uuid::nil(),
            admin: String::new(),
        };
        fixture.admin_id = fixture.account("test-admin", "active", true).await;
        fixture.admin = fixture.session(fixture.admin_id).await;
        fixture
    }

    async fn drop_database(self) {
        drop((self.router, self.raw));
        self.database.drop_database().await;
    }

    /// An `active` account has been activated; `retired` is pending but was activated before.
    async fn account(&mut self, username: &str, status: &str, administrator: bool) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO accounts (username, status, is_administrator, activated_at) VALUES \
             ($1, CASE WHEN $2 = 'retired' THEN 'pending' ELSE $2 END, $3, \
             CASE WHEN $2 <> 'pending' THEN now() END) RETURNING id",
        )
        .bind(username)
        .bind(status)
        .bind(administrator)
        .fetch_one(&mut self.raw)
        .await
        .expect("account")
    }

    async fn session(&mut self, account_id: Uuid) -> String {
        let token = BrowserToken::generate().expect("token");
        sqlx::query("INSERT INTO sso_sessions (account_id, token_hash) VALUES ($1, $2)")
            .bind(account_id)
            .bind(&token.hash(TokenPurpose::Session)[..])
            .execute(&mut self.raw)
            .await
            .expect("session");
        format!("__Host-kauth_session={}", token.expose())
    }

    async fn member(&mut self) -> String {
        let id = self.account("test-member", "active", false).await;
        self.session(id).await
    }

    async fn call(&self, call: &Call) -> (StatusCode, Value) {
        read(call.send(&self.router).await).await
    }

    async fn create(&self, username: &str) -> (Uuid, String) {
        let (status, body) = self.call(&Call::create(&self.admin, username)).await;
        assert_eq!(status, StatusCode::CREATED);
        let id = body["account"]["id"].as_str().expect("id");
        (id.parse().expect("uuid"), code_of(&body))
    }

    async fn reissue(&self, id: Uuid) -> String {
        let (status, body) = self.call(&Call::reissue(&self.admin, id)).await;
        assert_eq!(status, StatusCode::OK);
        code_of(&body)
    }

    async fn options(&self, username: &str, code: &str) -> Response<Body> {
        let body = json!({ "username": username, "code": code });
        post(&self.router, "/api/v1/enrollment/options", &body).await
    }

    async fn begin(&self, username: &str, code: &str) -> Ceremony {
        let response = self.options(username, code).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body: Value = serde_json::from_str(&text(response).await).expect("json");
        let challenge = body["options"]["publicKey"]["challenge"].as_str();
        Ceremony {
            id: body["ceremony_id"]
                .as_str()
                .expect("id")
                .parse()
                .expect("uuid"),
            challenge: challenge.expect("challenge").to_owned(),
        }
    }

    async fn finish(&self, ceremony: &Ceremony, credential_id: &str) -> StatusCode {
        let body = ceremony.finish_body(credential_id);
        let path = "/api/v1/enrollment/credential";
        post(&self.router, path, &body).await.status()
    }

    async fn status_of(&mut self, id: Uuid) -> String {
        sqlx::query_scalar("SELECT status FROM accounts WHERE id = $1")
            .bind(id)
            .fetch_one(&mut self.raw)
            .await
            .expect("status")
    }

    async fn last_denial(&mut self) -> Option<String> {
        let rows = audit_rows(&mut self.raw).await;
        rows.into_iter().rev().find_map(|row| row.4)
    }

    async fn rows(&mut self, table: &'static str) -> Vec<String> {
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT (to_jsonb(t) - 'last_used_at')::text FROM {table} t ORDER BY 1"
        )))
        .fetch_all(&mut self.raw)
        .await
        .expect("rows")
    }

    async fn snapshot(&mut self) -> [Vec<String>; 5] {
        [
            self.rows("accounts").await,
            self.rows("enrollment_codes").await,
            self.rows("audit_events").await,
            self.rows("sso_sessions").await,
            self.rows("passkeys").await,
        ]
    }
}

fn code_of(body: &Value) -> String {
    body["activation"]["code"]
        .as_str()
        .expect("code")
        .to_owned()
}

/// Every denial of contract section 4, one named case each.
fn denials(
    admin: &str,
    member: &str,
    pending: Uuid,
) -> Vec<(&'static str, Call, u16, &'static str)> {
    let list = || Call::list(admin);
    let create = || Call::create(admin, "test-other");
    let reissue = || Call::reissue(admin, pending);
    let query = |call: Call| {
        let uri = format!("{}?canary=1", call.uri);
        call.uri(&uri)
    };
    let foreign = Some("https://sub.auth.kauth.test");
    let bad_id = "/api/v1/accounts/canary/activation-code";
    let extra = r#"{"username":"test-other","is_administrator":true}"#;
    let invalid = "invalid_request";
    let unauthenticated = "unauthenticated";
    vec![
        ("list query", query(list()), 400, invalid),
        ("create query", query(create()), 400, invalid),
        ("reissue query", query(reissue()), 400, invalid),
        ("malformed JSON", create().body("{"), 400, invalid),
        (
            "content type",
            create().content_type("text/plain"),
            400,
            invalid,
        ),
        ("missing field", create().body("{}"), 400, invalid),
        ("extra field", create().body(extra), 400, invalid),
        ("bad username", Call::create(admin, "a b"), 400, invalid),
        ("bad id", reissue().uri(bad_id), 400, invalid),
        ("list anonymous", list().anonymous(), 401, unauthenticated),
        (
            "create anonymous",
            create().anonymous(),
            401,
            unauthenticated,
        ),
        (
            "reissue anonymous",
            reissue().anonymous(),
            401,
            unauthenticated,
        ),
        ("list by member", Call::list(member), 403, "forbidden"),
        (
            "create by member",
            Call::create(member, "test-other"),
            403,
            "forbidden",
        ),
        (
            "reissue by member",
            Call::reissue(member, pending),
            403,
            "forbidden",
        ),
        (
            "create without origin",
            create().origin(None),
            403,
            "forbidden",
        ),
        (
            "create foreign origin",
            create().origin(foreign),
            403,
            "forbidden",
        ),
        (
            "reissue without origin",
            reissue().origin(None),
            403,
            "forbidden",
        ),
        (
            "reissue foreign origin",
            reissue().origin(foreign),
            403,
            "forbidden",
        ),
    ]
}

/// The same for rename and disable.
fn change_denials(
    admin: &str,
    member: &str,
    target: Uuid,
) -> Vec<(&'static str, Call, u16, &'static str)> {
    let rename = || Call::rename(admin, target, "test-other");
    let disable = || Call::disable(admin, target);
    let query = |call: Call| {
        let uri = format!("{}?canary=1", call.uri);
        call.uri(&uri)
    };
    let foreign = Some("https://sub.auth.kauth.test");
    let extra = r#"{"username":"test-other","is_administrator":true}"#;
    let bad_name = Call::rename(admin, target, "a b");
    let text = rename().content_type("text/plain");
    let bad_rename = rename().uri("/api/v1/accounts/canary");
    let bad_disable = disable().uri("/api/v1/accounts/canary/disable");
    let mut cases = vec![
        ("rename query", query(rename()), 400, "invalid_request"),
        ("disable query", query(disable()), 400, "invalid_request"),
        ("rename JSON", rename().body("{"), 400, "invalid_request"),
        ("rename content type", text, 400, "invalid_request"),
        (
            "rename no field",
            rename().body("{}"),
            400,
            "invalid_request",
        ),
        ("rename extra", rename().body(extra), 400, "invalid_request"),
        ("rename bad username", bad_name, 400, "invalid_request"),
        ("rename bad id", bad_rename, 400, "invalid_request"),
        ("disable bad id", bad_disable, 400, "invalid_request"),
    ];
    for call in [rename(), disable()] {
        cases.push((
            "anonymous",
            call.clone().anonymous(),
            401,
            "unauthenticated",
        ));
        cases.push(("no origin", call.clone().origin(None), 403, "forbidden"));
        cases.push(("foreign origin", call.origin(foreign), 403, "forbidden"));
    }
    let by_member = Call::rename(member, target, "test-other");
    cases.push(("rename by member", by_member, 403, "forbidden"));
    let by_member = Call::disable(member, target);
    cases.push(("disable by member", by_member, 403, "forbidden"));
    cases
}

/// The same for the email.
fn email_denials(
    admin: &str,
    member: &str,
    target: Uuid,
) -> Vec<(&'static str, Call, u16, &'static str)> {
    let address = "test-other@example.com";
    let set = || Call::email(admin, target, address);
    let remove = || Call::remove_email(admin, target);
    let query = |call: Call| {
        let uri = format!("{}?canary=1", call.uri);
        call.uri(&uri)
    };
    let bad_id = "/api/v1/accounts/canary/email";
    let extra = r#"{"email":"test-other@example.com","is_administrator":true}"#;
    let mut cases = vec![
        ("email query", query(set()), 400, "invalid_request"),
        ("remove query", query(remove()), 400, "invalid_request"),
        ("email JSON", set().body("{"), 400, "invalid_request"),
        (
            "email content type",
            set().content_type("text/plain"),
            400,
            "invalid_request",
        ),
        ("email no field", set().body("{}"), 400, "invalid_request"),
        (
            "email null",
            set().body(r#"{"email":null}"#),
            400,
            "invalid_request",
        ),
        ("email extra", set().body(extra), 400, "invalid_request"),
        (
            "bad email",
            Call::email(admin, target, "a@b"),
            400,
            "invalid_request",
        ),
        ("email bad id", set().uri(bad_id), 400, "invalid_request"),
        (
            "remove bad id",
            remove().uri(bad_id),
            400,
            "invalid_request",
        ),
    ];
    for call in [set(), remove()] {
        cases.push((
            "anonymous",
            call.clone().anonymous(),
            401,
            "unauthenticated",
        ));
        cases.push(("no origin", call.clone().origin(None), 403, "forbidden"));
        let foreign = Some("https://sub.auth.kauth.test");
        cases.push(("foreign origin", call.origin(foreign), 403, "forbidden"));
    }
    let by_member = Call::email(member, target, address);
    cases.push(("email by member", by_member, 403, "forbidden"));
    let by_member = Call::remove_email(member, target);
    cases.push(("remove by member", by_member, 403, "forbidden"));
    cases
}

/// The same for recovery.
fn recovery_denials(
    admin: &str,
    member: &str,
    target: Uuid,
) -> Vec<(&'static str, Call, u16, &'static str)> {
    let recover = || Call::recover(admin, target);
    let query = format!("{}?canary=1", recover().uri);
    let bad_id = recover().uri("/api/v1/accounts/canary/recover");
    let foreign = recover().origin(Some("https://sub.auth.kauth.test"));
    vec![
        (
            "recover query",
            recover().uri(&query),
            400,
            "invalid_request",
        ),
        ("recover bad id", bad_id, 400, "invalid_request"),
        (
            "recover anonymous",
            recover().anonymous(),
            401,
            "unauthenticated",
        ),
        (
            "recover by member",
            Call::recover(member, target),
            403,
            "forbidden",
        ),
        (
            "recover without origin",
            recover().origin(None),
            403,
            "forbidden",
        ),
        ("recover foreign origin", foreign, 403, "forbidden"),
    ]
}

/// The same for reactivation and the groups of an account, which needs no origin.
fn reactivation_denials(
    admin: &str,
    member: &str,
    target: Uuid,
) -> Vec<(&'static str, Call, u16, &'static str)> {
    let reactivate = || Call::reactivate(admin, target);
    let groups = || Call::groups(admin, target);
    let query = |call: Call| {
        let uri = format!("{}?canary=1", call.uri);
        call.uri(&uri)
    };
    let foreign = Some("https://sub.auth.kauth.test");
    let bad_id = reactivate().uri("/api/v1/accounts/canary/reactivate");
    let bad_groups = groups().uri("/api/v1/accounts/canary/groups");
    let by_member = Call::reactivate(member, target);
    let groups_by_member = Call::groups(member, target);
    let invalid = "invalid_request";
    let anonymous = "unauthenticated";
    vec![
        ("reactivate query", query(reactivate()), 400, invalid),
        ("reactivate bad id", bad_id, 400, invalid),
        (
            "reactivate anonymous",
            reactivate().anonymous(),
            401,
            anonymous,
        ),
        ("reactivate by member", by_member, 403, "forbidden"),
        (
            "reactivate no origin",
            reactivate().origin(None),
            403,
            "forbidden",
        ),
        (
            "reactivate foreign",
            reactivate().origin(foreign),
            403,
            "forbidden",
        ),
        ("groups query", query(groups()), 400, invalid),
        ("groups bad id", bad_groups, 400, invalid),
        ("groups anonymous", groups().anonymous(), 401, anonymous),
        ("groups by member", groups_by_member, 403, "forbidden"),
    ]
}

/// The same for giving and removing the administrator role.
fn role_denials(
    admin: &str,
    member: &str,
    target: Uuid,
) -> Vec<(&'static str, Call, u16, &'static str)> {
    let mut cases = Vec::new();
    for method in [Method::PUT, Method::DELETE] {
        let role = || Call::role(method.clone(), admin, target);
        let query = format!("{}?canary=1", role().uri);
        let bad_id = role().uri("/api/v1/accounts/canary/administrator");
        let foreign = role().origin(Some("https://sub.auth.kauth.test"));
        let by_member = Call::role(method.clone(), member, target);
        cases.extend([
            ("role query", role().uri(&query), 400, "invalid_request"),
            ("role bad id", bad_id, 400, "invalid_request"),
            ("role anonymous", role().anonymous(), 401, "unauthenticated"),
            ("role by member", by_member, 403, "forbidden"),
            ("role without origin", role().origin(None), 403, "forbidden"),
            ("role foreign origin", foreign, 403, "forbidden"),
        ]);
    }
    cases
}

/// The same for the session list and revocation.
fn session_denials(
    admin: &str,
    member: &str,
    account: Uuid,
    session: Uuid,
) -> Vec<(&'static str, Call, u16, &'static str)> {
    let list = || Call::sessions(admin, account);
    let revoke = || Call::revoke(admin, account, session);
    let query = |call: Call| {
        let uri = format!("{}?canary=1", call.uri);
        call.uri(&uri)
    };
    let invalid = "invalid_request";
    let bad_list = list().uri("/api/v1/accounts/canary/sessions");
    let bad_account = revoke().uri(&format!("/api/v1/accounts/canary/sessions/{session}"));
    let bad_session = revoke().uri(&format!("/api/v1/accounts/{account}/sessions/canary"));
    let foreign = revoke().origin(Some("https://sub.auth.kauth.test"));
    let by_member = Call::revoke(member, account, session);
    vec![
        ("sessions query", query(list()), 400, invalid),
        ("revoke query", query(revoke()), 400, invalid),
        ("sessions bad id", bad_list, 400, invalid),
        ("revoke bad account", bad_account, 400, invalid),
        ("revoke bad session", bad_session, 400, invalid),
        (
            "sessions anonymous",
            list().anonymous(),
            401,
            "unauthenticated",
        ),
        (
            "revoke anonymous",
            revoke().anonymous(),
            401,
            "unauthenticated",
        ),
        (
            "sessions by member",
            Call::sessions(member, account),
            403,
            "forbidden",
        ),
        ("revoke by member", by_member, 403, "forbidden"),
        (
            "revoke without origin",
            revoke().origin(None),
            403,
            "forbidden",
        ),
        ("revoke foreign origin", foreign, 403, "forbidden"),
        (
            "sessions unknown",
            Call::sessions(admin, Uuid::nil()),
            404,
            "not_found",
        ),
        (
            "revoke unknown account",
            Call::revoke(admin, Uuid::nil(), session),
            404,
            "not_found",
        ),
    ]
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn every_documented_response_is_exercised_and_matches() {
    let mut fixture = Fixture::new().await;
    let member = fixture.member().await;
    let retired = fixture.account("test-retired", "retired", false).await;
    let admin = fixture.admin.clone();
    let router = fixture.router.clone();
    let mut seen = Exercised::new();

    let call = Call::create(&admin, "  Test-Pending ");
    let created = conforms(
        &router,
        &mut seen,
        "create",
        call,
        StatusCode::CREATED,
        None,
    )
    .await;
    let account = &created["account"];
    let username = account["username"].as_str().expect("username");
    assert_eq!(username, "test-pending");
    let parsed = Username::parse(username).expect("pattern");
    assert_eq!(parsed.as_str(), username);
    let pending: Uuid = account["id"].as_str().expect("id").parse().expect("uuid");
    let code = code_of(&created);
    assert_eq!(EnrollmentCode::parse(&code).expect("code").expose(), code);
    assert_eq!(created["activation"]["expires_in_seconds"], 600);

    let call = Call::list(&admin);
    let listed = conforms(&router, &mut seen, "list", call, StatusCode::OK, None).await;
    assert_eq!(listed["accounts"].as_array().expect("accounts").len(), 4);
    let call = Call::reissue(&admin, pending);
    conforms(&router, &mut seen, "reissue", call, StatusCode::OK, None).await;

    let conflict = StatusCode::CONFLICT;
    for (name, call, status, error) in [
        (
            "duplicate",
            Call::create(&admin, "TEST-pending"),
            conflict,
            "username_taken",
        ),
        (
            "unknown",
            Call::reissue(&admin, Uuid::nil()),
            StatusCode::NOT_FOUND,
            "not_found",
        ),
        (
            "active",
            Call::reissue(&admin, fixture.admin_id),
            conflict,
            "account_not_pending",
        ),
        (
            "recover unknown",
            Call::recover(&admin, Uuid::nil()),
            StatusCode::NOT_FOUND,
            "not_found",
        ),
        (
            "recover self",
            Call::recover(&admin, fixture.admin_id),
            conflict,
            "account_not_recoverable",
        ),
        (
            "recover pending",
            Call::recover(&admin, retired),
            conflict,
            "account_not_recoverable",
        ),
    ] {
        conforms(&router, &mut seen, name, call, status, Some(error)).await;
    }

    let ok = StatusCode::OK;
    let call = Call::reissue(&admin, retired);
    conforms(&router, &mut seen, "reissue in recovery", call, ok, None).await;
    let lost = fixture.account("test-lost", "active", false).await;
    let call = Call::recover(&admin, lost).body("canary");
    let recovered = conforms(&router, &mut seen, "recover", call, ok, None).await;
    assert_eq!(recovered["account"]["id"], lost.to_string());
    assert_eq!(recovered["account"]["status"], "pending");
    let code = code_of(&recovered);
    assert_eq!(EnrollmentCode::parse(&code).expect("code").expose(), code);
    assert_eq!(recovered["activation"]["expires_in_seconds"], 600);
    let call = Call::rename(&admin, retired, "  Test-Renamed ");
    let renamed = conforms(&router, &mut seen, "rename", call, ok, None).await;
    assert_eq!(renamed["id"], retired.to_string());
    assert_eq!(renamed["username"], "test-renamed");
    let call = Call::disable(&admin, retired).body("canary");
    let disabled = conforms(&router, &mut seen, "disable", call, ok, None).await;
    assert_eq!(disabled["status"], "disabled");
    let call = Call::list(&admin);
    conforms(&router, &mut seen, "list disabled", call, ok, None).await;

    let call = Call::groups(&admin, retired);
    let listed = conforms(&router, &mut seen, "groups", call, ok, None).await;
    assert_eq!(listed, json!({ "groups": [] }));
    let call = Call::reactivate(&admin, retired).body("canary");
    let returned = conforms(&router, &mut seen, "reactivate", call, ok, None).await;
    assert_eq!(returned["status"], "pending");
    for call in [
        Call::reactivate(&admin, Uuid::nil()),
        Call::groups(&admin, Uuid::nil()),
    ] {
        let missing = StatusCode::NOT_FOUND;
        let error = Some("not_found");
        conforms(&router, &mut seen, "no account", call, missing, error).await;
    }
    let call = Call::disable(&admin, retired);
    conforms(&router, &mut seen, "disable again", call, ok, None).await;

    let missing = StatusCode::NOT_FOUND;
    for (name, call, status, error) in [
        (
            "taken",
            Call::rename(&admin, retired, "test-pending"),
            conflict,
            "username_taken",
        ),
        (
            "rename unknown",
            Call::rename(&admin, Uuid::nil(), "test-other"),
            missing,
            "not_found",
        ),
        (
            "disable unknown",
            Call::disable(&admin, Uuid::nil()),
            missing,
            "not_found",
        ),
        (
            "disable self",
            Call::disable(&admin, fixture.admin_id),
            conflict,
            "cannot_disable_self",
        ),
        (
            "disabled",
            Call::reissue(&admin, retired),
            conflict,
            "account_not_pending",
        ),
    ] {
        conforms(&router, &mut seen, name, call, status, Some(error)).await;
    }
    let promoted = fixture.account("test-promoted", "active", false).await;
    let theirs = fixture.session(promoted).await;
    for (method, administrator, allowed) in [
        (Method::PUT, true, ok),
        (Method::DELETE, false, StatusCode::FORBIDDEN),
    ] {
        for (name, target, status, error) in [
            ("role unknown", Uuid::nil(), missing, "not_found"),
            ("role disabled", retired, conflict, "account_not_active"),
        ] {
            let call = Call::role(method.clone(), &admin, target);
            conforms(&router, &mut seen, name, call, status, Some(error)).await;
        }
        let call = Call::role(method, &admin, promoted).body("canary");
        let changed = conforms(&router, &mut seen, "role", call, ok, None).await;
        assert_eq!(changed["is_administrator"], administrator);
        // The open session has the new role at once.
        assert_eq!(fixture.call(&Call::list(&theirs)).await.0, allowed);
    }
    let call = Call::role(Method::DELETE, &admin, fixture.admin_id);
    let own = Some("cannot_remove_own_role");
    conforms(&router, &mut seen, "own role", call, conflict, own).await;
    sqlx::query("UPDATE administrator_bootstrap SET account_id = $1, initialized_at = now()")
        .bind(promoted)
        .execute(&mut fixture.raw)
        .await
        .expect("initial administrator");
    let call = Call::role(Method::PUT, &admin, promoted);
    conforms(&router, &mut seen, "role again", call, ok, None).await;
    for call in [
        Call::role(Method::DELETE, &admin, promoted),
        Call::disable(&admin, promoted),
    ] {
        let kept = Some("initial_administrator_protected");
        conforms(&router, &mut seen, "initial", call, conflict, kept).await;
    }

    let call = Call::email(&admin, promoted, "  Test@Example.com ");
    let changed = conforms(&router, &mut seen, "email", call, ok, None).await;
    assert_eq!(changed["email"], "test@example.com");
    for (name, call, status, error) in [
        (
            "email taken",
            Call::email(&admin, pending, "TEST@example.com"),
            conflict,
            "email_taken",
        ),
        (
            "email unknown",
            Call::email(&admin, Uuid::nil(), "test-other@example.com"),
            missing,
            "not_found",
        ),
        (
            "remove unknown",
            Call::remove_email(&admin, Uuid::nil()),
            missing,
            "not_found",
        ),
    ] {
        conforms(&router, &mut seen, name, call, status, Some(error)).await;
    }
    for name in ["remove email", "remove again"] {
        let call = Call::remove_email(&admin, promoted).body("canary");
        let removed = conforms(&router, &mut seen, name, call, ok, None).await;
        assert_eq!(removed["email"], Value::Null);
    }

    let call = Call::sessions(&admin, fixture.admin_id);
    let listed = conforms(&router, &mut seen, "sessions", call, ok, None).await;
    let own = listed["sessions"][0]["id"].as_str().expect("id");
    let own: Uuid = own.parse().expect("uuid");
    let other = fixture.session(fixture.admin_id).await;
    let call = Call::sessions(&other, fixture.admin_id);
    let listed = conforms(&router, &mut seen, "second", call, ok, None).await;
    let second = listed["sessions"][0]["id"].as_str().expect("id");
    let second: Uuid = second.parse().expect("uuid");
    assert_ne!(own, second);
    assert_eq!(listed["sessions"][0]["current"], true);
    assert_eq!(listed["sessions"][1]["current"], false);
    let no_content = StatusCode::NO_CONTENT;
    let call = Call::revoke(&admin, fixture.admin_id, second);
    conforms(&router, &mut seen, "revoke", call, no_content, None).await;
    let call = Call::revoke(&admin, fixture.admin_id, second);
    let gone = Some("not_found");
    conforms(&router, &mut seen, "revoke again", call, missing, gone).await;

    let mut refused = denials(&admin, &member, pending);
    refused.extend(change_denials(&admin, &member, pending));
    refused.extend(session_denials(&admin, &member, fixture.admin_id, own));
    refused.extend(recovery_denials(&admin, &member, pending));
    refused.extend(role_denials(&admin, &member, pending));
    refused.extend(email_denials(&admin, &member, pending));
    refused.extend(reactivation_denials(&admin, &member, pending));
    for (name, call, status, error) in refused {
        let status = StatusCode::from_u16(status).expect("status");
        conforms(&router, &mut seen, name, call, status, Some(error)).await;
    }

    let down = router_for(SharedDependencies::default(), ORIGIN, &std::env::temp_dir());
    for call in [
        Call::list(&admin),
        Call::create(&admin, "test-other"),
        Call::reissue(&admin, pending),
        Call::rename(&admin, pending, "test-other"),
        Call::disable(&admin, pending),
        Call::recover(&admin, pending),
        Call::role(Method::PUT, &admin, pending),
        Call::role(Method::DELETE, &admin, pending),
        Call::email(&admin, pending, "test-other@example.com"),
        Call::remove_email(&admin, pending),
        Call::sessions(&admin, pending),
        Call::revoke(&admin, pending, own),
        Call::reactivate(&admin, pending),
        Call::groups(&admin, pending),
    ] {
        let status = StatusCode::SERVICE_UNAVAILABLE;
        conforms(&down, &mut seen, "down", call, status, Some("unavailable")).await;
    }
    assert_eq!(seen, documented(ACCOUNTS));

    let served = Call::new(Method::GET, "", "/api/v1/openapi.json".to_owned(), "").anonymous();
    let served = served.send(&down).await;
    assert_eq!(served.status(), StatusCode::OK);
    assert_eq!(served.headers()[header::CONTENT_TYPE], JSON);
    assert_eq!(served.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(text(served).await, DOCUMENT);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn a_reactivated_account_enrolls_only_with_a_new_code() {
    captured_log();
    let mut fixture = Fixture::new().await;
    let admin = fixture.admin.clone();
    let (id, old) = fixture.create("test-returning").await;
    sqlx::query(
        "UPDATE accounts SET is_administrator = true, email = 'log-returning@example.com' \
         WHERE id = $1",
    )
    .bind(id)
    .execute(&mut fixture.raw)
    .await
    .expect("role and email");
    let disabled = fixture.call(&Call::disable(&admin, id)).await;
    assert_eq!(disabled.0, StatusCode::OK);
    let (status, body) = fixture.call(&Call::reactivate(&admin, id)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "pending");
    assert_eq!(body["is_administrator"], true);

    let refused = fixture.options("test-returning", &old).await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    let new = fixture.reissue(id).await;
    let ceremony = fixture.begin("test-returning", &new).await;
    let finished = fixture.finish(&ceremony, "synthetic-returning").await;
    assert!(finished.is_success(), "{finished}");
    assert_eq!(fixture.status_of(id).await, "active");

    let log = captured_log().lock().expect("log lock").clone();
    let log = String::from_utf8(log).expect("utf-8");
    let line = log
        .lines()
        .find(|line| line.contains("account_reactivated") && line.contains(&id.to_string()))
        .expect("log line");
    assert!(line.contains(r#""status":"Pending""#), "{line}");
    assert!(line.contains(r#""administrator":true"#), "{line}");
    let secrets = [
        "test-returning",
        "log-returning",
        old.as_str(),
        new.as_str(),
    ];
    assert!(!line.contains("test-returning") && !line.contains("log-returning"));
    for secret in ["log-returning", old.as_str(), new.as_str()] {
        assert!(!log.contains(secret), "the log holds a secret");
    }
    let (router, raw) = (&fixture.router, &mut fixture.raw);
    // The audit API resolves current usernames, so only the other three must be absent.
    assert_not_in_audit_api(router, raw, "account_reactivate", &secrets[1..]).await;
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn an_email_reaches_neither_the_log_nor_the_audit() {
    captured_log();
    let mut fixture = Fixture::new().await;
    let id = fixture.account("test-mail", "active", false).await;
    let admin = fixture.admin.clone();
    let stored = "log-canary@example.com";
    let (status, body) = fixture
        .call(&Call::email(&admin, id, " Log-Canary@Example.COM "))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["email"], stored);
    let (_, listed) = fixture.call(&Call::list(&admin)).await;
    let listed = listed["accounts"].as_array().expect("accounts");
    assert!(listed.iter().any(|account| account["email"] == stored));
    for (call, status, error) in [
        (
            Call::email(&admin, fixture.admin_id, "LOG-CANARY@example.com"),
            StatusCode::CONFLICT,
            "email_taken",
        ),
        (
            Call::email(&admin, id, "Log-Canary@nowhere"),
            StatusCode::BAD_REQUEST,
            "invalid_request",
        ),
        (
            Call::email(&admin, Uuid::nil(), "log-unknown@example.com"),
            StatusCode::NOT_FOUND,
            "not_found",
        ),
    ] {
        assert_eq!(
            fixture.call(&call).await,
            (status, json!({ "error": error }))
        );
    }
    let removed = fixture.call(&Call::remove_email(&admin, id)).await;
    assert_eq!(removed.0, StatusCode::OK);

    let log = captured_log().lock().expect("log lock").clone();
    let log = String::from_utf8(log).expect("utf-8").to_ascii_lowercase();
    let of_target = |event: &str| {
        log.lines()
            .any(|line| line.contains(event) && line.contains(&id.to_string()))
    };
    assert!(of_target("account_email_set"));
    let taken_by = fixture.admin_id.to_string();
    assert!(log.lines().any(|line| {
        ["account_request_denied", "email_taken", taken_by.as_str()]
            .iter()
            .all(|part| line.contains(part))
    }));
    for secret in ["log-canary", "log-unknown"] {
        assert!(!log.contains(secret), "the log holds {secret}");
    }
    let secrets = ["log-canary", "Log-Canary", "LOG-CANARY", "log-unknown"];
    let (router, raw) = (&fixture.router, &mut fixture.raw);
    assert_not_in_audit_api(router, raw, "account_email_change", &secrets).await;
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn only_administrators_manage_accounts() {
    let mut fixture = Fixture::new().await;
    let target = fixture.account("test-member", "active", false).await;
    let member = fixture.session(target).await;
    let pending = fixture.account("test-pending", "pending", false).await;
    let live: Uuid = sqlx::query_scalar("SELECT id FROM sso_sessions WHERE account_id = $1")
        .bind(target)
        .fetch_one(&mut fixture.raw)
        .await
        .expect("session id");
    let before = fixture.snapshot().await;
    let admin = fixture.admin.clone();
    let calls = |cookie: &str| {
        [
            Call::sessions(cookie, target),
            Call::recover(cookie, target),
            Call::recover(cookie, target).uri("/api/v1/accounts/canary/recover"),
            Call::revoke(cookie, target, live),
            Call::rename(cookie, target, "test-other"),
            Call::rename(cookie, target, "test-other").body("{"),
            Call::rename(cookie, target, "test-other").uri("/api/v1/accounts/canary"),
            Call::disable(cookie, target),
            Call::disable(cookie, target).uri("/api/v1/accounts/canary/disable"),
            Call::role(Method::PUT, cookie, target),
            Call::role(Method::DELETE, cookie, target),
            Call::email(cookie, target, "test-other@example.com"),
            Call::email(cookie, target, "a@b"),
            Call::remove_email(cookie, target),
            Call::reactivate(cookie, target),
            Call::groups(cookie, target),
            Call::list(cookie),
            Call::create(cookie, "test-other"),
            Call::reissue(cookie, pending),
            Call::create(cookie, "test-other").body("{"),
            Call::reissue(cookie, pending).uri("/api/v1/accounts/canary/activation-code"),
        ]
    };
    for call in calls(&admin) {
        let status = fixture.call(&call.anonymous()).await.0;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    for call in calls(&member) {
        assert_eq!(fixture.call(&call).await.0, StatusCode::FORBIDDEN);
    }
    for origin in [None, Some("https://sub.auth.kauth.test")] {
        for call in [
            Call::rename(&admin, target, "test-other"),
            Call::disable(&admin, target),
            Call::create(&admin, "test-other"),
            Call::reissue(&admin, pending),
            Call::revoke(&admin, target, live),
            Call::recover(&admin, target),
            Call::role(Method::PUT, &admin, target),
            Call::role(Method::DELETE, &admin, target),
            Call::email(&admin, target, "test-other@example.com"),
            Call::remove_email(&admin, target),
            Call::reactivate(&admin, target),
        ] {
            let status = fixture.call(&call.origin(origin)).await.0;
            assert_eq!(status, StatusCode::FORBIDDEN);
        }
    }
    assert_eq!(fixture.snapshot().await, before);

    // The sole administrator on the own account: refused and audited, nothing else changes.
    let own = Call::recover(&admin, fixture.admin_id);
    assert_eq!(fixture.call(&own).await.0, StatusCode::CONFLICT);
    let [accounts, codes, audit, sessions, passkeys] = fixture.snapshot().await;
    assert_eq!(audit.len(), before[2].len() + 1);
    let reason: Option<String> =
        sqlx::query_scalar("SELECT reason FROM audit_events ORDER BY id DESC LIMIT 1")
            .fetch_one(&mut fixture.raw)
            .await
            .expect("audit");
    assert_eq!(reason.as_deref(), Some("self_recovery"));
    assert_eq!(
        [accounts, codes, sessions, passkeys],
        [0, 1, 3, 4].map(|table| before[table].clone())
    );

    assert_eq!(fixture.call(&Call::list(&admin)).await.0, StatusCode::OK);
    sqlx::query("UPDATE accounts SET is_administrator = false WHERE id = $1")
        .bind(fixture.admin_id)
        .execute(&mut fixture.raw)
        .await
        .expect("demote");
    let demoted = fixture.snapshot().await;
    for call in calls(&admin) {
        assert_eq!(fixture.call(&call).await.0, StatusCode::FORBIDDEN);
    }
    assert_eq!(fixture.snapshot().await, demoted);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn a_listed_session_id_is_not_a_credential() {
    let mut fixture = Fixture::new().await;
    let target = fixture.account("test-member", "active", false).await;
    let cookie = fixture.session(target).await;
    let token = cookie.split_once('=').expect("cookie").1;
    fixture.session(target).await;
    sqlx::query("UPDATE sso_sessions SET client = 'Chrome on Android' WHERE token_hash = $1")
        .bind(
            &BrowserToken::parse(token)
                .expect("token")
                .hash(TokenPurpose::Session)[..],
        )
        .execute(&mut fixture.raw)
        .await
        .expect("client");

    let call = Call::sessions(&fixture.admin, target);
    let (status, body) = fixture.call(&call).await;
    assert_eq!(status, StatusCode::OK);
    let items = body["sessions"].as_array().expect("sessions");
    let clients: Vec<_> = items.iter().map(|item| item["client"].clone()).collect();
    assert_eq!(clients, ["Unknown browser", "Chrome on Android"]);
    for item in items {
        let keys: BTreeSet<_> = item.as_object().expect("item").keys().cloned().collect();
        let five = ["client", "current", "id", "last_used_at", "signed_in_at"];
        assert_eq!(keys, five.map(str::to_owned).into());
        assert_eq!(item["current"], false);
    }
    let hashes: Vec<String> =
        sqlx::query_scalar("SELECT encode(token_hash, 'hex') FROM sso_sessions")
            .fetch_all(&mut fixture.raw)
            .await
            .expect("hashes");
    let body = body.to_string();
    assert!(!body.contains(token));
    assert!(hashes.iter().all(|hash| !body.contains(hash)));

    let call = Call::sessions(&fixture.admin, fixture.admin_id);
    let (_, own) = fixture.call(&call).await;
    assert_eq!(own["sessions"][0]["current"], true);
    let id = own["sessions"][0]["id"].as_str().expect("id");
    let as_cookie = format!("__Host-kauth_session={id}");
    let call = Call::list(&as_cookie);
    assert_eq!(fixture.call(&call).await.0, StatusCode::UNAUTHORIZED);
    let request = Request::builder()
        .uri(ACCOUNTS)
        .header(header::AUTHORIZATION, format!("Bearer {id}"))
        .body(Body::empty())
        .expect("request");
    let response = fixture.router.clone().oneshot(request).await;
    assert_eq!(
        response.expect("response").status(),
        StatusCode::UNAUTHORIZED
    );
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn revoking_the_own_session_signs_the_administrator_out() {
    let mut fixture = Fixture::new().await;
    let admin = fixture.admin.clone();
    let id = fixture.admin_id;
    let unknown = Call::revoke(&admin, id, Uuid::nil());
    assert_eq!(fixture.call(&unknown).await.0, StatusCode::NOT_FOUND);
    let (_, body) = fixture.call(&Call::sessions(&admin, id)).await;
    let own = body["sessions"][0]["id"].as_str().expect("id");
    let own: Uuid = own.parse().expect("uuid");

    let call = Call::revoke(&admin, id, own).body("canary");
    assert_eq!(fixture.call(&call).await.0, StatusCode::NO_CONTENT);
    let call = Call::list(&admin);
    assert_eq!(fixture.call(&call).await.0, StatusCode::UNAUTHORIZED);

    let rows = revoke_audit_rows(&mut fixture.raw).await;
    let denied = Some("session_not_active".to_owned());
    assert_eq!(
        rows,
        [
            ("denied".into(), Some(id), Some(id), None, denied),
            ("success".into(), Some(id), Some(id), Some(own), None),
        ]
    );
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn reissue_invalidates_the_previous_code_and_its_open_ceremony() {
    let mut fixture = Fixture::new().await;
    let (id, old) = fixture.create("test-member").await;
    let opened = fixture.begin("test-member", &old).await;
    let new = fixture.reissue(id).await;
    assert_ne!(old, new);

    let finished = fixture.finish(&opened, "synthetic-old").await;
    assert_eq!(finished, StatusCode::FORBIDDEN);
    assert_eq!(fixture.last_denial().await.as_deref(), Some("superseded"));
    let refused = fixture.options("test-member", &old).await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    assert_eq!(fixture.last_denial().await.as_deref(), Some("wrong_code"));
    assert_eq!(fixture.status_of(id).await, "pending");

    let ceremony = fixture.begin("test-member", &new).await;
    let finished = fixture.finish(&ceremony, "synthetic-new").await;
    assert_eq!(finished, StatusCode::NO_CONTENT);
    assert_eq!(fixture.status_of(id).await, "active");
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn an_expired_code_leaves_the_account_pending_until_reissue() {
    let mut fixture = Fixture::new().await;
    let (id, old) = fixture.create("test-member").await;
    sqlx::query(
        "UPDATE enrollment_codes SET issued_at = clock_timestamp() - interval '600 seconds'",
    )
    .execute(&mut fixture.raw)
    .await
    .expect("age");
    let refused = fixture.options("test-member", &old).await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    assert_eq!(fixture.last_denial().await.as_deref(), Some("expired"));
    assert_eq!(fixture.status_of(id).await, "pending");

    let new = fixture.reissue(id).await;
    let ceremony = fixture.begin("test-member", &new).await;
    let finished = fixture.finish(&ceremony, "synthetic-new").await;
    assert_eq!(finished, StatusCode::NO_CONTENT);
    assert_eq!(fixture.status_of(id).await, "active");
    fixture.drop_database().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn reissue_racing_a_finish_has_one_winner() {
    let mut fixture = Fixture::new().await;
    for round in 0..8 {
        let username = format!("test-race-{round}");
        let (id, code) = fixture.create(&username).await;
        let ceremony = fixture.begin(&username, &code).await;
        let body = ceremony.finish_body(&username);
        let router = fixture.router.clone();
        let finish = tokio::spawn(async move {
            let path = "/api/v1/enrollment/credential";
            post(&router, path, &body).await.status()
        });
        let router = fixture.router.clone();
        let call = Call::reissue(&fixture.admin, id);
        let reissue = tokio::spawn(async move { call.send(&router).await.status() });
        let outcome = (
            finish.await.expect("finish"),
            reissue.await.expect("reissue"),
        );
        let account = fixture.status_of(id).await;
        match outcome {
            (StatusCode::NO_CONTENT, StatusCode::CONFLICT) => assert_eq!(account, "active"),
            (StatusCode::FORBIDDEN, StatusCode::OK) => {
                assert_eq!(account, "pending");
                assert_eq!(fixture.last_denial().await.as_deref(), Some("superseded"));
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn disabling_a_pending_account_stops_its_enrollment() {
    let mut fixture = Fixture::new().await;
    let (id, code) = fixture.create("test-member").await;
    let opened = fixture.begin("test-member", &code).await;
    let disable = Call::disable(&fixture.admin, id);
    assert_eq!(fixture.call(&disable).await.0, StatusCode::OK);

    let finished = fixture.finish(&opened, "synthetic").await;
    assert_eq!(finished, StatusCode::FORBIDDEN);
    assert_eq!(fixture.last_denial().await.as_deref(), Some("not_pending"));
    let refused = fixture.options("test-member", &code).await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    assert_eq!(fixture.last_denial().await.as_deref(), Some("not_pending"));
    let reissue = Call::reissue(&fixture.admin, id);
    assert_eq!(fixture.call(&reissue).await.0, StatusCode::CONFLICT);
    assert_eq!(fixture.status_of(id).await, "disabled");
    assert!(fixture.rows("passkeys").await.is_empty());
    fixture.drop_database().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn disable_racing_a_finish_ends_disabled() {
    let mut fixture = Fixture::new().await;
    for round in 0..8 {
        let username = format!("test-race-{round}");
        let (id, code) = fixture.create(&username).await;
        let ceremony = fixture.begin(&username, &code).await;
        let body = ceremony.finish_body(&username);
        let router = fixture.router.clone();
        let finish = tokio::spawn(async move {
            let path = "/api/v1/enrollment/credential";
            post(&router, path, &body).await.status()
        });
        let router = fixture.router.clone();
        let call = Call::disable(&fixture.admin, id);
        let disable = tokio::spawn(async move { call.send(&router).await.status() });
        let finished = finish.await.expect("finish");
        assert_eq!(disable.await.expect("disable"), StatusCode::OK);
        assert!(
            finished == StatusCode::NO_CONTENT || finished == StatusCode::FORBIDDEN,
            "{finished}"
        );
        assert_eq!(fixture.status_of(id).await, "disabled");
    }
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn the_code_appears_only_where_it_is_issued() {
    let mut fixture = Fixture::new().await;
    let (id, first) = fixture.create("test-member").await;
    let second = fixture.reissue(id).await;
    let ceremony = fixture.begin("test-member", &second).await;

    let admin = fixture.admin.clone();
    let mut seen = Vec::new();
    for call in [
        Call::list(&admin),
        Call::create(&admin, "test-member"),
        Call::reissue(&admin, Uuid::nil()),
    ] {
        seen.push(fixture.call(&call).await.1.to_string());
    }
    let finished = fixture.finish(&ceremony, "synthetic").await;
    assert_eq!(finished, StatusCode::NO_CONTENT);
    // Read before recovery deletes the passkey.
    let (stored_id, encoded_id): (String, String) = sqlx::query_as(
        "SELECT encode(credential_id, 'hex'), credential->'cred'->>'cred_id' FROM passkeys",
    )
    .fetch_one(&mut fixture.raw)
    .await
    .expect("credential id");
    for call in [Call::list(&admin), Call::reissue(&admin, id)] {
        seen.push(fixture.call(&call).await.1.to_string());
    }
    let (status, body) = fixture.call(&Call::recover(&admin, id)).await;
    assert_eq!(status, StatusCode::OK);
    let third = code_of(&body);
    for call in [Call::list(&admin), Call::recover(&admin, id)] {
        seen.push(fixture.call(&call).await.1.to_string());
    }
    let audit = fixture.rows("audit_events").await;
    assert!(!audit.is_empty());
    seen.extend(audit);

    for code in [first, second, third] {
        let plain = code.replace('-', "");
        let secrets = [&code, &plain, &stored_id, &encoded_id].map(String::as_str);
        let (router, raw) = (&fixture.router, &mut fixture.raw);
        assert_not_in_audit_api(router, raw, "account_recover", &secrets).await;
        for text in &seen {
            assert!(!text.contains(&code) && !text.contains(&plain));
        }
    }
    fixture.drop_database().await;
}
