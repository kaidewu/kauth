//! Drift between `openapi.json` and the router, and the session operations.

mod common;

use std::collections::BTreeSet;
use std::path::Path;

use axum::Router;
use axum::http::{Method, StatusCode};
use common::contract::{Call, DOCUMENT, Exercised, conforms, documented};
use common::http::{ORIGIN, redis_store, redis_url, router, router_for, signed_in};
use common::{TestDatabase, execute};
use kauth::storage::SharedDependencies;
use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;

const SESSION: &str = "/api/v1/session";
const UNDOCUMENTED: [&str; 6] = [
    "/api/v1/openapi.json",
    "/api/v1/sign-out",
    "/api/v1/sign-in/options",
    "/api/v1/sign-in/credential",
    "/api/v1/enrollment/options",
    "/api/v1/enrollment/credential",
];
const PERSONAL: &str = "/api/v1/passkeys";
const TESTED: [&str; 7] = [
    SESSION,
    "/api/v1/accounts",
    "/api/v1/groups",
    "/api/v1/applications",
    "/api/v1/audit-events",
    "/api/v1/themes",
    "/api/v1/default-theme",
];

fn paths() -> serde_json::Map<String, Value> {
    let document: Value = serde_json::from_str(DOCUMENT).expect("document");
    document["paths"].as_object().expect("paths").clone()
}

/// Each `{parameter}` replaced with the nil id.
fn concrete(path: &str) -> String {
    let nil = Uuid::nil().to_string();
    let segments = path.split('/');
    let segments = segments.map(|s| if s.starts_with('{') { &nil } else { s });
    segments.collect::<Vec<_>>().join("/")
}

/// A call outside `conforms`, so it needs no template; `Origin` is always sent.
fn call(method: Method, path: &str, cookie: Option<&str>) -> Call {
    let mut call = Call::new(method, "", concrete(path), "").origin(Some(ORIGIN));
    call.cookie = cookie.map(str::to_owned);
    call
}

fn unconnected() -> Router {
    let web = Path::new("unused-web-dir");
    router_for(SharedDependencies::default(), ORIGIN, web)
}

#[test]
fn documented_paths_are_the_routed_ones() {
    let sources = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/api");
    let mut routed = BTreeSet::new();
    for entry in std::fs::read_dir(sources).expect("src/api") {
        let path = entry.expect("entry").path();
        if path.extension().is_none_or(|extension| extension != "rs") {
            continue;
        }
        let source = std::fs::read_to_string(path).expect("source");
        let source: String = source.split_whitespace().collect();
        let literals = source.split(".route(\"").skip(1);
        let literals = literals.filter_map(|rest| rest.split('"').next());
        routed.extend(
            literals
                .filter(|literal| literal.starts_with("/api/v1/"))
                .map(str::to_owned),
        );
    }
    for exception in UNDOCUMENTED {
        assert!(routed.remove(exception), "{exception} is not routed");
    }
    routed.retain(|path| !path.starts_with(PERSONAL));
    let documented: BTreeSet<String> = paths().keys().cloned().collect();
    assert_eq!(routed, documented);
    for path in documented {
        assert!(
            TESTED.iter().any(|prefix| path.starts_with(prefix)),
            "{path} has no contract test"
        );
    }
}

#[tokio::test]
async fn documented_methods_are_the_routed_ones() {
    let router = unconnected();
    let methods = [
        Method::GET,
        Method::POST,
        Method::PUT,
        Method::DELETE,
        Method::PATCH,
    ];
    for (path, operations) in paths() {
        for method in methods.clone() {
            let response = call(method.clone(), &path, None).send(&router).await;
            let unrouted = matches!(
                response.status(),
                StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED
            );
            let name = method.as_str().to_lowercase();
            let documented = operations.get(name).is_some();
            assert_eq!(unrouted, !documented, "{method} {path}");
        }
    }
}

/// Every row of every table; reading a session legitimately moves `last_used_at`.
async fn snapshot(raw: &mut PgConnection) -> Vec<(String, String)> {
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT table_name::text FROM information_schema.tables \
         WHERE table_schema = 'public' ORDER BY 1",
    )
    .fetch_all(&mut *raw)
    .await
    .expect("tables");
    let mut all = Vec::new();
    for table in tables {
        let rows = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT coalesce(string_agg(row, ',' ORDER BY row), '') FROM \
             (SELECT (to_jsonb(t) - 'last_used_at')::text AS row FROM \"{table}\" t) rows"
        )))
        .fetch_one(&mut *raw)
        .await
        .expect("rows");
        all.push((table, rows));
    }
    all
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn only_administrators_may_call_the_management_operations() {
    let database = TestDatabase::create().await;
    let store = database.store().await;
    store.migrate().await.expect("migrate");
    let mut raw = database.raw().await;
    let redis = redis_store(&redis_url()).await;
    let router = router(store, redis, Path::new("unused-web-dir"));
    let (_, member) = signed_in(&mut raw, "test-member", false).await;
    execute(&mut raw, "INSERT INTO groups (name) VALUES ('test-group')").await;
    let before = snapshot(&mut raw).await;

    let mut operations = 0;
    for (path, methods) in paths() {
        if path == SESSION {
            continue;
        }
        for name in methods.as_object().expect("operations").keys() {
            let method = Method::from_bytes(name.to_uppercase().as_bytes()).expect("method");
            for (cookie, status) in [
                (None, StatusCode::UNAUTHORIZED),
                (Some(member.as_str()), StatusCode::FORBIDDEN),
            ] {
                let response = call(method.clone(), &path, cookie).send(&router).await;
                assert_eq!(response.status(), status, "{method} {path}");
            }
            operations += 1;
        }
    }
    assert!(operations > 10, "{operations}");
    assert_eq!(snapshot(&mut raw).await, before);
    drop((router, raw));
    database.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn every_documented_session_response_is_exercised_and_matches() {
    let database = TestDatabase::create().await;
    let store = database.store().await;
    store.migrate().await.expect("migrate");
    let mut raw = database.raw().await;
    let redis = redis_store(&redis_url()).await;
    let router = router(store, redis, Path::new("unused-web-dir"));
    let down = unconnected();
    let (_, admin) = signed_in(&mut raw, "test-admin", true).await;
    let mut seen = Exercised::new();
    let read = || Call::new(Method::GET, SESSION, SESSION.to_owned(), &admin);
    let end = || Call::new(Method::DELETE, SESSION, SESSION.to_owned(), &admin);
    let query = "/api/v1/session?x=1";

    let call = read();
    let body = conforms(&router, &mut seen, "read", call, StatusCode::OK, None).await;
    assert_eq!(body["username"], "test-admin");
    for (name, router, call, status, error) in [
        (
            "read query",
            &router,
            read().uri(query),
            400,
            "invalid_request",
        ),
        (
            "read anonymous",
            &router,
            read().anonymous(),
            401,
            "unauthenticated",
        ),
        ("read down", &down, read(), 503, "unavailable"),
        (
            "end query",
            &router,
            end().uri(query),
            400,
            "invalid_request",
        ),
        ("end origin", &router, end().origin(None), 403, "forbidden"),
        ("end down", &down, end(), 503, "unavailable"),
    ] {
        let status = StatusCode::from_u16(status).expect("status");
        conforms(router, &mut seen, name, call, status, Some(error)).await;
    }
    for (name, call) in [("end", end()), ("end again", end().anonymous())] {
        let done = StatusCode::NO_CONTENT;
        conforms(&router, &mut seen, name, call, done, None).await;
    }

    assert_eq!(seen, documented(SESSION));
    drop((router, raw));
    database.drop_database().await;
}
