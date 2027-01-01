mod common;

use std::fmt::Display;
use std::path::PathBuf;

use axum::Router;
use axum::http::{Method, StatusCode, header};
use common::contract::{Call, DOCUMENT, Exercised, conforms, documented, read};
use common::http::{ORIGIN, assert_not_in_audit_api, redis_store, redis_url, router, router_for};
use common::{TestDatabase, access_audit_rows, application_audit_rows, count};
use kauth::domain::{BrowserToken, TokenPurpose};
use kauth::storage::SharedDependencies;
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

const APPLICATIONS: &str = "/api/v1/applications";
const APPLICATION: &str = "/api/v1/applications/{client_id}";
const SECRET: &str = "/api/v1/applications/{client_id}/secret";
const ALLOWED: &str = "/api/v1/applications/{client_id}/groups";
const ASSIGNMENT: &str = "/api/v1/applications/{client_id}/groups/{group_id}";
const PAGE: &str = "synthetic applications";
const CALLBACK: &str = "https://app-one.kauth.test/callback";

/// Every table a registration must leave alone.
const UNTOUCHED: [&str; 8] = [
    "accounts",
    "administrator_bootstrap",
    "enrollment_codes",
    "passkeys",
    "sso_sessions",
    "groups",
    "group_members",
    "kauth_instance",
];

impl Call {
    fn applications(cookie: &str) -> Self {
        Self::new(Method::GET, APPLICATIONS, APPLICATIONS.to_owned(), cookie)
    }

    fn register(cookie: &str, name: &str, callbacks: &[&str]) -> Self {
        let call = Self::new(Method::POST, APPLICATIONS, APPLICATIONS.to_owned(), cookie);
        call.body(&json!({ "name": name, "callbacks": callbacks }).to_string())
    }

    fn edit(cookie: &str, application: impl Display, name: &str, callbacks: &[&str]) -> Self {
        let uri = format!("{APPLICATIONS}/{application}");
        let call = Self::new(Method::PUT, APPLICATION, uri, cookie);
        let body = json!({ "name": name, "callbacks": callbacks, "sign_out_addresses": [] });
        call.body(&body.to_string())
    }

    fn with_addresses(self, name: &str, addresses: &[impl AsRef<str>]) -> Self {
        let addresses: Vec<&str> = addresses.iter().map(AsRef::as_ref).collect();
        let body =
            json!({ "name": name, "callbacks": [CALLBACK], "sign_out_addresses": addresses });
        self.body(&body.to_string())
    }

    fn renew(cookie: &str, application: impl Display) -> Self {
        let uri = format!("{APPLICATIONS}/{application}/secret");
        Self::new(Method::POST, SECRET, uri, cookie)
    }

    fn delete_application(cookie: &str, application: impl Display) -> Self {
        let uri = format!("{APPLICATIONS}/{application}");
        Self::new(Method::DELETE, APPLICATION, uri, cookie)
    }

    fn allowed(cookie: &str, application: impl Display) -> Self {
        let uri = format!("{APPLICATIONS}/{application}/groups");
        Self::new(Method::GET, ALLOWED, uri, cookie)
    }

    fn assignment(
        method: Method,
        cookie: &str,
        application: impl Display,
        group: impl Display,
    ) -> Self {
        let uri = format!("{APPLICATIONS}/{application}/groups/{group}");
        Self::new(method, ASSIGNMENT, uri, cookie)
    }
}

async fn group(raw: &mut PgConnection, name: &str) -> Uuid {
    sqlx::query_scalar("INSERT INTO groups (name) VALUES ($1) RETURNING id")
        .bind(name)
        .fetch_one(raw)
        .await
        .expect("group")
}

struct Fixture {
    database: TestDatabase,
    raw: PgConnection,
    router: Router,
    web: PathBuf,
    admin_id: Uuid,
    admin: String,
    member: String,
}

impl Fixture {
    async fn new() -> Self {
        let database = TestDatabase::create().await;
        let store = database.store().await;
        store.migrate().await.expect("migrate");
        let mut raw = database.raw().await;
        let redis = redis_store(&redis_url()).await;
        let web = std::env::temp_dir().join(format!("kauth-apps-web-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&web).expect("web dir");
        std::fs::write(web.join("applications.html"), PAGE).expect("page");
        let (admin_id, admin) = signed_in(&mut raw, "test-admin", true).await;
        let (_, member) = signed_in(&mut raw, "test-member", false).await;
        Self {
            router: router(store, redis, &web),
            database,
            raw,
            web,
            admin_id,
            admin,
            member,
        }
    }

    async fn counts(&mut self, tables: &[&'static str]) -> Vec<i64> {
        let mut counts = Vec::new();
        for table in tables {
            counts.push(count(&mut self.raw, table).await);
        }
        counts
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
async fn every_documented_application_response_is_exercised_and_matches() {
    let mut fixture = Fixture::new().await;
    let (admin, member) = (fixture.admin.clone(), fixture.member.clone());
    let router = fixture.router.clone();
    let group_id = group(&mut fixture.raw, "test-group").await;
    let untouched = fixture.counts(&UNTOUCHED).await;
    let mut seen = Exercised::new();
    let created = StatusCode::CREATED;

    let second = "https://app-one.kauth.test:8443/cb?tenant=one";
    let call = Call::register(&admin, "  Test-Wiki ", &[CALLBACK, second]);
    let body = conforms(&router, &mut seen, "register", call, created, None).await;
    let application = body["application"].clone();
    assert_eq!(application["name"], "test-wiki");
    assert_eq!(application["callbacks"], json!([CALLBACK, second]));
    let secret = body["client_secret"].as_str().expect("secret");
    let client_id: Uuid = application["client_id"]
        .as_str()
        .and_then(|id| id.parse().ok())
        .expect("client id");

    let stored: Vec<u8> = sqlx::query_scalar("SELECT secret_hash FROM applications WHERE id = $1")
        .bind(client_id)
        .fetch_one(&mut fixture.raw)
        .await
        .expect("hash");
    let token = BrowserToken::parse(secret).expect("64 hex characters");
    assert_eq!(stored, token.hash(TokenPurpose::ClientSecret));

    let call = Call::applications(&admin);
    let ok = StatusCode::OK;
    let listed = conforms(&router, &mut seen, "list", call, ok, None).await;
    assert_eq!(listed, json!({ "applications": [application] }));
    assert!(!listed.to_string().contains(secret));

    let call = Call::register(&admin, "TEST-wiki", &[CALLBACK]);
    let conflict = StatusCode::CONFLICT;
    let taken = Some("application_name_taken");
    conforms(&router, &mut seen, "taken", call, conflict, taken).await;

    let empty = Call::allowed(&admin, client_id);
    let none = conforms(&router, &mut seen, "no groups", empty, ok, None).await;
    assert_eq!(none, json!({ "groups": [] }));
    let done = StatusCode::NO_CONTENT;
    let change = |method| Call::assignment(method, &admin, client_id, group_id);
    for (name, call) in [
        ("add", change(Method::PUT)),
        ("add again", change(Method::PUT).body("canary")),
    ] {
        conforms(&router, &mut seen, name, call, done, None).await;
    }
    let call = Call::allowed(&admin, client_id);
    let allowed = conforms(&router, &mut seen, "groups", call, ok, None).await;
    let expected = json!({ "groups": [{ "id": group_id, "name": "test-group" }] });
    assert_eq!(allowed, expected);
    for (name, call) in [
        ("remove", change(Method::DELETE)),
        ("remove again", change(Method::DELETE).body("canary")),
    ] {
        conforms(&router, &mut seen, name, call, done, None).await;
    }

    // A second application, so that an edit can ask for a name that is taken.
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO applications (name, callbacks, secret_hash) VALUES ('test-taken', $1, $2) \
         RETURNING id",
    )
    .bind(vec![CALLBACK])
    .bind(&[0_u8; 32][..])
    .fetch_one(&mut fixture.raw)
    .await
    .expect("application");
    let third = "https://app-two.kauth.test/callback";
    let edit = |name| Call::edit(&admin, client_id, name, &[third]);
    let expected = json!({
        "client_id": client_id,
        "name": "test-renamed",
        "callbacks": [third],
        "sign_out_addresses": [],
    });
    for (name, sent) in [("edit", "  Test-Renamed "), ("edit again", "test-renamed")] {
        let edited = conforms(&router, &mut seen, name, edit(sent), ok, None).await;
        assert_eq!(edited, expected, "{name}");
    }
    let call = edit("test-taken");
    conforms(&router, &mut seen, "edit taken", call, conflict, taken).await;

    let call = Call::renew(&admin, client_id).body("canary");
    let renewed = conforms(&router, &mut seen, "renew", call, ok, None).await;
    assert_eq!(renewed["application"], expected);
    let new_secret = renewed["client_secret"].as_str().expect("secret");
    assert_ne!(new_secret, secret);
    let new_stored: Vec<u8> =
        sqlx::query_scalar("SELECT secret_hash FROM applications WHERE id = $1")
            .bind(client_id)
            .fetch_one(&mut fixture.raw)
            .await
            .expect("hash");
    let token = BrowserToken::parse(new_secret).expect("64 hex characters");
    assert_eq!(new_stored, token.hash(TokenPurpose::ClientSecret));
    let unknown = Uuid::new_v4();
    let missing = StatusCode::NOT_FOUND;
    let not_found = Some("not_found");
    let delete = || Call::delete_application(&admin, other);
    let call = delete().body("canary");
    conforms(&router, &mut seen, "delete", call, done, None).await;
    let call = delete();
    conforms(&router, &mut seen, "delete again", call, missing, not_found).await;
    let call = Call::allowed(&admin, unknown);
    conforms(&router, &mut seen, "unknown list", call, missing, not_found).await;
    for (name, call) in [
        (
            "unknown edit",
            Call::edit(&admin, unknown, "test-other", &[third]),
        ),
        ("unknown renewal", Call::renew(&admin, unknown)),
    ] {
        conforms(&router, &mut seen, name, call, missing, not_found).await;
    }
    for method in [Method::PUT, Method::DELETE] {
        for (application, group) in [(unknown, group_id), (client_id, unknown)] {
            let call = Call::assignment(method.clone(), &admin, application, group);
            conforms(&router, &mut seen, "unknown", call, missing, not_found).await;
        }
    }

    for (name, call) in invalid(&admin)
        .into_iter()
        .chain(invalid_assignments(&admin, client_id, group_id))
        .chain(invalid_changes(&admin, client_id))
    {
        let status = StatusCode::BAD_REQUEST;
        let error = Some("invalid_request");
        conforms(&router, &mut seen, name, call, status, error).await;
    }
    let calls = |cookie: &str| calls(cookie, client_id, group_id);
    for call in calls(&admin) {
        let status = StatusCode::UNAUTHORIZED;
        let call = call.anonymous();
        let error = Some("unauthenticated");
        conforms(&router, &mut seen, "anonymous", call, status, error).await;
    }
    for call in calls(&member) {
        let status = StatusCode::FORBIDDEN;
        let error = Some("forbidden");
        conforms(&router, &mut seen, "member", call, status, error).await;
    }
    let down = router_for(SharedDependencies::default(), ORIGIN, &fixture.web);
    for call in calls(&admin) {
        let status = StatusCode::SERVICE_UNAVAILABLE;
        conforms(&down, &mut seen, "down", call, status, Some("unavailable")).await;
    }
    // The theme of an application is covered by themes_http.
    let mut expected = documented(APPLICATIONS);
    expected.retain(|(path, _, _)| !path.ends_with("/theme"));
    assert_eq!(seen, expected);

    assert_eq!(count(&mut fixture.raw, "applications").await, 1);
    assert_eq!(fixture.counts(&UNTOUCHED).await, untouched);
    // Registration, edits and renewals; an unchanged edit and a bad request are not audited.
    let rows = application_audit_rows(&mut fixture.raw).await;
    let audited: Vec<_> = rows
        .iter()
        .map(|row| (row.0.as_str(), row.3, row.5, row.6.as_deref()))
        .collect();
    let taken = Some("application_name_taken");
    let actor = Some(fixture.admin_id);
    let (register, edit, renew) = (
        "application_register",
        "application_edit",
        "application_secret_renew",
    );
    let delete = "application_delete";
    let no_app = Some("unknown_application");
    let this = Some(client_id);
    assert_eq!(
        audited,
        [
            (register, actor, this, None),
            (register, actor, this, taken),
            (edit, actor, this, None),
            (edit, actor, this, taken),
            (renew, actor, this, None),
            (delete, actor, Some(other), None),
            (delete, actor, None, no_app),
            (edit, actor, None, no_app),
            (renew, actor, None, no_app),
        ]
    );
    assert_eq!(count(&mut fixture.raw, "application_groups").await, 0);
    let row = |operation: &str, application, group, reason: Option<&str>| {
        let outcome = if reason.is_some() {
            "denied"
        } else {
            "success"
        };
        (
            operation.to_owned(),
            outcome.to_owned(),
            "account".to_owned(),
            actor,
            None,
            application,
            group,
            reason.map(str::to_owned),
        )
    };
    let (app, grp) = (Some(client_id), Some(group_id));
    let (add, remove) = ("application_group_add", "application_group_remove");
    let no_group = Some("unknown_group");
    assert_eq!(
        access_audit_rows(&mut fixture.raw).await,
        [
            row(add, app, grp, None),
            row(remove, app, grp, None),
            row(add, None, grp, no_app),
            row(add, app, None, no_group),
            row(remove, None, grp, no_app),
            row(remove, app, None, no_group),
        ]
    );
    assert_eq!(count(&mut fixture.raw, "audit_events").await, 15);
    let dump: Vec<String> = sqlx::query_scalar(
        "SELECT to_jsonb(a)::text FROM applications a \
         UNION ALL SELECT to_jsonb(e)::text FROM audit_events e",
    )
    .fetch_all(&mut fixture.raw)
    .await
    .expect("rows");
    for secret in [secret, new_secret] {
        assert!(dump.iter().all(|row| !row.contains(secret)));
    }
    let events: Vec<String> = sqlx::query_scalar("SELECT e::text FROM audit_events e")
        .fetch_all(&mut fixture.raw)
        .await
        .expect("events");
    for value in ["test-wiki", "test-renamed", "test-taken", "kauth.test"] {
        assert!(events.iter().all(|row| !row.contains(value)), "{value}");
    }
    let hex = |hash: &[u8]| -> String { hash.iter().map(|byte| format!("{byte:02x}")).collect() };
    let (hash, new_hash) = (hex(&stored), hex(&new_stored));
    let secrets = [
        secret,
        new_secret,
        &hash,
        &new_hash,
        CALLBACK,
        second,
        third,
        "app-one.kauth.test",
        "app-two.kauth.test",
    ];
    let (router, raw) = (&fixture.router, &mut fixture.raw);
    for operation in [register, edit, renew, delete] {
        assert_not_in_audit_api(router, raw, operation, &secrets).await;
    }
    fixture.drop_database().await;
}

/// One of each operation, all valid.
fn calls(cookie: &str, application: Uuid, group: Uuid) -> [Call; 8] {
    [
        Call::delete_application(cookie, application),
        Call::applications(cookie),
        Call::register(cookie, "test-other", &[CALLBACK]),
        Call::edit(cookie, application, "test-other", &[CALLBACK]),
        Call::renew(cookie, application),
        Call::allowed(cookie, application),
        Call::assignment(Method::PUT, cookie, application, group),
        Call::assignment(Method::DELETE, cookie, application, group),
    ]
}

fn invalid_assignments(admin: &str, application: Uuid, group: Uuid) -> Vec<(&'static str, Call)> {
    let query = |call: Call| {
        let uri = format!("{}?canary=1", call.uri);
        call.uri(&uri)
    };
    let mut invalid = vec![
        ("groups query", query(Call::allowed(admin, application))),
        ("groups bad id", Call::allowed(admin, "canary")),
    ];
    for method in [Method::PUT, Method::DELETE] {
        let call = |application: &dyn Display, group: &dyn Display| {
            Call::assignment(method.clone(), admin, application, group)
        };
        invalid.push(("change query", query(call(&application, &group))));
        invalid.push(("bad client id", call(&"canary", &group)));
        invalid.push(("bad group id", call(&application, &"canary")));
    }
    invalid
}

fn invalid_changes(admin: &str, application: Uuid) -> Vec<(&'static str, Call)> {
    let edit = || Call::edit(admin, application, "test-other", &[CALLBACK]);
    let with = |name, callbacks: &[&str]| Call::edit(admin, application, name, callbacks);
    let query = |call: Call| {
        let uri = format!("{}?canary=1", call.uri);
        call.uri(&uri)
    };
    let extra = json!({ "name": "test-other", "callbacks": [CALLBACK],
        "sign_out_addresses": [], "id": "canary" });
    let addresses = |raw: &[&str]| edit().with_addresses("test-other", raw);
    vec![
        (
            "edit missing addresses",
            edit().body(&json!({ "name": "test-other", "callbacks": [CALLBACK] }).to_string()),
        ),
        ("edit bad address", addresses(&["canary"])),
        ("edit duplicate address", addresses(&[CALLBACK, CALLBACK])),
        ("edit query", query(edit())),
        (
            "edit bad id",
            Call::edit(admin, "canary", "test-other", &[CALLBACK]),
        ),
        ("edit malformed JSON", edit().body("{")),
        ("edit content type", edit().content_type("text/plain")),
        (
            "edit missing name",
            edit().body(r#"{"callbacks":[],"sign_out_addresses":[]}"#),
        ),
        (
            "edit missing callbacks",
            edit().body(r#"{"name":"test-other","sign_out_addresses":[]}"#),
        ),
        ("edit extra field", edit().body(&extra.to_string())),
        ("edit bad name", with("a b", &[CALLBACK])),
        ("edit bad callback", with("test-other", &["canary"])),
        ("edit no callbacks", with("test-other", &[])),
        (
            "delete query",
            query(Call::delete_application(admin, application)),
        ),
        ("delete bad id", Call::delete_application(admin, "canary")),
        ("renewal query", query(Call::renew(admin, application))),
        ("renewal bad id", Call::renew(admin, "canary")),
    ]
}

fn invalid(admin: &str) -> Vec<(&'static str, Call)> {
    let create = || Call::register(admin, "test-other", &[CALLBACK]);
    let with = |callbacks: &[&str]| Call::register(admin, "test-other", callbacks);
    let query = |call: Call| {
        let uri = format!("{}?canary=1", call.uri);
        call.uri(&uri)
    };
    let extra = json!({ "name": "test-other", "callbacks": [CALLBACK], "id": "canary" });
    vec![
        ("list query", query(Call::applications(admin))),
        ("register query", query(create())),
        ("malformed JSON", create().body("{")),
        ("content type", create().content_type("text/plain")),
        ("missing fields", create().body("{}")),
        (
            "missing callbacks",
            create().body(r#"{"name":"test-other"}"#),
        ),
        ("extra field", create().body(&extra.to_string())),
        ("bad name", Call::register(admin, "a b", &[CALLBACK])),
        ("plain http", with(&["http://app-one.kauth.test/cb"])),
        ("wildcard", with(&["https://*.kauth.test/cb"])),
        ("not a URL", with(&["canary"])),
        ("one bad of two", with(&[CALLBACK, "canary"])),
        ("duplicate", with(&[CALLBACK, CALLBACK])),
        ("no callbacks", with(&[])),
    ]
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn only_administrators_manage_applications() {
    let mut fixture = Fixture::new().await;
    let (admin, member) = (fixture.admin.clone(), fixture.member.clone());
    let group_id = group(&mut fixture.raw, "test-group").await;
    let other_group = group(&mut fixture.raw, "test-second").await;
    let application: Uuid = sqlx::query_scalar(
        "INSERT INTO applications (name, callbacks, secret_hash) VALUES ('test-wiki', $1, $2) \
         RETURNING id",
    )
    .bind(vec![CALLBACK])
    .bind(&[0_u8; 32][..])
    .fetch_one(&mut fixture.raw)
    .await
    .expect("application");
    sqlx::query("INSERT INTO application_groups (application_id, group_id) VALUES ($1, $2)")
        .bind(application)
        .bind(group_id)
        .execute(&mut fixture.raw)
        .await
        .expect("assignment");
    let tables = ["applications", "application_groups", "audit_events"];
    let before = fixture.counts(&tables).await;

    let mut refused = Vec::new();
    for call in calls(&admin, application, group_id) {
        refused.push((call.anonymous(), StatusCode::UNAUTHORIZED));
    }
    for call in calls(&member, application, group_id) {
        refused.push((call, StatusCode::FORBIDDEN));
    }
    for origin in [None, Some("https://sub.auth.kauth.test")] {
        // An add of a second group and a removal of the first would both change a row.
        for call in [
            Call::register(&admin, "test-other", &[CALLBACK]),
            Call::edit(&admin, application, "test-other", &[CALLBACK]),
            Call::renew(&admin, application),
            Call::delete_application(&admin, application),
            Call::assignment(Method::PUT, &admin, application, other_group),
            Call::assignment(Method::DELETE, &admin, application, group_id),
        ] {
            refused.push((call.origin(origin), StatusCode::FORBIDDEN));
        }
    }
    // The role is checked before the path is read.
    let anonymous = Call::renew(&admin, "canary").anonymous();
    refused.push((anonymous, StatusCode::UNAUTHORIZED));
    let by_member = Call::edit(&member, "canary", "test-other", &[CALLBACK]);
    refused.push((by_member, StatusCode::FORBIDDEN));
    for (call, expected) in refused {
        let (status, _): (_, Value) = read(call.send(&fixture.router).await).await;
        assert_eq!(status, expected, "{} {}", call.method, call.uri);
    }
    assert_eq!(fixture.counts(&tables).await, before);

    let page = |cookie: Option<&str>| {
        let mut call = Call::new(Method::GET, "", "/applications".to_owned(), "").anonymous();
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

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn sign_out_addresses_are_kept_as_sent_and_at_most_ten() {
    let mut fixture = Fixture::new().await;
    let admin = fixture.admin.clone();
    let numbered = |count: usize| -> Vec<String> {
        (0..count)
            .map(|n| format!("https://app-one.kauth.test/bye/{n}"))
            .collect()
    };
    let register = |addresses: &[String]| {
        Call::register(&admin, "test-wiki", &[CALLBACK]).with_addresses("test-wiki", addresses)
    };
    let (status, _): (_, Value) = read(register(&numbered(11)).send(&fixture.router).await).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let ten = numbered(10);
    let (status, body): (_, Value) = read(register(&ten).send(&fixture.router).await).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(body["application"]["sign_out_addresses"], json!(ten));

    let id = body["application"]["client_id"].as_str().expect("id");
    let bare = ["https://app-one.kauth.test"];
    for addresses in [&bare[..], &bare[..], &[]] {
        let edit = Call::edit(&admin, id, "test-wiki", &[CALLBACK]);
        let edit = edit.with_addresses("test-wiki", addresses);
        let (status, body): (_, Value) = read(edit.send(&fixture.router).await).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["sign_out_addresses"], json!(addresses));
    }
    // The registration and the two edits that changed something.
    assert_eq!(count(&mut fixture.raw, "audit_events").await, 3);
    let events: String = sqlx::query_scalar("SELECT string_agg(e::text, ' ') FROM audit_events e")
        .fetch_one(&mut fixture.raw)
        .await
        .expect("events");
    assert!(!events.contains("kauth.test"));
    fixture.drop_database().await;
}

/// Every `properties.client_secret` in the document.
fn client_secrets<'a>(node: &'a Value, found: &mut Vec<&'a Value>) {
    if let Some(secret) = node["properties"].get("client_secret") {
        found.push(secret);
    }
    match node {
        Value::Object(map) => map.values().for_each(|n| client_secrets(n, found)),
        Value::Array(list) => list.iter().for_each(|n| client_secrets(n, found)),
        _ => {}
    }
}

#[test]
fn the_client_secret_is_documented_once_and_without_a_value() {
    let document: Value = serde_json::from_str(DOCUMENT).expect("document");
    let mut found = Vec::new();
    client_secrets(&document, &mut found);
    assert_eq!(found.len(), 1);
    for keyword in ["example", "examples", "default", "enum", "const"] {
        assert!(found[0].get(keyword).is_none(), "{keyword}");
    }
    let response = &document["paths"][APPLICATIONS]["post"]["responses"]["201"];
    for keyword in ["example", "examples"] {
        assert!(
            response["content"]["application/json"]
                .get(keyword)
                .is_none()
        );
    }
    let schema = &document["components"]["schemas"]["ApplicationRegistrationResponse"];
    assert!(schema.get("example").is_none() && schema.get("examples").is_none());
}
