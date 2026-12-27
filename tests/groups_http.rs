mod common;

use std::path::PathBuf;

use axum::Router;
use axum::http::{Method, StatusCode, header};
use common::contract::{Call, Exercised, conforms, documented, read};
use common::http::{ORIGIN, redis_store, redis_url, router, router_for};
use common::{TestDatabase, count, group_audit_rows};
use kauth::domain::{BrowserToken, TokenPurpose};
use kauth::storage::SharedDependencies;
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

const GROUPS: &str = "/api/v1/groups";
const MEMBERS: &str = "/api/v1/groups/{group_id}/members";
const MEMBER: &str = "/api/v1/groups/{group_id}/members/{account_id}";
const GROUP: &str = "/api/v1/groups/{group_id}";
const APPLICATIONS: &str = "/api/v1/groups/{group_id}/applications";
const PAGE: &str = "synthetic groups";

/// The group requests; each builds one that would succeed.
impl Call {
    fn groups(cookie: &str) -> Self {
        Self::new(Method::GET, GROUPS, GROUPS.to_owned(), cookie)
    }

    fn create_group(cookie: &str, name: &str) -> Self {
        let call = Self::new(Method::POST, GROUPS, GROUPS.to_owned(), cookie);
        call.body(&json!({ "name": name }).to_string())
    }

    fn rename_group(cookie: &str, group: Uuid, name: &str) -> Self {
        let uri = GROUP.replace("{group_id}", &group.to_string());
        let call = Self::new(Method::PATCH, GROUP, uri, cookie);
        call.body(&json!({ "name": name }).to_string())
    }

    fn delete_group(cookie: &str, group: Uuid) -> Self {
        let uri = GROUP.replace("{group_id}", &group.to_string());
        Self::new(Method::DELETE, GROUP, uri, cookie)
    }

    fn applications(cookie: &str, group: Uuid) -> Self {
        let uri = APPLICATIONS.replace("{group_id}", &group.to_string());
        Self::new(Method::GET, APPLICATIONS, uri, cookie)
    }

    fn members(cookie: &str, group: Uuid) -> Self {
        let uri = MEMBERS.replace("{group_id}", &group.to_string());
        Self::new(Method::GET, MEMBERS, uri, cookie)
    }

    fn change(method: Method, cookie: &str, group: Uuid, account: Uuid) -> Self {
        let uri = MEMBER
            .replace("{group_id}", &group.to_string())
            .replace("{account_id}", &account.to_string());
        Self::new(method, MEMBER, uri, cookie)
    }

    fn add(cookie: &str, group: Uuid, account: Uuid) -> Self {
        Self::change(Method::PUT, cookie, group, account)
    }

    fn remove(cookie: &str, group: Uuid, account: Uuid) -> Self {
        Self::change(Method::DELETE, cookie, group, account)
    }
}

fn web_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("kauth-groups-web-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("web dir");
    std::fs::write(dir.join("groups.html"), PAGE).expect("page");
    dir
}

struct Fixture {
    database: TestDatabase,
    raw: PgConnection,
    router: Router,
    web: PathBuf,
    admin_id: Uuid,
    admin: String,
    member_id: Uuid,
    member: String,
}

impl Fixture {
    async fn new() -> Self {
        let database = TestDatabase::create().await;
        let store = database.store().await;
        store.migrate().await.expect("migrate");
        let mut raw = database.raw().await;
        let redis = redis_store(&redis_url()).await;
        let web = web_dir();
        let (admin_id, admin) = signed_in(&mut raw, "test-admin", true).await;
        let (member_id, member) = signed_in(&mut raw, "test-member", false).await;
        Self {
            router: router(store, redis, &web),
            database,
            raw,
            web,
            admin_id,
            admin,
            member_id,
            member,
        }
    }

    async fn group(&self, name: &str) -> Uuid {
        let call = Call::create_group(&self.admin, name);
        let (status, body) = read(call.send(&self.router).await).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        body["id"].as_str().expect("id").parse().expect("uuid")
    }

    async fn drop_database(self) {
        drop((self.router, self.raw));
        std::fs::remove_dir_all(self.web).expect("web dir");
        self.database.drop_database().await;
    }
}

async fn signed_in(raw: &mut PgConnection, username: &str, admin: bool) -> (Uuid, String) {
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

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn every_documented_group_response_is_exercised_and_matches() {
    let mut fixture = Fixture::new().await;
    let (admin, member) = (fixture.admin.clone(), fixture.member.clone());
    let router = fixture.router.clone();
    let account = fixture.member_id;
    let mut seen = Exercised::new();
    let ok = StatusCode::OK;
    let done = StatusCode::NO_CONTENT;

    let call = Call::create_group(&admin, "  Test-Group ");
    let created = conforms(
        &router,
        &mut seen,
        "create",
        call,
        StatusCode::CREATED,
        None,
    )
    .await;
    assert_eq!(created["name"], "test-group");
    let group: Uuid = created["id"].as_str().expect("id").parse().expect("uuid");

    let call = Call::groups(&admin);
    let listed = conforms(&router, &mut seen, "list", call, ok, None).await;
    assert_eq!(listed["groups"], json!([created]));
    let call = Call::members(&admin, group);
    let empty = conforms(&router, &mut seen, "empty", call, ok, None).await;
    assert_eq!(empty["members"], json!([]));

    for name in ["add", "add again"] {
        let call = Call::add(&admin, group, account).body("canary");
        conforms(&router, &mut seen, name, call, done, None).await;
    }
    let call = Call::members(&admin, group);
    let members = conforms(&router, &mut seen, "members", call, ok, None).await;
    assert_eq!(members["members"].as_array().expect("members").len(), 1);
    assert_eq!(members["members"][0]["id"], account.to_string());
    for name in ["remove", "remove again"] {
        let call = Call::remove(&admin, group, account).body("canary");
        conforms(&router, &mut seen, name, call, done, None).await;
    }

    let call = Call::create_group(&admin, "TEST-group");
    let taken = Some("group_name_taken");
    conforms(
        &router,
        &mut seen,
        "taken",
        call,
        StatusCode::CONFLICT,
        taken,
    )
    .await;
    let nil = Uuid::nil();
    for (name, call) in [
        ("members of unknown", Call::members(&admin, nil)),
        ("add to unknown", Call::add(&admin, nil, account)),
        ("add unknown", Call::add(&admin, group, nil)),
        ("remove from unknown", Call::remove(&admin, nil, account)),
        ("remove unknown", Call::remove(&admin, group, nil)),
    ] {
        let missing = StatusCode::NOT_FOUND;
        conforms(&router, &mut seen, name, call, missing, Some("not_found")).await;
    }

    // Same name in another case: succeeds and is not audited. Then a real rename.
    for (name, to, expected) in [
        ("rename to same", "TEST-GROUP", "test-group"),
        ("rename", " Test-Renamed ", "test-renamed"),
    ] {
        let call = Call::rename_group(&admin, group, to);
        let renamed = conforms(&router, &mut seen, name, call, ok, None).await;
        assert_eq!(renamed, json!({ "id": group, "name": expected }));
    }
    let second = fixture.group("test-second").await;
    let call = Call::rename_group(&admin, group, "test-second");
    let status = StatusCode::CONFLICT;
    conforms(&router, &mut seen, "rename taken", call, status, taken).await;

    let call = Call::applications(&admin, group);
    let none = conforms(&router, &mut seen, "no applications", call, ok, None).await;
    assert_eq!(none["applications"], json!([]));
    // Raw, so that the exact list of audit reasons below holds only group operations.
    sqlx::query(
        "WITH a AS (INSERT INTO applications (name, callbacks, secret_hash) VALUES \
         ('test-wiki', '{https://test.invalid/callback}', decode(repeat('00', 32), 'hex')) \
         RETURNING id) \
         INSERT INTO application_groups (application_id, group_id) SELECT id, $1 FROM a",
    )
    .bind(group)
    .execute(&mut fixture.raw)
    .await
    .expect("assignment");
    let call = Call::applications(&admin, group);
    let allowed = conforms(&router, &mut seen, "applications", call, ok, None).await;
    assert_eq!(allowed["applications"][0]["name"], "test-wiki");
    assert_eq!(allowed["applications"].as_array().expect("list").len(), 1);
    let call = Call::delete_group(&admin, group);
    let in_use = Some("group_in_use");
    conforms(&router, &mut seen, "in use", call, status, in_use).await;

    let call = Call::delete_group(&admin, second).body("canary");
    conforms(&router, &mut seen, "delete", call, done, None).await;
    for (name, call) in [
        ("delete again", Call::delete_group(&admin, second)),
        (
            "rename deleted",
            Call::rename_group(&admin, second, "test-gone"),
        ),
        ("applications of unknown", Call::applications(&admin, nil)),
    ] {
        let missing = StatusCode::NOT_FOUND;
        conforms(&router, &mut seen, name, call, missing, Some("not_found")).await;
    }

    for (name, call) in invalid(&admin, group, account) {
        let status = StatusCode::BAD_REQUEST;
        let error = Some("invalid_request");
        conforms(&router, &mut seen, name, call, status, error).await;
    }

    for call in calls(&admin, group, account) {
        let status = StatusCode::UNAUTHORIZED;
        let error = Some("unauthenticated");
        conforms(
            &router,
            &mut seen,
            "anonymous",
            call.anonymous(),
            status,
            error,
        )
        .await;
    }
    for call in calls(&member, group, account) {
        let status = StatusCode::FORBIDDEN;
        conforms(
            &router,
            &mut seen,
            "member",
            call,
            status,
            Some("forbidden"),
        )
        .await;
    }

    let down = router_for(SharedDependencies::default(), ORIGIN, &fixture.web);
    for call in calls(&admin, group, account) {
        let status = StatusCode::SERVICE_UNAVAILABLE;
        conforms(&down, &mut seen, "down", call, status, Some("unavailable")).await;
    }
    assert_eq!(seen, documented(GROUPS));

    // Two creates (one refused), one add, one remove and four refused changes; then a rename, a
    // create, a taken rename, a refused delete, a delete and two changes of the deleted group.
    // No read is audited.
    let rows = group_audit_rows(&mut fixture.raw).await;
    let reasons: Vec<_> = rows.iter().map(|row| row.5.as_deref()).collect();
    assert_eq!(
        reasons,
        [
            None,
            None,
            None,
            Some("group_name_taken"),
            Some("unknown_group"),
            Some("unknown_account"),
            Some("unknown_group"),
            Some("unknown_account"),
            None,
            None,
            Some("group_name_taken"),
            Some("group_in_use"),
            None,
            Some("unknown_group"),
            Some("unknown_group"),
        ]
    );
    let changes: Vec<_> = rows
        .iter()
        .map(|row| row.0.as_str())
        .filter(|operation| ["group_rename", "group_delete"].contains(operation))
        .collect();
    assert_eq!(
        changes,
        [
            "group_rename",
            "group_rename",
            "group_delete",
            "group_delete",
            "group_delete",
            "group_rename",
        ]
    );
    let dump: Vec<String> = sqlx::query_scalar("SELECT to_jsonb(a)::text FROM audit_events a")
        .fetch_all(&mut fixture.raw)
        .await
        .expect("audit");
    for name in [
        "test-group",
        "test-renamed",
        "test-second",
        "test-admin",
        "test-member",
    ] {
        assert!(dump.iter().all(|row| !row.contains(name)), "{name}");
    }
    fixture.drop_database().await;
}

/// One of each operation, all valid.
fn calls(cookie: &str, group: Uuid, account: Uuid) -> [Call; 8] {
    [
        Call::groups(cookie),
        Call::rename_group(cookie, group, "test-other"),
        Call::delete_group(cookie, group),
        Call::applications(cookie, group),
        Call::create_group(cookie, "test-other"),
        Call::members(cookie, group),
        Call::add(cookie, group, account),
        Call::remove(cookie, group, account),
    ]
}

fn invalid(admin: &str, group: Uuid, account: Uuid) -> Vec<(&'static str, Call)> {
    let create = || Call::create_group(admin, "test-other");
    let query = |call: Call| {
        let uri = format!("{}?canary=1", call.uri);
        call.uri(&uri)
    };
    let extra = r#"{"name":"test-other","id":"canary"}"#;
    let bad_members = "/api/v1/groups/canary/members";
    let bad_group = format!("/api/v1/groups/canary/members/{account}");
    let bad_account = format!("/api/v1/groups/{group}/members/canary");
    let mut cases = vec![
        ("list query", query(Call::groups(admin))),
        ("create query", query(create())),
        ("members query", query(Call::members(admin, group))),
        ("add query", query(Call::add(admin, group, account))),
        ("remove query", query(Call::remove(admin, group, account))),
        ("malformed JSON", create().body("{")),
        ("content type", create().content_type("text/plain")),
        ("missing field", create().body("{}")),
        ("extra field", create().body(extra)),
        ("bad name", Call::create_group(admin, "a b")),
        (
            "bad members id",
            Call::members(admin, group).uri(bad_members),
        ),
    ];
    let rename = || Call::rename_group(admin, group, "test-other");
    let delete = || Call::delete_group(admin, group);
    let applications = || Call::applications(admin, group);
    cases.extend([
        ("rename query", query(rename())),
        ("delete query", query(delete())),
        ("applications query", query(applications())),
        ("rename malformed JSON", rename().body("{")),
        ("rename content type", rename().content_type("text/plain")),
        ("rename missing field", rename().body("{}")),
        ("rename extra field", rename().body(extra)),
        ("rename bad name", Call::rename_group(admin, group, "a b")),
        ("rename bad id", rename().uri("/api/v1/groups/canary")),
        ("delete bad id", delete().uri("/api/v1/groups/canary")),
        (
            "applications bad id",
            applications().uri("/api/v1/groups/canary/applications"),
        ),
    ]);
    for call in [
        Call::add(admin, group, account),
        Call::remove(admin, group, account),
    ] {
        cases.push(("bad group id", call.clone().uri(&bad_group)));
        cases.push(("bad account id", call.uri(&bad_account)));
    }
    cases
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn only_administrators_manage_groups() {
    let mut fixture = Fixture::new().await;
    let group = fixture.group("test-group").await;
    let (admin, member) = (fixture.admin.clone(), fixture.member.clone());
    let account = fixture.member_id;
    let call = Call::add(&admin, group, fixture.admin_id);
    let status = call.send(&fixture.router).await.status();
    assert_eq!(status, StatusCode::NO_CONTENT);
    let mut before = Vec::new();
    for table in ["groups", "group_members", "audit_events"] {
        before.push(count(&mut fixture.raw, table).await);
    }

    let mut refused = Vec::new();
    for call in calls(&admin, group, account) {
        refused.push((call.anonymous(), StatusCode::UNAUTHORIZED));
    }
    for call in calls(&member, group, account) {
        refused.push((call, StatusCode::FORBIDDEN));
    }
    // The administrator's membership exists, so that a removal that got through would show.
    refused.push((
        Call::remove(&member, group, fixture.admin_id),
        StatusCode::FORBIDDEN,
    ));
    for origin in [None, Some("https://sub.auth.kauth.test")] {
        for call in [
            Call::create_group(&admin, "test-other"),
            Call::add(&admin, group, account),
            Call::remove(&admin, group, fixture.admin_id),
            Call::rename_group(&admin, group, "test-other"),
            Call::delete_group(&admin, group),
        ] {
            refused.push((call.origin(origin), StatusCode::FORBIDDEN));
        }
    }
    for (call, expected) in refused {
        let (status, _): (_, Value) = read(call.send(&fixture.router).await).await;
        assert_eq!(status, expected, "{} {}", call.method, call.uri);
    }
    let mut after = Vec::new();
    for table in ["groups", "group_members", "audit_events"] {
        after.push(count(&mut fixture.raw, table).await);
    }
    assert_eq!(before, after);

    let page = |cookie: Option<&str>| {
        let mut call = Call::new(Method::GET, "", "/groups".to_owned(), "").anonymous();
        call.cookie = cookie.map(str::to_owned);
        call
    };
    let anonymous = page(None).send(&fixture.router).await;
    assert_eq!(anonymous.status(), StatusCode::SEE_OTHER);
    assert_eq!(anonymous.headers()[header::LOCATION], "/");
    let by_member = page(Some(&member)).send(&fixture.router).await;
    assert_eq!(by_member.status(), StatusCode::FORBIDDEN);
    let by_admin = page(Some(&admin)).send(&fixture.router).await;
    assert_eq!(by_admin.status(), StatusCode::OK);
    assert_eq!(by_admin.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(common::http::text(by_admin).await, PAGE);
    fixture.drop_database().await;
}
