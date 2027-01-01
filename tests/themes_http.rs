//! The theme operations: contract, refusals and what they leave behind.

mod common;

use std::path::{Path, PathBuf};

use axum::Router;
use axum::http::{Method, StatusCode, header};
use common::contract::{Call, Exercised, conforms, documented};
use common::http::{
    ORIGIN, assert_not_in_audit_api, redis_store, redis_url, router, router_for, signed_in, text,
};
use common::{TestDatabase, theme_audit_rows};
use kauth::domain::{GRAPHITE, NOSTROMO, ORCHARD, POSTER, RIDGE};
use kauth::storage::SharedDependencies;
use serde_json::json;
use sqlx::PgConnection;
use uuid::Uuid;

const PAGE: &str = "synthetic themes";
const THEMES: &str = "/api/v1/themes";
const DEFAULT: &str = "/api/v1/default-theme";
const ASSIGNMENT: &str = "/api/v1/applications/{client_id}/theme";

fn list(cookie: &str) -> Call {
    Call::new(Method::GET, THEMES, THEMES.to_owned(), cookie)
}

fn set_default(cookie: &str, theme: Uuid) -> Call {
    let call = Call::new(Method::PUT, DEFAULT, DEFAULT.to_owned(), cookie);
    call.body(&json!({ "theme_id": theme }).to_string())
}

fn assignment(method: Method, cookie: &str, application: Uuid) -> Call {
    let uri = format!("/api/v1/applications/{application}/theme");
    Call::new(method, ASSIGNMENT, uri, cookie)
}

fn assign(cookie: &str, application: Uuid, theme: Uuid) -> Call {
    let call = assignment(Method::PUT, cookie, application);
    call.body(&json!({ "theme_id": theme }).to_string())
}

/// The three mutations, each of which would change something.
fn mutations(cookie: &str, own: Uuid, other: Uuid) -> [Call; 3] {
    [
        set_default(cookie, GRAPHITE),
        assign(cookie, other, GRAPHITE),
        assignment(Method::DELETE, cookie, own),
    ]
}

/// Default, then the theme of each application.
async fn choices(raw: &mut PgConnection) -> Vec<Option<Uuid>> {
    sqlx::query_scalar(
        "SELECT theme_id FROM (SELECT '' AS name, theme_id FROM default_theme \
         UNION ALL SELECT name, theme_id FROM applications) t ORDER BY name",
    )
    .fetch_all(raw)
    .await
    .expect("choices")
}

async fn application(raw: &mut PgConnection, name: &str, theme: Option<Uuid>) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO applications (name, callbacks, secret_hash, theme_id) \
         VALUES ($1, ARRAY['https://app-one.kauth.test/cb'], $2, $3) RETURNING id",
    )
    .bind(name)
    .bind(&Uuid::new_v4().as_bytes().repeat(2)[..])
    .bind(theme)
    .fetch_one(raw)
    .await
    .expect("application")
}

/// An own theme that was never published.
async fn draft_theme(raw: &mut PgConnection, name: &str) -> Uuid {
    sqlx::query_scalar(
        "WITH theme AS (INSERT INTO themes (name) VALUES ($1) RETURNING id) \
         INSERT INTO theme_versions (theme_id, state) SELECT id, 'draft' FROM theme \
         RETURNING theme_id",
    )
    .bind(name)
    .fetch_one(raw)
    .await
    .expect("draft theme")
}

struct Fixture {
    database: TestDatabase,
    raw: PgConnection,
    router: Router,
    web: PathBuf,
    admin: String,
    member: String,
    own: Uuid,
    other: Uuid,
}

impl Fixture {
    async fn new() -> Self {
        let database = TestDatabase::create().await;
        let store = database.store().await;
        store.migrate().await.expect("migrate");
        let mut raw = database.raw().await;
        let redis = redis_store(&redis_url()).await;
        let (_, admin) = signed_in(&mut raw, "test-admin", true).await;
        let (_, member) = signed_in(&mut raw, "test-member", false).await;
        let own = application(&mut raw, "test-grafana", Some(GRAPHITE)).await;
        let other = application(&mut raw, "test-wiki", None).await;
        let web = std::env::temp_dir().join(format!("kauth-themes-web-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&web).expect("web dir");
        std::fs::write(web.join("themes.html"), PAGE).expect("page");
        Self {
            router: router(store, redis, &web),
            database,
            raw,
            web,
            admin,
            member,
            own,
            other,
        }
    }

    async fn drop_database(self) {
        drop((self.router, self.raw));
        std::fs::remove_dir_all(self.web).expect("web dir");
        self.database.drop_database().await;
    }
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn only_an_administrator_opens_the_themes_page() {
    let fixture = Fixture::new().await;
    let open = |cookie: &str| Call::new(Method::GET, "", "/themes".to_owned(), cookie);

    let page = open(&fixture.admin).send(&fixture.router).await;
    assert_eq!(page.status(), StatusCode::OK);
    assert_eq!(page.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(text(page).await, PAGE);
    let refused = open(&fixture.member).send(&fixture.router).await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    let anonymous = open("").anonymous().send(&fixture.router).await;
    assert_eq!(anonymous.status(), StatusCode::SEE_OTHER);
    assert_eq!(anonymous.headers()[header::LOCATION], "/");
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn refused_mutations_change_nothing() {
    let mut fixture = Fixture::new().await;
    let before = choices(&mut fixture.raw).await;
    let (admin, member) = (fixture.admin.clone(), fixture.member.clone());
    let calls = |cookie: &str| mutations(cookie, fixture.own, fixture.other);
    let mut refused = Vec::new();
    for call in calls(&admin) {
        refused.push((call.clone().anonymous(), StatusCode::UNAUTHORIZED));
        refused.push((call.clone().origin(None), StatusCode::FORBIDDEN));
        let foreign = call.origin(Some("https://sub.auth.example.com"));
        refused.push((foreign, StatusCode::FORBIDDEN));
    }
    refused.extend(calls(&member).map(|call| (call, StatusCode::FORBIDDEN)));
    for (call, status) in refused {
        let response = call.send(&fixture.router).await;
        assert_eq!(response.status(), status, "{} {}", call.method, call.uri);
    }
    assert_eq!(choices(&mut fixture.raw).await, before);
    assert!(theme_audit_rows(&mut fixture.raw).await.is_empty());
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn every_documented_theme_response_is_exercised_and_matches() {
    let logs = common::captured_log();
    let mut fixture = Fixture::new().await;
    let router = fixture.router.clone();
    let (admin, member) = (fixture.admin.clone(), fixture.member.clone());
    let (own, other, unknown) = (fixture.own, fixture.other, Uuid::from_u128(99));
    let mut seen = Exercised::new();
    let ok = StatusCode::OK;
    let done = StatusCode::NO_CONTENT;

    let body = conforms(&router, &mut seen, "list", list(&admin), ok, None).await;
    let builtin = |id, name: &str| json!({ "theme_id": id, "name": name, "state": "built_in" });
    let assigned =
        |id, name: &str, theme| json!({ "client_id": id, "name": name, "theme_id": theme });
    assert_eq!(
        body,
        json!({
            "themes": [
                builtin(NOSTROMO, "nostromo"),
                builtin(GRAPHITE, "graphite"),
                builtin(POSTER, "poster"),
                builtin(ORCHARD, "orchard"),
                builtin(RIDGE, "ridge"),
            ],
            "default_theme_id": NOSTROMO,
            "applications": [
                assigned(own, "test-grafana", Some(GRAPHITE)),
                assigned(other, "test-wiki", None),
            ],
        })
    );
    for call in mutations(&admin, own, other) {
        conforms(&router, &mut seen, "change", call, done, None).await;
    }
    assert_eq!(
        choices(&mut fixture.raw).await,
        [Some(GRAPHITE), None, Some(GRAPHITE)]
    );

    let draft = draft_theme(&mut fixture.raw, "test-draft").await;
    let before = choices(&mut fixture.raw).await;
    for call in [set_default(&admin, draft), assign(&admin, other, draft)] {
        let status = StatusCode::CONFLICT;
        let error = Some("theme_not_published");
        conforms(&router, &mut seen, "draft", call, status, error).await;
    }
    assert_eq!(choices(&mut fixture.raw).await, before);
    let body = conforms(&router, &mut seen, "list", list(&admin), ok, None).await;
    assert_eq!(
        body["themes"][5],
        json!({ "theme_id": draft, "name": "test-draft", "state": "draft" })
    );

    let missing = StatusCode::NOT_FOUND;
    for call in [
        set_default(&admin, unknown),
        assign(&admin, other, unknown),
        assign(&admin, unknown, GRAPHITE),
        assignment(Method::DELETE, &admin, unknown),
    ] {
        conforms(
            &router,
            &mut seen,
            "unknown",
            call,
            missing,
            Some("not_found"),
        )
        .await;
    }
    let bad_path = |method| {
        let uri = "/api/v1/applications/x/theme".to_owned();
        Call::new(method, ASSIGNMENT, uri, &admin)
    };
    for call in [
        list(&admin).uri("/api/v1/themes?page=2"),
        set_default(&admin, GRAPHITE).body("{}"),
        assign(&admin, other, GRAPHITE).body(r#"{"theme_id":null}"#),
        bad_path(Method::PUT).body(&json!({ "theme_id": GRAPHITE }).to_string()),
        bad_path(Method::DELETE),
    ] {
        let status = StatusCode::BAD_REQUEST;
        conforms(
            &router,
            &mut seen,
            "bad",
            call,
            status,
            Some("invalid_request"),
        )
        .await;
    }

    let every = |cookie: &str| {
        let [first, second, third] = mutations(cookie, own, other);
        [list(cookie), first, second, third]
    };
    for call in every(&admin) {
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
    let forbidden = StatusCode::FORBIDDEN;
    for call in every(&member) {
        conforms(
            &router,
            &mut seen,
            "member",
            call,
            forbidden,
            Some("forbidden"),
        )
        .await;
    }
    let down = router_for(
        SharedDependencies::default(),
        ORIGIN,
        Path::new("unused-web-dir"),
    );
    for call in every(&admin) {
        let status = StatusCode::SERVICE_UNAVAILABLE;
        conforms(&down, &mut seen, "down", call, status, Some("unavailable")).await;
    }
    let mut expected = documented(THEMES);
    // The other theme operations are exercised in theme_code_http.rs.
    expected.retain(|(path, method, _)| path == THEMES && method == "get");
    expected.extend(documented(DEFAULT));
    expected.extend(documented(ASSIGNMENT));
    assert_eq!(seen, expected);

    let secrets = [unknown.to_string(), "@font-face".to_owned()];
    let secrets: Vec<&str> = secrets.iter().map(String::as_str).collect();
    let operation = "default_theme_change";
    assert_not_in_audit_api(&router, &mut fixture.raw, operation, &secrets).await;
    let written = String::from_utf8(logs.lock().expect("log lock").clone()).expect("log");
    assert!(!written.contains("@font-face"));
    fixture.drop_database().await;
}
