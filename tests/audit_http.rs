mod common;

use std::path::PathBuf;

use axum::Router;
use axum::http::{Method, StatusCode, header};
use common::contract::{Call, DOCUMENT, Exercised, conforms, documented};
use common::http::{ORIGIN, redis_store, redis_url, router, router_for, signed_in, text};
use common::{TestDatabase, execute};
use kauth::domain::AuditOperation;
use kauth::storage::SharedDependencies;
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
    assert_eq!(documented, &json!(known));
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn every_documented_audit_response_is_exercised_and_matches() {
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
         target_account_id, group_id, application_id, passkey_id, session_id) \
         SELECT 'group_create', 'success', 'account', actor.id, target.id, \
         '00000000-0000-0000-0000-000000000003', '00000000-0000-0000-0000-000000000004', \
         '00000000-0000-0000-0000-000000000005', '00000000-0000-0000-0000-000000000006' \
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
        "group_id": fixed(3), "group_name": "test-group",
        "application_id": fixed(4), "application_name": "test-application",
        "passkey_id": fixed(5), "session_id": fixed(6),
    });
    assert_eq!(full, expected);
    assert_eq!(first["events"][1]["reason"], "test_reason");
    let query = format!("?before={}&operation=sign_in", first["next_before"]);
    let call = events(&admin, &query);
    let last = conforms(&router, &mut seen, "last", call, ok, None).await;
    assert_eq!(last["events"].as_array().expect("events").len(), 2);
    assert_eq!(last["next_before"], Value::Null);

    for query in ["?before=0", "?user=x", "?operation=unknown"] {
        let call = events(&admin, query);
        let status = StatusCode::BAD_REQUEST;
        let error = Some("invalid_request");
        conforms(&router, &mut seen, query, call, status, error).await;
    }
    let call = events(&admin, "").anonymous();
    let status = StatusCode::UNAUTHORIZED;
    let error = Some("unauthenticated");
    conforms(&router, &mut seen, "anonymous", call, status, error).await;
    let call = events(&member, "?before=0");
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
