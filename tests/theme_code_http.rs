//! The operations on one theme: contract, body limits, retired addresses and what they leave.

mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use common::contract::{Call, Exercised, conforms, documented, read};
use common::http::{
    ORIGIN, assert_not_in_audit_api, redis_store, redis_url, router, router_for, signed_in, text,
};
use common::{TestDatabase, captured_log};
use kauth::domain::{GRAPHITE, NOSTROMO};
use kauth::storage::SharedDependencies;
use serde_json::{Value, json};
use sqlx::{Connection, PgConnection};
use tokio::task::JoinSet;
use tower::ServiceExt;
use uuid::Uuid;

const THEMES: &str = "/api/v1/themes";
const THEME: &str = "/api/v1/themes/{theme_id}";
const FILE: &str = "/api/v1/themes/{theme_id}/files/{file}";
const PUBLICATION: &str = "/api/v1/themes/{theme_id}/publication";
const DRAFT: &str = "/api/v1/themes/{theme_id}/draft";
const PREVIEW: &str = "/api/v1/themes/{theme_id}/preview/{page}";
const OCTETS: &str = "application/octet-stream";
const LAYOUT: &str = "<main>{{sign-in}}</main>";
const MEGABYTE: usize = 1024 * 1024;

fn preview(cookie: &str, theme: Uuid, base: Uuid, page: &str) -> Call {
    let uri = format!("{THEMES}/{theme}/preview/{page}?base={base}");
    Call::new(Method::GET, PREVIEW, uri, cookie)
}

fn create(cookie: &str, name: &str, copy_of: Uuid) -> Call {
    let call = Call::new(Method::POST, THEMES, THEMES.to_owned(), cookie);
    call.body(&json!({ "name": name, "copy_of": copy_of }).to_string())
}

fn show(cookie: &str, theme: Uuid) -> Call {
    let uri = format!("{THEMES}/{theme}");
    Call::new(Method::GET, THEME, uri, cookie)
}

fn save(cookie: &str, theme: Uuid, base: Uuid, file: &str, body: &str) -> Call {
    let uri = format!("{THEMES}/{theme}/files/{file}?base={base}");
    let call = Call::new(Method::PUT, FILE, uri, cookie);
    call.content_type(OCTETS).body(body)
}

fn remove(cookie: &str, theme: Uuid, base: Uuid, file: &str) -> Call {
    let uri = format!("{THEMES}/{theme}/files/{file}?base={base}");
    Call::new(Method::DELETE, FILE, uri, cookie)
}

fn publish(cookie: &str, theme: Uuid, base: Uuid) -> Call {
    let uri = format!("{THEMES}/{theme}/publication?base={base}");
    Call::new(Method::POST, PUBLICATION, uri, cookie)
}

fn discard(cookie: &str, theme: Uuid, base: Uuid) -> Call {
    let uri = format!("{THEMES}/{theme}/draft?base={base}");
    Call::new(Method::DELETE, DRAFT, uri, cookie)
}

fn uuid(value: &Value) -> Uuid {
    value.as_str().expect("string").parse().expect("uuid")
}

/// (operation, outcome, reason) of what was done to own themes.
async fn events(raw: &mut PgConnection) -> Vec<(String, String, Option<String>)> {
    sqlx::query_as(
        "SELECT operation, outcome, reason FROM audit_events \
         WHERE operation LIKE 'theme\\_%' ORDER BY id",
    )
    .fetch_all(raw)
    .await
    .expect("events")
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
        let (_, admin) = signed_in(&mut raw, "test-admin", true).await;
        let (_, member) = signed_in(&mut raw, "test-member", false).await;
        let web = std::env::temp_dir().join(format!("kauth-theme-code-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&web).expect("web dir");
        Self {
            router: router(store, redis, &web),
            database,
            raw,
            web,
            admin,
            member,
        }
    }

    /// A draft copied from a built-in theme.
    async fn draft(&self, name: &str) -> (Uuid, Uuid) {
        let response = create(&self.admin, name, GRAPHITE).send(&self.router).await;
        let (status, body) = read(response).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        (uuid(&body["theme_id"]), uuid(&body["version"]))
    }

    /// The status and body of an accepted or refused change.
    async fn send(&self, call: Call) -> (StatusCode, Value) {
        read(call.send(&self.router).await).await
    }

    async fn served(&self, version: Uuid) -> StatusCode {
        let path = format!("/theme-files/{version}/theme.css");
        let request = Request::get(path).body(Body::empty()).expect("request");
        let response = self.router.clone().oneshot(request).await;
        response.expect("response").status()
    }

    async fn drop_database(self) {
        drop((self.router, self.raw));
        std::fs::remove_dir_all(self.web).expect("web dir");
        self.database.drop_database().await;
    }
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn the_settings_of_a_theme_are_read_back_and_only_colours_and_a_radius_are_taken() {
    let fixture = Fixture::new().await;
    let (theme, first) = fixture.draft("test-copy").await;
    let admin = fixture.admin.as_str();
    let pair = |light: Value, dark: Value| json!({ "light": light, "dark": dark });
    let unset = || pair(Value::Null, Value::Null);

    let saved = r##"{"name":"harbor","tokens":{"accent-ink":{"dark":"#0a0b0c"},"radius":24}}"##;
    let (ok, body) = fixture
        .send(save(admin, theme, first, "theme.json", saved))
        .await;
    assert_eq!(ok, StatusCode::OK, "{body}");
    let version = uuid(&body["version"]);
    let expected = json!({
        "name": "harbor", "bg": unset(), "ink": unset(), "accent": unset(),
        "accent_ink": pair(Value::Null, json!("#0a0b0c")), "field": unset(), "radius": 24,
    });
    let (_, body) = fixture.send(show(admin, theme)).await;
    assert_eq!(body["settings"], expected);

    for refused in [
        r##"{"tokens":{"bg":{"light":"red"}}}"##,
        r##"{"tokens":{"bg":{"light":"rgb(0,0,0)"}}}"##,
        r##"{"tokens":{"bg":{"light":"#fff"}}}"##,
        r##"{"tokens":{"bg":{"light":"#000000;}a{"}}}"##,
        r##"{"tokens":{"radius":25}}"##,
        r##"{"tokens":{"radius":-1}}"##,
        r##"{"tokens":{"radius":1.5}}"##,
    ] {
        let call = save(admin, theme, version, "theme.json", refused);
        let (status, body) = fixture.send(call).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
        assert_eq!(body, json!({ "error": "theme_json_refused" }), "{refused}");
    }

    let copy = create(admin, "test-another", theme);
    let (status, body) = fixture.send(copy).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (_, body) = fixture.send(show(admin, uuid(&body["theme_id"]))).await;
    assert_eq!(body["settings"], expected);

    let basics = async |version: Uuid| {
        let path = format!("/theme-files/{version}/basics.css");
        let request = Request::get(path).body(Body::empty()).expect("request");
        let response = fixture.router.clone().oneshot(request).await;
        response.expect("response").status()
    };
    assert_eq!(basics(version).await, StatusCode::OK);
    let next = save(
        admin,
        theme,
        version,
        "theme.json",
        r#"{"tokens":{"radius":1}}"#,
    );
    let (_, body) = fixture.send(next).await;
    assert_eq!(basics(version).await, StatusCode::NOT_FOUND);
    assert_eq!(basics(uuid(&body["version"])).await, StatusCode::OK);
    fixture.drop_database().await;
}

/// Each of the six operations, each of which would change or answer something.
fn operations(cookie: &str, theme: Uuid, version: Uuid) -> [Call; 6] {
    [
        create(cookie, "test-another", GRAPHITE),
        show(cookie, theme),
        save(cookie, theme, version, "theme.css", "a {}"),
        remove(cookie, theme, version, "logo.png"),
        publish(cookie, theme, version),
        discard(cookie, theme, version),
    ]
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn every_documented_response_is_exercised_and_matches() {
    let logs = captured_log();
    let mut fixture = Fixture::new().await;
    let router = fixture.router.clone();
    let (admin, member) = (fixture.admin.clone(), fixture.member.clone());
    let unknown = Uuid::from_u128(99);
    let mut seen = Exercised::new();
    macro_rules! check {
        ($call:expr, $status:expr, $error:expr) => {
            conforms(&router, &mut seen, "theme", $call, $status, $error).await
        };
    }
    let ok = StatusCode::OK;
    let done = StatusCode::NO_CONTENT;
    let conflict = StatusCode::CONFLICT;

    let call = create(&admin, "  test-copy \n", GRAPHITE);
    let body = check!(call, StatusCode::CREATED, None);
    let (theme, first) = (uuid(&body["theme_id"]), uuid(&body["version"]));

    let body = check!(show(&admin, theme), ok, None);
    assert_eq!(body["name"], "test-copy");
    assert_eq!(body["state"], "draft");
    assert_eq!(body["version"], first.to_string());
    assert_eq!(body["scene_js"], "");
    let files = body["files"].as_array().expect("files");
    assert!(files.iter().any(|file| file["name"] == "login.html"));
    let built_in = check!(show(&admin, NOSTROMO), ok, None);
    assert_eq!(built_in["state"], "built_in");
    let size = built_in["scene_js"].as_str().expect("scene").len();
    assert!(size > 0);
    let files = built_in["files"].as_array().expect("files");
    let scene = json!({ "name": "scene.js", "size": size });
    assert!(files.contains(&scene), "{files:?}");

    let secret = "secretword";
    let layout = format!("<main class=\"{secret}\">{{{{sign-in}}}}</main>");
    let body = check!(save(&admin, theme, first, "login.html", &layout), ok, None);
    assert_eq!(body["state"], "draft");
    let second = uuid(&body["version"]);
    assert_ne!(first, second);

    let faulty = format!("<{secret}></{secret}>");
    let body = check!(save(&admin, theme, second, "login.html", &faulty), ok, None);
    let third = uuid(&body["version"]);
    let status = StatusCode::UNPROCESSABLE_ENTITY;
    let body = check!(publish(&admin, theme, third), status, Some("theme_faulty"));
    let element = json!({ "file": "login.html", "line": 1, "fault": "element", "detail": secret });
    assert!(
        body["faults"]
            .as_array()
            .expect("faults")
            .contains(&element)
    );

    // A name of 900 KB is not repeated.
    let huge = format!("<{}>", "a".repeat(900_000));
    let body = check!(save(&admin, theme, third, "login.html", &huge), ok, None);
    let fourth = uuid(&body["version"]);
    let body = check!(publish(&admin, theme, fourth), status, Some("theme_faulty"));
    assert!(body.to_string().len() < 2_000);

    let body = check!(save(&admin, theme, fourth, "login.html", LAYOUT), ok, None);
    let fifth = uuid(&body["version"]);
    check!(publish(&admin, theme, fifth), done, None);
    check!(publish(&admin, theme, fifth), done, None);
    check!(discard(&admin, theme, fifth), done, None);
    let css = format!("a::after {{ content: '{secret}' }}");
    let body = check!(save(&admin, theme, fifth, "theme.css", &css), ok, None);
    assert_eq!(body["state"], "changed");
    let sixth = uuid(&body["version"]);
    let script = format!("// {secret}");
    let body = check!(save(&admin, theme, sixth, "scene.js", &script), ok, None);
    let base = uuid(&body["version"]);
    let body = check!(show(&admin, theme), ok, None);
    assert_eq!(body["login_html"], LAYOUT);
    assert_eq!(body["theme_css"], css);
    assert_eq!(body["scene_js"], script);
    let body = check!(save(&admin, theme, base, "scene.js", ""), ok, None);
    let base = uuid(&body["version"]);
    let body = check!(show(&admin, theme), ok, None);
    assert_eq!(body["scene_js"], "");
    assert!(!body["files"].to_string().contains("scene.js"));
    // A theme with changes can still be chosen.
    let call = Call::new(Method::PUT, "", "/api/v1/default-theme".to_owned(), &admin);
    let call = call.body(&json!({ "theme_id": theme }).to_string());
    assert_eq!(call.send(&router).await.status(), done);
    check!(discard(&admin, theme, base), done, None);
    let sixth = base;
    let body = check!(show(&admin, theme), ok, None);
    assert_eq!(body["state"], "published");
    assert_eq!(body["version"], fifth.to_string());

    let changed = Some("theme_changed");
    let built = Some("theme_built_in");
    check!(
        save(&admin, theme, sixth, "theme.css", "a {}"),
        conflict,
        changed
    );
    check!(publish(&admin, theme, first), conflict, changed);
    check!(discard(&admin, theme, unknown), conflict, changed);
    check!(
        save(&admin, GRAPHITE, first, "theme.css", "a {}"),
        conflict,
        built
    );
    check!(publish(&admin, GRAPHITE, first), conflict, built);
    check!(discard(&admin, GRAPHITE, first), conflict, built);
    let call = create(&admin, "TEST-COPY", theme);
    check!(call, conflict, Some("theme_name_taken"));

    let missing = StatusCode::NOT_FOUND;
    let mut calls = operations(&admin, unknown, first).to_vec();
    calls[0] = create(&admin, "test-another", unknown);
    for call in calls {
        check!(call, missing, Some("not_found"));
    }

    let bad = StatusCode::BAD_REQUEST;
    let invalid = Some("invalid_request");
    let without_base = format!("{THEMES}/{theme}");
    for call in [
        create(&admin, "ab", GRAPHITE),
        create(&admin, "test-another", GRAPHITE).body("{}"),
        show(&admin, theme).uri("/api/v1/themes/x"),
        show(&admin, theme).uri(&format!("{without_base}?x=1")),
        save(&admin, theme, fifth, "theme.css", "a {}")
            .uri(&format!("{without_base}/files/theme.css")),
        publish(&admin, theme, fifth).uri(&format!("{without_base}/publication?base=x")),
        discard(&admin, theme, fifth).uri(&format!("{without_base}/draft")),
    ] {
        check!(call, bad, invalid);
    }
    let not_text = Request::put(format!("{THEMES}/{theme}/files/theme.css?base={fifth}"))
        .header(header::COOKIE, &admin)
        .header(header::ORIGIN, ORIGIN)
        .body(Body::from(vec![0xff_u8]))
        .expect("request");
    let response = router.clone().oneshot(not_text).await.expect("response");
    assert_eq!(read(response).await.0, status);
    for (file, body, error) in [
        ("%2Fa.png", "", "file_name_refused"),
        ("a%2Fb.png", "", "file_name_refused"),
        ("LOGO.PNG", "", "file_type_refused"),
        ("extra.css", secret, "file_type_refused"),
        ("a.png", secret, "file_content_refused"),
        ("theme.css", "a\u{1}", "file_content_refused"),
        ("theme.json", "a {}", "theme_json_malformed"),
        ("theme.json", "{\"secretword\":1}", "theme_json_refused"),
    ] {
        let call = save(&admin, theme, fifth, file, body);
        let answer = check!(call, status, Some(error));
        assert_eq!(answer, json!({ "error": error }));
    }
    for (file, error) in [
        ("login.html", "file_type_refused"),
        ("theme.json", "file_type_refused"),
        ("a%2Fb.png", "file_name_refused"),
    ] {
        check!(remove(&admin, theme, fifth, file), status, Some(error));
    }
    let call = remove(&admin, theme, fifth, "a.png").uri(&format!("{without_base}/files/a.png"));
    check!(call, bad, invalid);
    check!(
        remove(&admin, theme, first, "a.png"),
        conflict,
        Some("theme_changed")
    );
    check!(
        remove(&admin, GRAPHITE, first, "a.png"),
        conflict,
        Some("theme_built_in")
    );
    // Nothing to remove: the same version, and no draft.
    let body = check!(remove(&admin, theme, fifth, "a.png"), ok, None);
    assert_eq!(body, json!({ "version": fifth, "state": "published" }));
    let svg = "<svg xmlns=\"http://www.w3.org/2000/svg\"/>";
    let body = check!(save(&admin, theme, fifth, "secretword.svg", svg), ok, None);
    let added = uuid(&body["version"]);
    let body = check!(remove(&admin, theme, added, "secretword.svg"), ok, None);
    assert_eq!(body["state"], "changed");
    let removed = uuid(&body["version"]);
    check!(discard(&admin, theme, removed), done, None);

    let exact = "a".repeat(MEGABYTE);
    let large = format!("{exact}a");
    let too_large = StatusCode::PAYLOAD_TOO_LARGE;
    let call = save(&admin, theme, fifth, "theme.css", &large);
    check!(call, too_large, Some("file_too_large"));
    let body = check!(save(&admin, theme, fifth, "theme.css", &exact), ok, None);
    let mut base = uuid(&body["version"]);
    let body = check!(save(&admin, theme, base, "login.html", &exact), ok, None);
    base = uuid(&body["version"]);
    let call = save(&admin, theme, base, "scene.js", &exact);
    check!(call, too_large, Some("theme_too_large"));

    sqlx::query("INSERT INTO themes (name) SELECT 'test-fill-' || g FROM generate_series(1, 19) g")
        .execute(&mut fixture.raw)
        .await
        .expect("fill");
    let call = create(&admin, "test-one-more", GRAPHITE);
    check!(call, conflict, Some("theme_limit_reached"));

    let status = StatusCode::UNAUTHORIZED;
    for call in operations(&admin, theme, base) {
        check!(call.anonymous(), status, Some("unauthenticated"));
    }
    let status = StatusCode::FORBIDDEN;
    for call in operations(&member, theme, base) {
        check!(call, status, Some("forbidden"));
    }
    for call in operations(&admin, theme, base) {
        if call.method != Method::GET {
            check!(call.origin(None), status, Some("forbidden"));
        }
    }
    let web = Path::new("unused-web-dir");
    let down = router_for(SharedDependencies::default(), ORIGIN, web);
    for call in operations(&admin, theme, base) {
        let status = StatusCode::SERVICE_UNAVAILABLE;
        let error = Some("unavailable");
        conforms(&down, &mut seen, "down", call, status, error).await;
    }

    let mut expected = documented(THEMES);
    // The list is exercised in themes_http.rs, the preview, the rename and the delete below.
    expected.retain(|(path, method, _)| {
        (path != THEMES || method != "get") && path != PREVIEW && (path != THEME || method == "get")
    });
    assert_eq!(seen, expected);

    let done = |operation: &str| (operation.to_owned(), "success".to_owned(), None);
    let refused = |operation: &str, reason: &str| {
        let reason = Some(reason.to_owned());
        (operation.to_owned(), "denied".to_owned(), reason)
    };
    let all = events(&mut fixture.raw).await;
    // Saves and discards of a draft over a published theme write nothing.
    assert!(
        all.iter()
            .all(|(operation, ..)| operation != "theme_delete")
    );
    assert_eq!(
        all[..4],
        [
            done("theme_create"),
            refused("theme_publish", "theme_faulty"),
            refused("theme_publish", "theme_faulty"),
            done("theme_publish"),
        ]
    );
    assert_eq!(
        all.iter().filter(|e| **e == done("theme_publish")).count(),
        1
    );

    assert_not_in_audit_api(&router, &mut fixture.raw, "theme_publish", &[secret]).await;
    let written = String::from_utf8(logs.lock().expect("log lock").clone()).expect("log");
    assert!(written.contains("theme_change_denied"));
    for label in ["theme_code_file", "theme_publication", "theme_draft"] {
        assert!(written.contains(label), "{label}");
    }
    assert!(!written.contains(secret));
    fixture.drop_database().await;
}

/// The page of a preview that was answered, with its headers checked.
async fn previewed(router: &Router, seen: &mut Exercised, call: Call) -> String {
    let response = call.send(router).await;
    assert_eq!(response.status(), StatusCode::OK);
    let headers = response.headers();
    assert_eq!(headers[header::CONTENT_TYPE], "text/html; charset=utf-8");
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(
        headers[header::CONTENT_SECURITY_POLICY],
        "default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; \
         img-src 'self'; frame-src 'self'; base-uri 'none'; form-action 'none'; \
         frame-ancestors 'self'; sandbox allow-scripts"
    );
    assert!(!headers.contains_key("cross-origin-opener-policy"));
    assert!(!headers.contains_key("access-control-allow-origin"));
    seen.insert((PREVIEW.to_owned(), "get".to_owned(), "200".to_owned()));
    text(response).await
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn a_preview_is_assembled_for_an_administrator_and_records_nothing() {
    let logs = captured_log();
    let mut fixture = Fixture::new().await;
    for (name, shell) in [
        (
            "login-preview-sign-in.html",
            include_str!("../web/login-preview-sign-in.html"),
        ),
        (
            "login-preview-denied.html",
            include_str!("../web/login-preview-denied.html"),
        ),
    ] {
        std::fs::write(fixture.web.join(name), shell).expect("shell");
    }
    let router = fixture.router.clone();
    let (admin, member) = (fixture.admin.clone(), fixture.member.clone());
    let mut seen = Exercised::new();
    macro_rules! check {
        ($call:expr, $status:expr, $error:expr) => {
            conforms(&router, &mut seen, "preview", $call, $status, $error).await
        };
    }
    let (theme, first) = fixture.draft("test-copy").await;
    let empty = Call::new(Method::POST, THEMES, THEMES.to_owned(), &admin);
    let empty = empty.body(&json!({ "name": "test-empty" }).to_string());
    let (_, empty) = fixture.send(empty).await;
    let (empty, empty_version) = (uuid(&empty["theme_id"]), uuid(&empty["version"]));
    let count = "SELECT count(*) FROM audit_events";
    let before: i64 = sqlx::query_scalar(count)
        .fetch_one(&mut fixture.raw)
        .await
        .expect("count");

    for built_in in [NOSTROMO, GRAPHITE] {
        let (_, detail) = fixture.send(show(&admin, built_in)).await;
        let version = uuid(&detail["version"]);
        for page in ["sign-in", "denied"] {
            let call = preview(&admin, built_in, version, page);
            let body = previewed(&router, &mut seen, call).await;
            assert!(body.contains(&format!("/theme-files/{version}/theme.css")));
            assert!(body.contains("/src/login-preview.ts"));
            assert!(body.contains(&format!("data-page=\"{page}\"")));
        }
    }
    let draft = preview(&admin, theme, first, "sign-in");
    previewed(&router, &mut seen, draft.clone()).await;
    let status = StatusCode::UNPROCESSABLE_ENTITY;
    let call = preview(&admin, empty, empty_version, "sign-in");
    let body = check!(call, status, Some("theme_faulty"));
    assert_eq!(body["faults"][0]["fault"], "mark_missing", "{body}");

    let after: i64 = sqlx::query_scalar(count)
        .fetch_one(&mut fixture.raw)
        .await
        .expect("count");
    assert_eq!(before, after);

    let css = "@import url(https://secretword.example/a.css);";
    let call = save(&admin, theme, first, "theme.css", css);
    let (_, saved) = fixture.send(call).await;
    let second = uuid(&saved["version"]);
    check!(draft, StatusCode::CONFLICT, Some("theme_changed"));
    previewed(
        &router,
        &mut seen,
        preview(&admin, theme, second, "sign-in"),
    )
    .await;
    let call = save(&admin, theme, second, "theme.css", "a {}");
    let (_, saved) = fixture.send(call).await;
    let third = uuid(&saved["version"]);
    let (status, body) = fixture.send(publish(&admin, theme, third)).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    previewed(&router, &mut seen, preview(&admin, theme, third, "denied")).await;

    let call = preview(&admin, Uuid::from_u128(99), third, "sign-in");
    check!(call, StatusCode::NOT_FOUND, Some("not_found"));
    let good = preview(&admin, theme, third, "sign-in");
    let path = format!("{THEMES}/{theme}/preview");
    for uri in [
        format!("{path}/other?base={third}"),
        format!("{path}/sign-in"),
        format!("{path}/sign-in?base=x"),
        format!("{THEMES}/x/preview/sign-in?base={third}"),
    ] {
        let call = good.clone().uri(&uri);
        check!(call, StatusCode::BAD_REQUEST, Some("invalid_request"));
    }
    let status = StatusCode::UNAUTHORIZED;
    check!(good.clone().anonymous(), status, Some("unauthenticated"));
    let call = preview(&member, theme, third, "sign-in");
    check!(call, StatusCode::FORBIDDEN, Some("forbidden"));
    let down = router_for(
        SharedDependencies::default(),
        ORIGIN,
        Path::new("unused-web-dir"),
    );
    let status = StatusCode::SERVICE_UNAVAILABLE;
    conforms(&down, &mut seen, "down", good, status, Some("unavailable")).await;

    let mut expected = documented(THEMES);
    expected.retain(|(path, _, _)| path == PREVIEW);
    assert_eq!(seen, expected);
    let written = String::from_utf8(logs.lock().expect("log lock").clone()).expect("log");
    assert!(written.contains("theme_preview"));
    assert!(!written.contains("secretword"));
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn only_a_session_gets_a_large_body_read_and_one_byte_over_is_refused() {
    let fixture = Fixture::new().await;
    let (theme, mut base) = fixture.draft("test-copy").await;
    let admin = fixture.admin.as_str();
    let member = fixture.member.as_str();
    let cases = [
        (Some(admin), 16 * 1024 + 1, StatusCode::OK),
        (Some(admin), MEGABYTE, StatusCode::OK),
        (Some(admin), MEGABYTE + 1, StatusCode::PAYLOAD_TOO_LARGE),
        (Some(member), 2 * MEGABYTE, StatusCode::FORBIDDEN),
        (None, 2 * MEGABYTE, StatusCode::UNAUTHORIZED),
    ];
    for declared in [true, false] {
        for (cookie, size, status) in cases {
            let uri = format!("{THEMES}/{theme}/files/theme.css?base={base}");
            let mut request = Request::put(uri).header(header::ORIGIN, ORIGIN);
            if let Some(cookie) = cookie {
                request = request.header(header::COOKIE, cookie);
            }
            if declared {
                request = request.header(header::CONTENT_LENGTH, size);
            }
            let request = request.body(Body::from("a".repeat(size)));
            let request = request.expect("request");
            let response = fixture.router.clone().oneshot(request).await;
            let (actual, answer) = read(response.expect("response")).await;
            assert_eq!(actual, status, "{size} {declared}: {answer}");
            if actual == StatusCode::PAYLOAD_TOO_LARGE {
                assert_eq!(answer, json!({ "error": "file_too_large" }));
            }
            if actual == StatusCode::OK {
                base = uuid(&answer["version"]);
            }
        }
    }
    // Every other operation keeps the common limit, also without a declared length: the same
    // request is accepted when it is small.
    let request = json!({ "name": "test-large", "copy_of": GRAPHITE }).to_string();
    for (padding, status) in [
        (16 * 1024, StatusCode::BAD_REQUEST),
        (8, StatusCode::CREATED),
    ] {
        let body = format!("{request}{}", " ".repeat(padding));
        let call = create(admin, "test-large", GRAPHITE).body(&body);
        let response = call.send(&fixture.router).await;
        assert_eq!(response.status(), status, "{padding}");
    }
    fixture.drop_database().await;
}

fn rename(cookie: &str, theme: Uuid, body: &str) -> Call {
    let uri = format!("{THEMES}/{theme}");
    Call::new(Method::PATCH, THEME, uri, cookie).body(body)
}

fn delete(cookie: &str, theme: Uuid) -> Call {
    let uri = format!("{THEMES}/{theme}");
    Call::new(Method::DELETE, THEME, uri, cookie)
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn a_rename_and_a_delete_answer_as_documented() {
    let logs = captured_log();
    let mut fixture = Fixture::new().await;
    let router = fixture.router.clone();
    let (admin, member) = (fixture.admin.clone(), fixture.member.clone());
    let (theme, base) = fixture.draft("test-copy").await;
    fixture.draft("test-other").await;
    let mut seen = Exercised::new();
    macro_rules! check {
        ($call:expr, $status:expr, $error:expr) => {
            conforms(&router, &mut seen, "theme", $call, $status, $error).await
        };
    }
    let done = StatusCode::NO_CONTENT;
    let conflict = StatusCode::CONFLICT;
    let missing = StatusCode::NOT_FOUND;
    let invalid = StatusCode::BAD_REQUEST;
    let secret = "test-renamed-secretly";
    let named = json!({ "name": format!("  {secret} \n") }).to_string();

    assert_eq!(fixture.send(publish(&admin, theme, base)).await.0, done);
    assert_eq!(fixture.served(base).await, StatusCode::OK);

    let too_long = json!({ "name": "a".repeat(65) }).to_string();
    for body in [
        r#"{"name":"ab"}"#,
        too_long.as_str(),
        r#"{"name":"test/slash"}"#,
        r#"{"name":1}"#,
        "{}",
        r#"{"name":"test-shape","extra":1}"#,
        "not json",
    ] {
        check!(
            rename(&admin, theme, body),
            invalid,
            Some("invalid_request")
        );
    }
    for call in [rename(&admin, theme, &named), delete(&admin, theme)] {
        let query = format!("{}?base={base}", call.uri);
        check!(call.uri(&query), invalid, Some("invalid_request"));
    }
    let calls = |cookie: &str| [rename(cookie, theme, &named), delete(cookie, theme)];
    for call in calls(&admin) {
        let status = StatusCode::UNAUTHORIZED;
        check!(call.anonymous(), status, Some("unauthenticated"));
    }
    let forbidden = StatusCode::FORBIDDEN;
    for call in calls(&member) {
        check!(call, forbidden, Some("forbidden"));
    }
    for call in calls(&admin) {
        check!(call.origin(None), forbidden, Some("forbidden"));
    }
    let web = Path::new("unused-web-dir");
    let down = router_for(SharedDependencies::default(), ORIGIN, web);
    for call in calls(&admin) {
        let status = StatusCode::SERVICE_UNAVAILABLE;
        conforms(&down, &mut seen, "down", call, status, Some("unavailable")).await;
    }

    let taken = r#"{"name":"TEST-OTHER"}"#;
    check!(
        rename(&admin, theme, taken),
        conflict,
        Some("theme_name_taken")
    );
    let call = rename(&admin, GRAPHITE, &named);
    check!(call, conflict, Some("theme_built_in"));
    check!(delete(&admin, GRAPHITE), conflict, Some("theme_built_in"));
    let unknown = Uuid::from_u128(99);
    check!(rename(&admin, unknown, &named), missing, Some("not_found"));
    check!(delete(&admin, unknown), missing, Some("not_found"));

    check!(rename(&admin, theme, &named), done, None);
    check!(rename(&admin, theme, &named), done, None);
    let (_, body) = fixture.send(show(&admin, theme)).await;
    assert_eq!(body["name"], secret);
    assert_eq!(body["version"].as_str(), Some(base.to_string().as_str()));

    sqlx::query("UPDATE default_theme SET theme_id = $1")
        .bind(theme)
        .execute(&mut fixture.raw)
        .await
        .expect("default");
    check!(delete(&admin, theme), conflict, Some("theme_in_use"));
    sqlx::query("UPDATE default_theme SET theme_id = $1")
        .bind(NOSTROMO)
        .execute(&mut fixture.raw)
        .await
        .expect("default");
    assert_eq!(fixture.served(base).await, StatusCode::OK);
    check!(delete(&admin, theme), done, None);
    assert_eq!(fixture.served(base).await, missing);
    check!(delete(&admin, theme), missing, Some("not_found"));

    let mut expected = documented(THEME);
    expected.retain(|(path, method, _)| path == THEME && method != "get");
    assert_eq!(seen, expected);

    let written = String::from_utf8(logs.lock().expect("log lock").clone()).expect("log");
    assert!(written.contains("theme_renamed") && written.contains("theme_deleted"));
    assert!(!written.contains(secret));
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn a_retired_address_stops_answering_even_when_it_was_cached() {
    let fixture = Fixture::new().await;
    let (theme, first) = fixture.draft("test-copy").await;
    let admin = fixture.admin.as_str();
    let (ok, gone) = (StatusCode::OK, StatusCode::NOT_FOUND);
    let done = StatusCode::NO_CONTENT;
    let change = async |call: Call| {
        let (status, body) = fixture.send(call).await;
        assert_eq!(status, ok, "{body}");
        uuid(&body["version"])
    };
    assert_eq!(fixture.send(publish(admin, theme, first)).await.0, done);
    assert_eq!(fixture.served(first).await, ok);

    // The first save over a published theme retires nothing.
    let second = change(save(admin, theme, first, "theme.css", "a {}")).await;
    assert_eq!(fixture.served(first).await, ok);
    assert_eq!(fixture.served(second).await, ok);

    let third = change(save(admin, theme, second, "theme.css", "b {}")).await;
    assert_eq!(fixture.served(second).await, gone);
    assert_eq!(fixture.served(third).await, ok);

    assert_eq!(fixture.send(publish(admin, theme, third)).await.0, done);
    assert_eq!(fixture.served(first).await, gone);
    assert_eq!(fixture.served(third).await, ok);

    let fourth = change(save(admin, theme, third, "theme.css", "c {}")).await;
    assert_eq!(fixture.served(fourth).await, ok);
    assert_eq!(fixture.send(discard(admin, theme, fourth)).await.0, done);
    assert_eq!(fixture.served(fourth).await, gone);
    assert_eq!(fixture.served(third).await, ok);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn a_base_belongs_to_its_theme_and_a_discarded_theme_frees_its_name() {
    let mut fixture = Fixture::new().await;
    let admin = fixture.admin.clone();
    let (ridge, first) = fixture.draft("Ridge-copy").await;
    let (_, other) = fixture.draft("test-other").await;
    for call in [
        save(&admin, ridge, other, "theme.css", "a {}"),
        publish(&admin, ridge, other),
        discard(&admin, ridge, other),
    ] {
        let (_, body) = fixture.send(call).await;
        assert_eq!(body, json!({ "error": "theme_changed" }));
    }
    let (_, body) = fixture.send(show(&admin, ridge)).await;
    assert_eq!(body["version"], first.to_string());

    let longest = "a".repeat(64);
    for (name, status) in [
        ("  RIDGE-COPY \n", StatusCode::CONFLICT),
        ("abc", StatusCode::CREATED),
        (longest.as_str(), StatusCode::CREATED),
        (&"a".repeat(65), StatusCode::BAD_REQUEST),
    ] {
        let call = create(&admin, name, GRAPHITE);
        assert_eq!(fixture.send(call).await.0, status, "{name}");
    }

    let done = StatusCode::NO_CONTENT;
    assert_eq!(fixture.send(discard(&admin, ridge, first)).await.0, done);
    for call in [
        show(&admin, ridge),
        save(&admin, ridge, first, "theme.css", "a {}"),
        publish(&admin, ridge, first),
    ] {
        assert_eq!(fixture.send(call).await.0, StatusCode::NOT_FOUND);
    }
    fixture.draft("Ridge-copy").await;
    let all = events(&mut fixture.raw).await;
    let deleted = ("theme_delete".to_owned(), "success".to_owned(), None);
    assert_eq!(all.iter().filter(|event| **event == deleted).count(), 1);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn themes_are_read_one_at_a_time() {
    let mut fixture = Fixture::new().await;
    let (theme, _) = fixture.draft("test-copy").await;
    let mut holder = fixture.database.raw().await;
    sqlx::raw_sql("BEGIN; LOCK TABLE theme_files IN ACCESS EXCLUSIVE MODE")
        .execute(&mut holder)
        .await
        .expect("hold");
    let mut reads = JoinSet::new();
    for _ in 0..20 {
        let (router, call) = (fixture.router.clone(), show(&fixture.admin, theme));
        reads.spawn(async move { call.send(&router).await.status() });
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    let waiting: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_stat_activity \
         WHERE datname = current_database() AND wait_event_type = 'Lock'",
    )
    .fetch_one(&mut fixture.raw)
    .await
    .expect("waiting");
    assert_eq!(waiting, 1);
    holder.close().await.expect("release");
    while let Some(status) = reads.join_next().await {
        assert_eq!(status.expect("read"), StatusCode::OK);
    }
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn a_theme_from_uploads_is_checked_as_a_whole_and_its_files_are_not_events() {
    let mut fixture = Fixture::new().await;
    let admin = fixture.admin.clone();
    let call = Call::new(Method::POST, THEMES, THEMES.to_owned(), &admin);
    let call = call.body(r#"{"name":"test-empty"}"#);
    let (status, body) = fixture.send(call).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (theme, mut base) = (uuid(&body["theme_id"]), uuid(&body["version"]));
    let (_, shown) = fixture.send(show(&admin, theme)).await;
    assert_eq!(shown["files"], json!([]));

    let svg = "<svg xmlns=\"http://www.w3.org/2000/svg\">\n\
               <a href=\"https://test.invalid\"/></svg>";
    let layout = "<main><img src=\"mark.svg\" alt=\"\">{{sign-in}}</main>";
    for (file, content) in [("login.html", layout), ("mark.svg", svg)] {
        let (status, body) = fixture.send(save(&admin, theme, base, file, content)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        base = uuid(&body["version"]);
    }
    let fault = |file: &str, line, fault: &str, detail: Option<&str>| json!({ "file": file, "line": line, "fault": fault, "detail": detail });
    let (status, body) = fixture.send(publish(&admin, theme, base)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        body["faults"],
        json!([fault("mark.svg", 2, "other_site", None)])
    );

    let (_, body) = fixture.send(remove(&admin, theme, base, "mark.svg")).await;
    base = uuid(&body["version"]);
    let (status, body) = fixture.send(publish(&admin, theme, base)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let missing = fault("login.html", 1, "missing_file", Some("mark.svg"));
    assert_eq!(body["faults"], json!([missing]));

    // Twenty files fit, login.html among them.
    let plain = "<svg xmlns=\"http://www.w3.org/2000/svg\"/>";
    for number in 0..19 {
        let file = format!("{number}.svg");
        let (status, body) = fixture.send(save(&admin, theme, base, &file, plain)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        base = uuid(&body["version"]);
    }
    let call = save(&admin, theme, base, "mark.svg", plain);
    let (status, body) = fixture.send(call).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(body, json!({ "error": "theme_too_many_files" }));

    for (size, status) in [
        (16 * 1024 + 1, StatusCode::PAYLOAD_TOO_LARGE),
        (16 * 1024, StatusCode::OK),
    ] {
        let uri = format!("{THEMES}/{theme}/files/0.svg?base={base}");
        let request = Request::delete(uri)
            .header(header::ORIGIN, ORIGIN)
            .header(header::COOKIE, &admin)
            .header(header::CONTENT_LENGTH, size)
            .body(Body::from("a".repeat(size)))
            .expect("request");
        let response = fixture.router.clone().oneshot(request).await;
        assert_eq!(response.expect("response").status(), status, "{size}");
    }
    let all = events(&mut fixture.raw).await;
    let operations: Vec<_> = all.iter().map(|(operation, ..)| operation).collect();
    assert_eq!(
        operations,
        ["theme_create", "theme_publish", "theme_publish"]
    );
    fixture.drop_database().await;
}
