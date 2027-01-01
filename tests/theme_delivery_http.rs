//! What visitors read of stored themes: addresses, the cache and what it may use.

mod common;

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, Response, StatusCode, header};
use common::http::{redis_store, redis_url, router, text};
use common::{TestDatabase, captured_log};
use kauth::api::health_router;
use kauth::domain::{
    ActiveSession, ApplicationName, BrowserToken, Callbacks, CodeFile, NOSTROMO, ThemeDraft,
    ThemeName, ThemeSource, TokenPurpose, UploadedFile,
};
use kauth::services::HealthService;
use kauth::services::built_in_themes::built_in_themes;
use kauth::storage::{Dependencies, PostgresStore};
use sqlx::{Connection, PgConnection};
use tokio::task::JoinSet;
use tower::ServiceExt;
use uuid::Uuid;

const CALLBACK: &str = "https://test.invalid/callback";
const TODAY: &str = "synthetic today";
const SHELL: &str = "<head><!--kauth:style--></head><body><!--kauth:layout-->\
                     <!--kauth:block--><h1>synthetic block</h1><!--kauth:end--></body>";

struct Fixture {
    database: TestDatabase,
    store: PostgresStore,
    raw: PgConnection,
    router: Router,
    web: PathBuf,
    admin: ActiveSession,
    application: Uuid,
}

impl Fixture {
    async fn new() -> Self {
        let database = TestDatabase::create().await;
        let store = database.store().await;
        store.migrate().await.expect("migrate");
        let mut raw = database.raw().await;
        let account: Uuid = sqlx::query_scalar(
            "INSERT INTO accounts (username, status, is_administrator, activated_at) \
             VALUES ('test-admin', 'active', true, now()) RETURNING id",
        )
        .fetch_one(&mut raw)
        .await
        .expect("account");
        let token = BrowserToken::generate().expect("token");
        let token = token.hash(TokenPurpose::Session);
        sqlx::query("INSERT INTO sso_sessions (account_id, token_hash) VALUES ($1, $2)")
            .bind(account)
            .bind(token.as_slice())
            .execute(&mut raw)
            .await
            .expect("session");
        let admin = store.use_session(&token).await.expect("use");
        let admin = admin.expect("live session");
        let name = ApplicationName::parse("test-wiki").expect("name");
        let callbacks = Callbacks::parse(&[CALLBACK]).expect("callbacks");
        let registered = store
            .register_application(&admin, &name, &callbacks, &Default::default(), &[7; 32])
            .await;
        let application = registered.expect("register").expect("accepted").id;
        let web = std::env::temp_dir().join(format!("kauth-delivery-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&web).expect("web dir");
        std::fs::write(web.join("index.html"), TODAY).expect("page");
        std::fs::write(web.join("login-sign-in.html"), SHELL).expect("shell");
        let router = router(store.clone(), redis_store(&redis_url()).await, &web);
        Self {
            database,
            store,
            raw,
            router,
            web,
            admin,
            application,
        }
    }

    /// A published copy of Nostromo, given to the application.
    async fn published(&self) -> ThemeDraft {
        let nostromo = built_in_themes()
            .iter()
            .find(|theme| theme.theme == NOSTROMO)
            .expect("built in");
        let files: Vec<_> = nostromo
            .names()
            .map(|name| (name, nostromo.file(name).expect("file")))
            .collect();
        let name = ThemeName::parse("synthetic").expect("name");
        let source = ThemeSource::BuiltIn(&files);
        let created = self.store.create_theme(&self.admin, &name, source).await;
        let created = created.expect("create").expect("accepted");
        self.publish(created.theme, created.version).await;
        let given = self
            .store
            .set_application_theme(&self.admin, self.application, Some(created.theme))
            .await;
        assert_eq!(given, Ok(Ok(true)));
        created
    }

    async fn publish(&self, theme: Uuid, base: Uuid) {
        let published = self
            .store
            .publish_theme(&self.admin, theme, base, false)
            .await;
        assert_eq!(published, Ok(Ok(true)));
    }

    /// Saves a file over `base` and publishes the result.
    async fn replace(&self, theme: Uuid, base: Uuid, file: CodeFile, body: &str) -> Uuid {
        let file = UploadedFile::parse(file.as_str(), body.as_bytes()).expect("file");
        let saved = self
            .store
            .save_theme_file(&self.admin, theme, base, &file)
            .await;
        let version = saved.expect("save").expect("accepted").version;
        self.publish(theme, version).await;
        version
    }

    /// Writes a file of the draft and returns its new address.
    async fn upload(&self, theme: Uuid, base: Uuid, name: &str, body: &str) -> Uuid {
        let file = UploadedFile::parse(name, body.as_bytes()).expect("file");
        let saved = self
            .store
            .save_theme_file(&self.admin, theme, base, &file)
            .await;
        saved.expect("save").expect("accepted").version
    }

    fn sign_in_path(&self) -> String {
        format!(
            "/oidc/authorize?client_id={}&redirect_uri=https%3A%2F%2Ftest.invalid%2Fcallback\
             &response_type=code&scope=openid&state=s&nonce=n&code_challenge_method=S256\
             &code_challenge=AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8",
            self.application
        )
    }

    async fn sign_in(&self) -> String {
        let response = get(&self.router, &self.sign_in_path()).await;
        assert_eq!(response.status(), StatusCode::OK);
        text(response).await
    }

    /// Nothing can read a file of a theme until the transaction ends.
    async fn hold_files(&self) -> PgConnection {
        let mut holder = self.database.raw().await;
        sqlx::raw_sql("BEGIN; LOCK TABLE theme_files IN ACCESS EXCLUSIVE MODE")
            .execute(&mut holder)
            .await
            .expect("hold");
        holder
    }

    async fn waiting_for_a_lock(&mut self) -> i64 {
        sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity \
             WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(&mut self.raw)
        .await
        .expect("activity")
    }

    async fn drop_database(self) {
        std::fs::remove_dir_all(&self.web).expect("web dir");
        drop((self.store, self.raw, self.router));
        self.database.drop_database().await;
    }
}

async fn get(router: &Router, path: &str) -> Response<Body> {
    let request = Request::get(path).body(Body::empty()).expect("request");
    router.clone().oneshot(request).await.expect("response")
}

async fn release(holder: PgConnection) {
    holder.close().await.expect("release");
}

/// Page, style and scene of a version, as served now.
async fn themed(fixture: &Fixture, version: Uuid) -> [String; 3] {
    let page = fixture.sign_in().await;
    let style = format!("/theme-files/{version}/theme.css");
    let scene = format!("/theme-files/{version}/scene");
    assert!(page.contains(&style) && page.contains(&scene), "{page}");
    let mut answers = [page, String::new(), String::new()];
    for (answer, path) in answers[1..].iter_mut().zip([style, scene]) {
        let response = get(&fixture.router, &path).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        let cache = &response.headers()[header::CACHE_CONTROL];
        assert_eq!(cache, "public, max-age=31536000, immutable");
        *answer = text(response).await;
    }
    answers
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn publishing_changes_the_addresses_and_a_read_is_kept() {
    let fixture = Fixture::new().await;
    let created = fixture.published().await;
    let first = themed(&fixture, created.version).await;
    assert!(first[0].contains("synthetic block"));

    // Answered again while no file can be read: nothing is asked twice.
    let holder = fixture.hold_files().await;
    assert_eq!(themed(&fixture, created.version).await, first);
    release(holder).await;

    let css = "body { color: teal; }";
    let style = UploadedFile::parse("theme.css", css.as_bytes()).expect("file");
    let saved =
        fixture
            .store
            .save_theme_file(&fixture.admin, created.theme, created.version, &style);
    let version = saved.await.expect("save").expect("accepted").version;
    assert_ne!(version, created.version);
    // A draft reaches no visitor.
    assert_eq!(fixture.sign_in().await, first[0]);
    fixture.publish(created.theme, version).await;

    // Loading the page keeps its style and scene: they are read while no file can be.
    let page = fixture.sign_in().await;
    let holder = fixture.hold_files().await;
    let second = themed(&fixture, version).await;
    release(holder).await;
    assert_eq!(second[..2], [page, css.to_owned()]);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn an_uploaded_logo_is_named_by_the_address_of_its_version() {
    let fixture = Fixture::new().await;
    let created = fixture.published().await;
    let logo = "<svg xmlns=\"http://www.w3.org/2000/svg\"/>";
    let layout = "<main><img src=\"logo.svg\" alt=\"\">{{sign-in}}</main>";
    let first = fixture
        .upload(created.theme, created.version, "logo.svg", logo)
        .await;
    let version = fixture
        .upload(created.theme, first, "login.html", layout)
        .await;
    for publish in [false, true] {
        if publish {
            fixture.publish(created.theme, version).await;
        }
        let address = format!("/theme-files/{version}/logo.svg");
        let response = get(&fixture.router, &address).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "image/svg+xml; charset=utf-8"
        );
        let policy = response.headers()[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .expect("policy");
        assert!(policy.contains("sandbox"), "{policy}");
        assert_eq!(text(response).await, logo);
        if publish {
            assert!(fixture.sign_in().await.contains(&address));
        }
    }
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn the_values_of_theme_json_reach_the_page_once_published() {
    let fixture = Fixture::new().await;
    let created = fixture.published().await;
    let theme = created.theme;
    let address = |version: Uuid, file: &str| format!("/theme-files/{version}/{file}");
    let basics = address(created.version, "basics.css");
    assert!(!fixture.sign_in().await.contains("basics.css"));
    assert_eq!(
        get(&fixture.router, &basics).await.status(),
        StatusCode::NOT_FOUND
    );

    let settings = r##"{"tokens":{"accent":{"light":"#123456"},"radius":6}}"##;
    let saved = fixture
        .upload(theme, created.version, "theme.json", settings)
        .await;
    assert!(!fixture.sign_in().await.contains("basics.css"));
    fixture.publish(theme, saved).await;
    let page = fixture.sign_in().await;
    let at = |file: &str| page.find(&address(saved, file)).expect("linked");
    assert!(at("basics.css") < at("theme.css"), "{page}");

    let style = get(&fixture.router, &address(saved, "theme.css")).await;
    let basics = address(saved, "basics.css");
    let response = get(&fixture.router, &basics).await;
    assert_eq!(response.status(), StatusCode::OK);
    for name in [
        header::CONTENT_TYPE,
        header::CACHE_CONTROL,
        header::CONTENT_SECURITY_POLICY,
        header::X_CONTENT_TYPE_OPTIONS,
    ] {
        assert_eq!(
            response.headers().get(&name),
            style.headers().get(&name),
            "{name}"
        );
        assert!(response.headers().contains_key(&name), "{name}");
    }
    let css = text(response).await;
    assert!(css.contains("--accent: #123456 !important;"), "{css}");
    assert!(css.contains("--radius: 6px !important;"), "{css}");
    let raw = get(&fixture.router, &address(saved, "theme.json")).await;
    assert_eq!(raw.status(), StatusCode::NOT_FOUND);

    let name = ThemeName::parse("duplicate").expect("name");
    let copy = fixture
        .store
        .create_theme(&fixture.admin, &name, ThemeSource::Stored(theme))
        .await;
    let copy = copy.expect("create").expect("accepted");
    fixture.publish(copy.theme, copy.version).await;
    let copied = get(&fixture.router, &address(copy.version, "basics.css")).await;
    assert_eq!(text(copied).await, css);

    let cleared = fixture
        .upload(theme, saved, "theme.json", r#"{"tokens":{}}"#)
        .await;
    fixture.publish(theme, cleared).await;
    assert!(!fixture.sign_in().await.contains("basics.css"));
    let response = get(&fixture.router, &address(cleared, "basics.css")).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn a_layout_that_fails_is_worked_out_once() {
    let log = captured_log();
    let mut fixture = Fixture::new().await;
    let created = fixture.published().await;
    sqlx::query("UPDATE theme_files SET body = 'no mark' WHERE name = 'login.html'")
        .execute(&mut fixture.raw)
        .await
        .expect("break");
    assert_eq!(fixture.sign_in().await, TODAY);
    let holder = fixture.hold_files().await;
    for _ in 0..99 {
        assert_eq!(fixture.sign_in().await, TODAY);
    }
    release(holder).await;
    let lines = String::from_utf8(log.lock().expect("log").clone()).expect("utf-8");
    let failed = lines.lines().filter(|line| {
        line.contains("theme_page_failed") && line.contains(&created.theme.to_string())
    });
    assert_eq!(failed.count(), 1);

    let layout = "<main>{{sign-in}}</main>";
    fixture
        .replace(created.theme, created.version, CodeFile::Layout, layout)
        .await;
    assert!(fixture.sign_in().await.contains("synthetic block"));
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn a_flood_uses_one_connection_for_files_and_one_for_pages() {
    let mut fixture = Fixture::new().await;
    fixture.published().await;
    let holder = fixture.hold_files().await;
    let flood = |router: &Router, requests: usize| {
        let mut set = JoinSet::new();
        for _ in 0..requests {
            let router = router.clone();
            let path = format!("/theme-files/{}/theme.css", Uuid::new_v4());
            set.spawn(async move { get(&router, &path).await.status() });
        }
        set
    };
    // Requests that go away: their load keeps the permit.
    let mut gone = flood(&fixture.router, 50);
    tokio::time::sleep(Duration::from_millis(300)).await;
    gone.shutdown().await;
    let unknown = flood(&fixture.router, 500);
    let page = {
        let (router, path) = (fixture.router.clone(), fixture.sign_in_path());
        tokio::spawn(async move { text(get(&router, &path).await).await })
    };
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(fixture.waiting_for_a_lock().await, 2);

    // Sign-in does not wait for the theme for ever.
    assert_eq!(page.await.expect("page"), TODAY);
    for status in unknown.join_all().await {
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    }
    assert_eq!(fixture.waiting_for_a_lock().await, 2);
    release(holder).await;

    let path = format!("/theme-files/{}/theme.css", Uuid::new_v4());
    let response = get(&fixture.router, &path).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn bodies_being_sent_never_pass_the_limit_and_sign_in_answers() {
    let mut fixture = Fixture::new().await;
    fixture.published().await;
    // More files than a save allows: 70 MB under one address.
    let version: Uuid = sqlx::query_scalar(
        "WITH theme AS (INSERT INTO themes (name) VALUES ('large') RETURNING id), \
         version AS (INSERT INTO theme_versions (theme_id, state) \
         SELECT id, 'draft' FROM theme RETURNING id, address), \
         files AS (INSERT INTO theme_files (version_id, name, body) \
         SELECT version.id, 'f' || n || '.png', convert_to(repeat('a', 1048576), 'UTF8') \
         FROM version, generate_series(1, 70) n) \
         SELECT address FROM version",
    )
    .fetch_one(&mut fixture.raw)
    .await
    .expect("large theme");
    let path = |n: usize| format!("/theme-files/{version}/f{n}.png");

    let mut held = Vec::new();
    let mut served = std::collections::HashSet::new();
    for request in 0..500 {
        let n = request % 70 + 1;
        let response = get(&fixture.router, &path(n)).await;
        match response.status() {
            StatusCode::OK => served.insert(n),
            status => {
                assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
                assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
                false
            }
        };
        held.push(response);
    }
    assert_eq!(served.len(), 64, "one for each megabyte of the limit");
    assert_eq!(fixture.sign_in().await, TODAY, "no room for the page");
    let dependencies = Dependencies {
        postgres: fixture.store.clone(),
        redis: redis_store(&redis_url()).await,
    };
    let dependencies = Arc::new(OnceLock::from(dependencies));
    let health = health_router(Arc::new(HealthService::new(dependencies)));
    let ready = get(&health, "/healthz/ready").await;
    assert_eq!(ready.status(), StatusCode::OK);

    drop(held);
    let response = get(&fixture.router, &path(70)).await;
    assert_eq!(response.status(), StatusCode::OK);
    drop(response);
    assert!(fixture.sign_in().await.contains("synthetic block"));
    fixture.drop_database().await;
}
