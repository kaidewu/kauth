mod common;

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use axum::Router;
use axum::http::{Method, StatusCode, header};
use common::contract::{Call, DOCUMENT, Exercised, conforms, documented};
use common::http::{ORIGIN, redis_store, redis_url, router, router_for, signed_in, text};
use common::{TestDatabase, captured_log, count, execute};
use kauth::domain::AuditOperation;
use kauth::services::AuditService;
use kauth::storage::{Dependencies, SharedDependencies};
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

const EVENTS: &str = "/api/v1/audit-events";
const PAGE: &str = "synthetic audit";

fn events(cookie: &str, query: &str) -> Call {
    let uri = format!("{EVENTS}{query}");
    Call::new(Method::GET, EVENTS, uri, cookie)
}

struct Fixture {
    database: TestDatabase,
    raw: PgConnection,
    router: Router,
    web: PathBuf,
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
        let web = std::env::temp_dir().join(format!("kauth-audit-web-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&web).expect("web dir");
        std::fs::write(web.join("audit.html"), PAGE).expect("page");
        let (_, admin) = signed_in(&mut raw, "test-admin", true).await;
        let (_, member) = signed_in(&mut raw, "test-member", false).await;
        Self {
            router: router(store, redis, &web),
            database,
            raw,
            web,
            admin,
            member,
        }
    }

    async fn drop_database(self) {
        drop((self.router, self.raw));
        std::fs::remove_dir_all(self.web).expect("web dir");
        self.database.drop_database().await;
    }
}

#[test]
fn the_documented_operations_are_the_stored_ones() {
    let document: Value = serde_json::from_str(DOCUMENT).expect("document");
    let documented = &document["components"]["schemas"]["AuditOperation"]["enum"];
    let known = AuditOperation::ALL.map(AuditOperation::as_str);
    assert_eq!(documented, &json!(known.as_slice()));
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn every_documented_audit_response_is_exercised_and_matches() {
    let log = captured_log();
    let mut fixture = Fixture::new().await;
    let (admin, member) = (fixture.admin.clone(), fixture.member.clone());
    let router = fixture.router.clone();
    let mut seen = Exercised::new();
    let ok = StatusCode::OK;

    let call = events(&admin, "");
    let empty = conforms(&router, &mut seen, "empty", call, ok, None).await;
    assert_eq!(empty, json!({ "events": [], "next_before": null }));

    execute(
        &mut fixture.raw,
        "INSERT INTO audit_events (operation, outcome, actor_kind, reason) \
         SELECT 'sign_in', 'denied', 'unauthenticated', 'test_reason' \
         FROM generate_series(1, 51); \
         INSERT INTO groups (id, name) VALUES \
         ('00000000-0000-0000-0000-000000000003', 'test-group'); \
         INSERT INTO applications (id, name, callbacks, secret_hash) VALUES \
         ('00000000-0000-0000-0000-000000000004', 'test-application', \
         '{https://test.invalid/callback}', decode(repeat('00', 32), 'hex')); \
         INSERT INTO audit_events (operation, outcome, actor_kind, actor_account_id, \
         target_account_id, group_id, application_id, passkey_id, session_id, theme_id) \
         SELECT 'group_create', 'success', 'account', actor.id, target.id, \
         '00000000-0000-0000-0000-000000000003', '00000000-0000-0000-0000-000000000004', \
         '00000000-0000-0000-0000-000000000005', '00000000-0000-0000-0000-000000000006', \
         '00000000-0000-4000-8000-000000000002' \
         FROM accounts actor, accounts target \
         WHERE actor.username = 'test-admin' AND target.username = 'test-member'",
    )
    .await;
    let ids: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM accounts ORDER BY username")
        .fetch_all(&mut fixture.raw)
        .await
        .expect("account ids");
    let call = events(&admin, "");
    let first = conforms(&router, &mut seen, "first", call, ok, None).await;
    assert_eq!(first["events"].as_array().expect("events").len(), 50);
    let mut full = first["events"][0].clone();
    let fields = full.as_object_mut().expect("event");
    assert!(fields.remove("occurred_at").is_some());
    let fixed = |id: u128| Uuid::from_u128(id);
    let expected = json!({
        "id": 52, "operation": "group_create", "outcome": "success", "reason": null,
        "actor_kind": "account", "actor_id": ids[0], "actor_username": "test-admin",
        "target_account_id": ids[1], "target_username": "test-member",
        "group_id": fixed(3), "group_name": "test-group", "group_deleted": false,
        "application_id": fixed(4), "application_name": "test-application",
        "application_deleted": false,
        "passkey_id": fixed(5), "session_id": fixed(6),
        "theme_id": kauth::domain::GRAPHITE, "theme_name": "graphite", "theme_deleted": false,
    });
    assert_eq!(full, expected);
    assert_eq!(first["events"][1]["reason"], "test_reason");
    let query = format!("?before={}&operation=sign_in", first["next_before"]);
    let call = events(&admin, &query);
    let last = conforms(&router, &mut seen, "last", call, ok, None).await;
    assert_eq!(last["events"].as_array().expect("events").len(), 2);
    assert_eq!(last["next_before"], Value::Null);

    execute(
        &mut fixture.raw,
        "INSERT INTO deleted_names (kind, id, name) VALUES \
         ('group', '00000000-0000-0000-0000-000000000007', 'test-deleted'); \
         INSERT INTO audit_events (operation, outcome, actor_kind, group_id) VALUES \
         ('group_delete', 'success', 'operator', '00000000-0000-0000-0000-000000000007')",
    )
    .await;
    let call = events(&admin, "?operation=group_delete");
    let deleted = conforms(&router, &mut seen, "deleted", call, ok, None).await;
    assert_eq!(deleted["events"][0]["group_name"], "test-deleted");
    assert_eq!(deleted["events"][0]["group_deleted"], true);

    execute(
        &mut fixture.raw,
        "INSERT INTO deleted_names (kind, id, name) VALUES \
         ('application', '00000000-0000-0000-0000-000000000008', 'test-removed'); \
         INSERT INTO audit_events (operation, outcome, actor_kind, application_id) VALUES \
         ('application_delete', 'success', 'operator', '00000000-0000-0000-0000-000000000008')",
    )
    .await;
    let call = events(&admin, "?operation=application_delete");
    let removed = conforms(&router, &mut seen, "removed", call, ok, None).await;
    assert_eq!(removed["events"][0]["application_name"], "test-removed");
    assert_eq!(removed["events"][0]["application_deleted"], true);

    execute(
        &mut fixture.raw,
        "INSERT INTO deleted_names (kind, id, name) VALUES \
         ('theme', '00000000-0000-0000-0000-000000000009', 'test-discarded'); \
         INSERT INTO audit_events (operation, outcome, actor_kind, theme_id) VALUES \
         ('theme_delete', 'success', 'operator', '00000000-0000-0000-0000-000000000009')",
    )
    .await;
    let call = events(&admin, "?operation=theme_delete");
    let discarded = conforms(&router, &mut seen, "discarded", call, ok, None).await;
    assert_eq!(discarded["events"][0]["theme_name"], "test-discarded");
    assert_eq!(discarded["events"][0]["theme_deleted"], true);

    let filtered = [
        (format!("?account_id={}", ids[0]), vec![52]),
        (format!("?account_id={}", ids[1]), vec![52]),
        (format!("?group_id={}", fixed(3)), vec![52]),
        (format!("?application_id={}", fixed(4)), vec![52]),
        (format!("?group_id={}&operation=sign_in", fixed(3)), vec![]),
        // Deleted: the two events added above.
        (format!("?group_id={}", fixed(7)), vec![53]),
        (format!("?application_id={}", fixed(8)), vec![54]),
        (format!("?account_id={}", fixed(7)), vec![]),
    ];
    for (query, expected) in filtered {
        let call = events(&admin, &query);
        let page = conforms(&router, &mut seen, &query, call, ok, None).await;
        let found: Vec<i64> = page["events"]
            .as_array()
            .expect("events")
            .iter()
            .filter_map(|event| event["id"].as_i64())
            .collect();
        assert_eq!(found, expected, "{query}");
    }
    let unlogged = Uuid::new_v4();
    let call = events(&admin, &format!("?group_id={unlogged}"));
    conforms(&router, &mut seen, "not logged", call, ok, None).await;
    let lines = String::from_utf8(log.lock().expect("log lock").clone()).expect("utf-8");
    assert!(lines.contains(r#""route":"audit_events""#));
    assert!(!lines.contains(&unlogged.to_string()));

    let two = format!("?group_id={}&application_id={}", fixed(3), fixed(4));
    let twice = format!("?account_id={}&account_id={}", ids[0], ids[0]);
    for query in [
        "?before=0",
        "?user=x",
        "?operation=unknown",
        "?group_id=test",
        &two,
        &twice,
    ] {
        let call = events(&admin, query);
        let status = StatusCode::BAD_REQUEST;
        let error = Some("invalid_request");
        conforms(&router, &mut seen, query, call, status, error).await;
    }
    let call = events(&admin, "").anonymous();
    let status = StatusCode::UNAUTHORIZED;
    let error = Some("unauthenticated");
    conforms(&router, &mut seen, "anonymous", call, status, error).await;
    let call = events(&member, "?group_id=test");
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

    let down = router_for(SharedDependencies::default(), ORIGIN, &fixture.web);
    let unavailable = StatusCode::SERVICE_UNAVAILABLE;
    let error = Some("unavailable");
    let call = events(&admin, "");
    conforms(&down, &mut seen, "down", call, unavailable, error).await;
    // The session still reads, so this failure is the event query's own.
    execute(&mut fixture.raw, "ALTER TABLE audit_events RENAME TO moved").await;
    let call = events(&admin, "");
    conforms(&router, &mut seen, "no table", call, unavailable, error).await;

    assert_eq!(seen, documented(EVENTS));
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn the_page_is_for_administrators() {
    let fixture = Fixture::new().await;
    let page = |cookie: &str| Call::new(Method::GET, "", "/audit".to_owned(), cookie);

    let response = page(&fixture.admin).send(&fixture.router).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(text(response).await, PAGE);

    let call = page(&fixture.admin).anonymous();
    let response = call.send(&fixture.router).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()[header::LOCATION], "/");

    let response = page(&fixture.member).send(&fixture.router).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(text(response).await, r#"{"error":"forbidden"}"#);
    fixture.drop_database().await;
}

/// The fields of each line about expiry, after the first `from` bytes of the log.
fn expiry_lines(log: &Mutex<Vec<u8>>, from: usize) -> Vec<Value> {
    let bytes = log.lock().expect("log lock")[from..].to_vec();
    String::from_utf8(bytes)
        .expect("utf-8")
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).expect("log line")["fields"].clone())
        .filter(|fields| {
            let event = fields["event"].as_str().unwrap_or_default();
            event.starts_with("audit_expir") || event.starts_with("audit_events_exp")
        })
        .collect()
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn expiry_runs_in_batches_and_a_failure_waits_for_the_next_run() {
    let log = captured_log();
    let database = TestDatabase::create().await;
    let postgres = database.store().await;
    postgres.migrate().await.expect("migrate");
    let mut raw = database.raw().await;
    let redis = redis_store(&redis_url()).await;
    let dependencies = Arc::new(OnceLock::from(Dependencies { postgres, redis }));
    let audit = AuditService::new(dependencies);
    let mark = || log.lock().expect("log lock").len();

    execute(
        &mut raw,
        "INSERT INTO audit_events (occurred_at, operation, outcome, actor_kind, group_id) \
         SELECT now() - interval '366 days', 'group_delete', 'success', 'operator', \
         '00000000-0000-0000-0000-000000000007' FROM generate_series(1, 2001); \
         INSERT INTO deleted_names (kind, id, name) VALUES \
         ('group', '00000000-0000-0000-0000-000000000007', 'test-gone')",
    )
    .await;
    let from = mark();
    audit.expire().await;
    assert_eq!(count(&mut raw, "audit_events").await, 0);
    assert_eq!(count(&mut raw, "deleted_names").await, 0);
    let expected = json!({ "event": "audit_events_expired", "deleted": 2001, "names": 1 });
    assert_eq!(expiry_lines(&log, from), [expected]);
    let written = String::from_utf8(log.lock().expect("log lock")[from..].to_vec()).expect("utf-8");
    assert!(!written.contains("test-gone"));
    assert!(!written.contains("00000000-0000-0000-0000-000000000007"));

    // Left by a run that failed after its batches: no event is deleted now.
    execute(
        &mut raw,
        "INSERT INTO deleted_names (kind, id, name) VALUES \
         ('application', '00000000-0000-0000-0000-000000000008', 'test-left')",
    )
    .await;
    let from = mark();
    audit.expire().await;
    assert_eq!(count(&mut raw, "deleted_names").await, 0);
    let expected = json!({ "event": "audit_events_expired", "deleted": 0, "names": 1 });
    assert_eq!(expiry_lines(&log, from), [expected]);

    execute(
        &mut raw,
        "INSERT INTO audit_events (occurred_at, operation, outcome, actor_kind) VALUES \
         (now() - interval '366 days', 'sign_in', 'success', 'operator'); \
         ALTER TABLE audit_events RENAME TO moved",
    )
    .await;
    let from = mark();
    audit.expire().await;
    let lines = expiry_lines(&log, from);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["event"], "audit_expiry_failed");
    assert_eq!(lines[0]["deleted"], 0);
    assert!(lines[0]["kind"].is_string());

    execute(&mut raw, "ALTER TABLE moved RENAME TO audit_events").await;
    let from = mark();
    audit.expire().await;
    assert_eq!(count(&mut raw, "audit_events").await, 0);
    assert_eq!(expiry_lines(&log, from)[0]["deleted"], 1);

    drop((audit, raw));
    database.drop_database().await;
}
