//! Drafts and published versions in storage: what each change writes, refuses and leaves behind.

mod common;

use common::{TestDatabase, count, execute};
use kauth::domain::{
    AccountRejection, ActiveSession, ApplicationName, AssetName, AuditOperation, AuditQuery,
    BrowserToken, Callbacks, CodeFile, GRAPHITE, MAX_THEME, MAX_THEME_FILE, NOSTROMO,
    SignOutAddresses, ThemeDraft, ThemeName, ThemeRejection, ThemeSource, ThemeState, TokenPurpose,
    UploadedFile,
};
use kauth::storage::{Bodies, DependencyError, PostgresStore};
use sqlx::{Connection, PgConnection};
use uuid::Uuid;

const ADMIN: Uuid = Uuid::from_u128(1);
const SECOND_ADMIN: Uuid = Uuid::from_u128(2);
const MEMBER: Uuid = Uuid::from_u128(3);

const CREATE: &str = "theme_create";
const PUBLISH: &str = "theme_publish";
const DELETE: &str = "theme_delete";

const FILES: &[(&str, &[u8])] = &[
    ("login.html", b"<main>{{sign-in}}</main>"),
    ("theme.css", b"body {}"),
    ("scene.js", b"draw();"),
    ("font.woff2", b"\0\x01font"),
];
const BUILT_IN: ThemeSource<'static> = ThemeSource::BuiltIn(FILES);

/// (operation, actor, theme, reason); a success has no reason.
type EventRow = (String, Uuid, Option<Uuid>, Option<String>);

fn event(operation: &str, actor: Uuid, theme: Option<Uuid>, reason: Option<&str>) -> EventRow {
    let reason = reason.map(str::to_owned);
    (operation.to_owned(), actor, theme, reason)
}

fn name(raw: &str) -> ThemeName {
    ThemeName::parse(raw).expect("synthetic name")
}

fn code(file: CodeFile, raw: &str) -> UploadedFile<'_> {
    UploadedFile::parse(file.as_str(), raw.as_bytes()).expect("synthetic text")
}

struct Fixture {
    database: TestDatabase,
    store: PostgresStore,
    raw: PgConnection,
    admin: ActiveSession,
    second: ActiveSession,
}

impl Fixture {
    async fn new() -> Self {
        let database = TestDatabase::create().await;
        let store = database.store().await;
        store.migrate().await.expect("migrate");
        let mut raw = database.raw().await;
        let admin = session(&store, &mut raw, ADMIN, "test-admin", true).await;
        let second = session(&store, &mut raw, SECOND_ADMIN, "test-second", true).await;
        Self {
            database,
            store,
            raw,
            admin,
            second,
        }
    }

    async fn create(&self, theme_name: &str, source: ThemeSource<'_>) -> ThemeDraft {
        let theme_name = name(theme_name);
        let created = self.store.create_theme(&self.admin, &theme_name, source);
        created.await.expect("create").expect("accepted")
    }

    async fn save(&self, theme: Uuid, base: Uuid, file: CodeFile, body: &str) -> Uuid {
        let file = code(file, body);
        let saved = self.store.save_theme_file(&self.admin, theme, base, &file);
        saved.await.expect("save").expect("accepted").version
    }

    async fn publish(&self, theme: Uuid, base: Uuid) {
        let published = self.store.publish_theme(&self.admin, theme, base, false);
        assert_eq!(published.await, Ok(Ok(true)));
    }

    /// A published theme and its address.
    async fn published(&self, theme_name: &str) -> ThemeDraft {
        let created = self.create(theme_name, BUILT_IN).await;
        self.publish(created.theme, created.version).await;
        created
    }

    /// (version address, state) and the content of the theme on screen.
    async fn state(&self, theme: Uuid) -> Option<(ThemeState, Uuid)> {
        let detail = self.store.theme_detail(theme, Bodies::Code).await;
        let detail = detail.expect("detail")?;
        let version = detail.content.expect("own theme").version;
        Some((detail.theme.state, version))
    }

    async fn file(&self, version: Uuid, file: &str) -> Option<Vec<u8>> {
        self.store.theme_file(version, file).await.expect("file")
    }

    async fn events(&mut self) -> Vec<EventRow> {
        sqlx::query_as(
            "SELECT operation, actor_account_id, theme_id, reason FROM audit_events \
             WHERE operation LIKE 'theme\\_%' ORDER BY id",
        )
        .fetch_all(&mut self.raw)
        .await
        .expect("events")
    }

    /// Every version and file, to show that nothing was written.
    async fn snapshot(&mut self) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT concat_ws(' ', t.name, v.state, v.address, f.name, md5(f.body)) \
             FROM themes t LEFT JOIN theme_versions v ON v.theme_id = t.id \
             LEFT JOIN theme_files f ON f.version_id = v.id ORDER BY 1",
        )
        .fetch_all(&mut self.raw)
        .await
        .expect("snapshot")
    }

    /// Runs both while a third transaction holds the row of the theme, so that both have to
    /// wait for it and then act on what the other left. The second starts when the first
    /// already waits, so that it also comes second.
    async fn behind_the_row<A: Future, B: Future>(
        &mut self,
        theme: Uuid,
        first: A,
        second: B,
    ) -> (A::Output, B::Output) {
        let mut holder = self.database.raw().await;
        let mut held = holder.begin().await.expect("begin");
        sqlx::query("SELECT id FROM themes WHERE id = $1 FOR UPDATE")
            .bind(theme)
            .execute(&mut *held)
            .await
            .expect("hold");
        let mut gate = self.database.raw().await;
        let second = async {
            lock_waits(&mut gate, 1).await;
            second.await
        };
        let probe = &mut self.raw;
        let release = async {
            lock_waits(probe, 2).await;
            held.commit().await.expect("release");
        };
        let (first, second, ()) = tokio::join!(first, second, release);
        (first, second)
    }

    async fn drop_database(self) {
        drop((self.store, self.raw));
        self.database.drop_database().await;
    }
}

async fn lock_waits(probe: &mut PgConnection, count: i64) {
    let poll = async {
        loop {
            let waiting: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity \
                 WHERE datname = current_database() AND wait_event_type = 'Lock'",
            )
            .fetch_one(&mut *probe)
            .await
            .expect("activity");
            if waiting >= count {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    let waited = tokio::time::timeout(std::time::Duration::from_secs(5), poll).await;
    waited.unwrap_or_else(|_| panic!("{count} lock waits"));
}

async fn session(
    store: &PostgresStore,
    raw: &mut PgConnection,
    account: Uuid,
    username: &str,
    administrator: bool,
) -> ActiveSession {
    sqlx::query(
        "INSERT INTO accounts (id, username, status, is_administrator, activated_at) \
         VALUES ($1, $2, 'active', $3, now())",
    )
    .bind(account)
    .bind(username)
    .bind(administrator)
    .execute(&mut *raw)
    .await
    .expect("account");
    let token = BrowserToken::generate()
        .expect("token")
        .hash(TokenPurpose::Session);
    sqlx::query("INSERT INTO sso_sessions (account_id, token_hash) VALUES ($1, $2)")
        .bind(account)
        .bind(token.as_slice())
        .execute(raw)
        .await
        .expect("session");
    let used = store.use_session(&token).await.expect("use");
    used.expect("live session")
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_theme_goes_from_draft_to_published_to_changed_and_back() {
    let mut fixture = Fixture::new().await;
    let created = fixture.create("test-theme", BUILT_IN).await;
    let (theme, first) = (created.theme, created.version);
    assert_eq!(fixture.state(theme).await, Some((ThemeState::Draft, first)));

    let detail = fixture.store.theme_detail(theme, Bodies::Code).await;
    let detail = detail.expect("detail");
    let files = detail.expect("known").content.expect("own").files;
    let held: Vec<_> = files
        .iter()
        .map(|file| (file.name.as_str(), file.size, file.body.is_some()))
        .collect();
    assert_eq!(
        held,
        [
            ("font.woff2", 6, false),
            ("login.html", 24, true),
            ("scene.js", 7, true),
            ("theme.css", 7, true),
        ]
    );
    let layout = fixture.store.theme_layout(first).await.expect("layout");
    let layout = layout.expect("known");
    assert_eq!(layout.layout, "<main>{{sign-in}}</main>");
    assert_eq!(
        layout.names,
        ["font.woff2", "login.html", "scene.js", "theme.css"]
    );
    assert_eq!(layout.settings, None);

    let second = fixture.save(theme, first, CodeFile::Style, "a {}").await;
    assert_ne!(second, first);
    assert_eq!(fixture.file(first, "theme.css").await, None);
    fixture.publish(theme, second).await;
    let published = Some((ThemeState::Published, second));
    assert_eq!(fixture.state(theme).await, published);

    // The first save over a published theme leaves what is served as it was.
    let third = fixture.save(theme, second, CodeFile::Scene, "").await;
    let changed = Some((ThemeState::Changed, third));
    assert_eq!(fixture.state(theme).await, changed);
    assert_eq!(
        fixture.file(second, "scene.js").await,
        Some(b"draw();".to_vec())
    );
    assert_eq!(
        fixture.file(second, "theme.css").await,
        Some(b"a {}".to_vec())
    );
    assert_eq!(fixture.file(third, "scene.js").await, None);
    assert_eq!(
        fixture.file(third, "theme.css").await,
        Some(b"a {}".to_vec())
    );
    assert!(fixture.file(third, "font.woff2").await.is_some());

    // A copy of it takes the published files, not the draft.
    let copy = fixture
        .create("test-copy", ThemeSource::Stored(theme))
        .await;
    assert!(fixture.file(copy.version, "scene.js").await.is_some());

    let discarded = fixture.store.discard_draft(&fixture.admin, theme, third);
    assert_eq!(discarded.await, Ok(Ok(true)));
    assert_eq!(fixture.state(theme).await, published);

    // Nothing to publish or discard: no event.
    let nothing = fixture
        .store
        .publish_theme(&fixture.admin, theme, second, true);
    assert_eq!(nothing.await, Ok(Ok(false)));
    let nothing = fixture.store.discard_draft(&fixture.admin, theme, second);
    assert_eq!(nothing.await, Ok(Ok(false)));

    // A draft discarded by someone else leaves the published address as the base again.
    let again = fixture.save(theme, second, CodeFile::Style, "b {}").await;
    fixture.publish(theme, again).await;
    assert_eq!(fixture.file(second, "theme.css").await, None);
    let expected = [
        event(CREATE, ADMIN, Some(theme), None),
        event(PUBLISH, ADMIN, Some(theme), None),
        event(CREATE, ADMIN, Some(copy.theme), None),
        event(PUBLISH, ADMIN, Some(theme), None),
    ];
    assert_eq!(fixture.events().await, expected);
    assert_eq!(count(&mut fixture.raw, "theme_versions").await, 2);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn refusals_write_nothing_and_only_some_are_events() {
    let mut fixture = Fixture::new().await;
    let draft = fixture.create("test-draft", BUILT_IN).await;
    let done = fixture.published("test-done").await;
    let changed = fixture
        .save(done.theme, done.version, CodeFile::Style, "a {}")
        .await;
    let member = session(
        &fixture.store,
        &mut fixture.raw,
        MEMBER,
        "test-member",
        false,
    )
    .await;
    let before = fixture.snapshot().await;
    let events = fixture.events().await.len();
    let unknown = Uuid::from_u128(99);
    let store = &fixture.store;
    let admin = &fixture.admin;
    let not_admin = ThemeRejection::Account(AccountRejection::ActorNotAdministrator);

    // Unknown, built in, an old base, the base of another theme and a member.
    let cases = [
        (admin, unknown, draft.version, ThemeRejection::UnknownTheme),
        (admin, GRAPHITE, draft.version, ThemeRejection::BuiltIn),
        (admin, done.theme, done.version, ThemeRejection::Changed),
        (admin, draft.theme, changed, ThemeRejection::Changed),
        (&member, draft.theme, draft.version, not_admin),
    ];
    for (actor, theme, base, refusal) in cases {
        let file = code(CodeFile::Style, "x");
        let saved = store.save_theme_file(actor, theme, base, &file);
        assert_eq!(saved.await, Ok(Err(refusal)));
        let published = store.publish_theme(actor, theme, base, true).await;
        assert_eq!(published, Ok(Err(refusal)));
        let discarded = store.discard_draft(actor, theme, base).await;
        assert_eq!(discarded, Ok(Err(refusal)));
    }
    let faulty = store.publish_theme(admin, draft.theme, draft.version, true);
    assert_eq!(faulty.await, Ok(Err(ThemeRejection::Faulty)));
    for (actor, theme_name, source, refusal) in [
        (admin, "test-draft", BUILT_IN, ThemeRejection::NameTaken),
        (
            admin,
            "test-other",
            ThemeSource::Stored(unknown),
            ThemeRejection::UnknownTheme,
        ),
        (&member, "test-other", BUILT_IN, not_admin),
    ] {
        let theme_name = name(theme_name);
        let created = store.create_theme(actor, &theme_name, source).await;
        assert_eq!(created, Ok(Err(refusal)));
    }
    assert_eq!(fixture.snapshot().await, before);

    let denied = |operation, actor, theme, reason| event(operation, actor, theme, Some(reason));
    let not_admin = "actor_not_administrator";
    let expected = [
        denied(PUBLISH, ADMIN, None, "unknown_theme"),
        denied(PUBLISH, ADMIN, Some(GRAPHITE), "theme_built_in"),
        denied(PUBLISH, ADMIN, Some(done.theme), "theme_changed"),
        denied(PUBLISH, ADMIN, Some(draft.theme), "theme_changed"),
        denied(DELETE, ADMIN, Some(draft.theme), "theme_changed"),
        denied(PUBLISH, MEMBER, Some(draft.theme), not_admin),
        denied(DELETE, MEMBER, Some(draft.theme), not_admin),
        denied(PUBLISH, ADMIN, Some(draft.theme), "theme_faulty"),
        denied(CREATE, ADMIN, None, "theme_name_taken"),
        denied(CREATE, ADMIN, None, "unknown_theme"),
        denied(CREATE, MEMBER, None, not_admin),
    ];
    assert_eq!(fixture.events().await[events..], expected);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_failed_audit_insert_undoes_the_change() {
    let mut fixture = Fixture::new().await;
    let draft = fixture.create("test-draft", BUILT_IN).await;
    let done = fixture.published("test-done").await;
    let changed = fixture
        .save(done.theme, done.version, CodeFile::Style, "a {}")
        .await;
    execute(
        &mut fixture.raw,
        "ALTER TABLE audit_events ADD CONSTRAINT blocked \
         CHECK (operation NOT LIKE 'theme\\_%') NOT VALID",
    )
    .await;
    let before = fixture.snapshot().await;
    let (store, admin) = (&fixture.store, &fixture.admin);
    let other = name("test-other");
    let created = store.create_theme(admin, &other, BUILT_IN).await;
    assert_eq!(created, Err(DependencyError::Other));
    let published = store.publish_theme(admin, done.theme, changed, false);
    assert_eq!(published.await, Err(DependencyError::Other));
    let discarded = store.discard_draft(admin, draft.theme, draft.version);
    assert_eq!(discarded.await, Err(DependencyError::Other));
    let renamed = store.rename_theme(admin, done.theme, &other).await;
    assert_eq!(renamed, Err(DependencyError::Other));
    let deleted = store.delete_theme(admin, done.theme).await;
    assert_eq!(deleted, Err(DependencyError::Other));
    assert_eq!(fixture.snapshot().await, before);
    assert_eq!(count(&mut fixture.raw, "deleted_names").await, 0);

    // Neither a save nor the discard of a draft over a published theme writes an event.
    let saved = fixture
        .save(done.theme, changed, CodeFile::Style, "b {}")
        .await;
    let discarded = fixture
        .store
        .discard_draft(&fixture.admin, done.theme, saved);
    assert_eq!(discarded.await, Ok(Ok(true)));
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn names_and_the_number_of_own_themes_are_bounded() {
    let mut fixture = Fixture::new().await;
    let store = &fixture.store;
    let admin = &fixture.admin;
    let ridge = name("  Ridge \n");
    let refused = store.create_theme(admin, &ridge, BUILT_IN).await;
    assert_eq!(refused, Ok(Err(ThemeRejection::NameTaken)));
    for source in [Uuid::from_u128(99), GRAPHITE] {
        let other = name("test-other");
        let refused = store.create_theme(admin, &other, ThemeSource::Stored(source));
        assert_eq!(refused.await, Ok(Err(ThemeRejection::UnknownTheme)));
    }
    let mut first = None;
    for number in 0..19 {
        let created = fixture.create(&format!("test-{number:02}"), BUILT_IN).await;
        first.get_or_insert(created);
    }
    let first = first.expect("created");
    let again = name("test-00");
    let taken = fixture
        .store
        .create_theme(&fixture.admin, &again, BUILT_IN)
        .await;
    assert_eq!(taken, Ok(Err(ThemeRejection::NameTaken)));

    // The twentieth and the twenty-first at once.
    let (a, b) = (name("test-last-a"), name("test-last-b"));
    let (a, b) = tokio::join!(
        fixture.store.create_theme(&fixture.admin, &a, BUILT_IN),
        fixture.store.create_theme(&fixture.second, &b, BUILT_IN),
    );
    let results = [a.expect("create"), b.expect("create")];
    assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
    assert!(results.contains(&Err(ThemeRejection::LimitReached)));
    assert_eq!(count(&mut fixture.raw, "themes").await, 25);
    let limit = |event: &EventRow| {
        event.0 == CREATE && event.2.is_none() && event.3.as_deref() == Some("theme_limit_reached")
    };
    assert_eq!(
        fixture.events().await.iter().filter(|e| limit(e)).count(),
        1
    );

    // A discard frees the place and the name; the old events keep the name.
    let discarded = fixture
        .store
        .discard_draft(&fixture.admin, first.theme, first.version);
    assert_eq!(discarded.await, Ok(Ok(true)));
    assert_eq!(fixture.state(first.theme).await, None);
    let reused = fixture.create("test-00", BUILT_IN).await;
    assert_ne!(reused.theme, first.theme);
    let query = AuditQuery {
        operation: Some(AuditOperation::ThemeDelete),
        ..AuditQuery::default()
    };
    let page = fixture.store.audit_events(&query).await.expect("events");
    let named = (
        page.events[0].theme_name.as_deref(),
        page.events[0].theme_deleted,
    );
    assert_eq!(named, (Some("test-00"), true));
    assert_eq!(fixture.store.delete_unused_names().await, Ok(0));
    execute(&mut fixture.raw, "DELETE FROM audit_events").await;
    assert_eq!(fixture.store.delete_unused_names().await, Ok(1));
    fixture.drop_database().await;
}

const RENAME: &str = "theme_rename";

impl Fixture {
    /// Published, with a draft over it. The version is the address of the draft.
    async fn changed(&self, theme_name: &str) -> ThemeDraft {
        let done = self.published(theme_name).await;
        let base = self
            .save(done.theme, done.version, CodeFile::Style, "a {}")
            .await;
        ThemeDraft {
            theme: done.theme,
            version: base,
        }
    }

    async fn register(&self, app: &str) -> Uuid {
        let app = ApplicationName::parse(app).expect("synthetic name");
        let callbacks = Callbacks::parse(&["https://test.invalid/callback"]).expect("callback");
        let sign_out = SignOutAddresses::default();
        let secret = [7; 32];
        let registered =
            self.store
                .register_application(&self.admin, &app, &callbacks, &sign_out, &secret);
        registered.await.expect("register").expect("accepted").id
    }

    /// The name and the mark of the theme in its newest event.
    async fn named(&self, theme: Uuid) -> (Option<String>, bool) {
        let events = self.store.audit_events(&AuditQuery::default()).await;
        let events = events.expect("events").events.into_iter();
        let mut of_theme = events.filter(|event| event.theme_id == Some(theme));
        let event = of_theme.next().expect("an event of the theme");
        (event.theme_name, event.theme_deleted)
    }
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_rename_keeps_everything_but_the_name() {
    let mut fixture = Fixture::new().await;
    let draft = fixture.create("test-draft", BUILT_IN).await;
    let done = fixture.published("test-done").await;
    let changed = fixture.changed("test-changed").await;
    let events = fixture.events().await.len();

    for (theme, new_name) in [
        (draft.theme, "test-draft-2"),
        (done.theme, "test-done-2"),
        (changed.theme, "test-changed-2"),
    ] {
        let before = (
            fixture.state(theme).await,
            fixture.store.published_address(theme).await,
        );
        let wanted = name(new_name);
        let renamed = fixture
            .store
            .rename_theme(&fixture.admin, theme, &wanted)
            .await;
        assert_eq!(renamed, Ok(Ok(true)));
        let after = (
            fixture.state(theme).await,
            fixture.store.published_address(theme).await,
        );
        assert_eq!(after, before);
        assert_eq!(
            fixture.named(theme).await,
            (Some(new_name.to_owned()), false)
        );
    }
    let member = session(
        &fixture.store,
        &mut fixture.raw,
        MEMBER,
        "test-member",
        false,
    )
    .await;
    let (store, admin) = (&fixture.store, &fixture.admin);
    let same = store
        .rename_theme(admin, draft.theme, &name("test-draft-2"))
        .await;
    assert_eq!(same, Ok(Ok(false)));
    let unknown = Uuid::from_u128(99);
    let not_admin = ThemeRejection::Account(AccountRejection::ActorNotAdministrator);
    for (actor, theme, new_name, refusal) in [
        (admin, draft.theme, "test-done-2", ThemeRejection::NameTaken),
        (admin, draft.theme, "graphite", ThemeRejection::NameTaken),
        (admin, GRAPHITE, "test-other", ThemeRejection::BuiltIn),
        (admin, GRAPHITE, "graphite", ThemeRejection::BuiltIn),
        (admin, unknown, "test-other", ThemeRejection::UnknownTheme),
        (&member, draft.theme, "test-other", not_admin),
    ] {
        let renamed = store.rename_theme(actor, theme, &name(new_name)).await;
        assert_eq!(renamed, Ok(Err(refusal)), "{new_name}");
    }
    execute(
        &mut fixture.raw,
        "DELETE FROM sso_sessions WHERE account_id = '00000000-0000-0000-0000-000000000002'",
    )
    .await;
    let ended = ThemeRejection::Account(AccountRejection::ActorSessionEnded);
    let other = name("test-other");
    let renamed = store.rename_theme(&fixture.second, draft.theme, &other);
    assert_eq!(renamed.await, Ok(Err(ended)));
    let deleted = store.delete_theme(&fixture.second, draft.theme).await;
    assert_eq!(deleted, Ok(Err(ended)));
    let deleted = store.delete_theme(&member, draft.theme).await;
    assert_eq!(deleted, Ok(Err(not_admin)));

    let ok = |theme| event(RENAME, ADMIN, Some(theme), None);
    let denied = |operation, actor, theme, reason| event(operation, actor, theme, Some(reason));
    let (id, not_admin, ended) = (draft.theme, "actor_not_administrator", "session_ended");
    let expected = [
        ok(draft.theme),
        ok(done.theme),
        ok(changed.theme),
        denied(RENAME, ADMIN, Some(id), "theme_name_taken"),
        denied(RENAME, ADMIN, Some(id), "theme_name_taken"),
        denied(RENAME, ADMIN, Some(GRAPHITE), "theme_built_in"),
        denied(RENAME, ADMIN, Some(GRAPHITE), "theme_built_in"),
        denied(RENAME, ADMIN, None, "unknown_theme"),
        denied(RENAME, MEMBER, Some(id), not_admin),
        denied(RENAME, SECOND_ADMIN, Some(id), ended),
        denied(DELETE, SECOND_ADMIN, Some(id), ended),
        denied(DELETE, MEMBER, Some(id), not_admin),
    ];
    assert_eq!(fixture.events().await[events..], expected);
    drop(fixture.raw);
    fixture.database.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_theme_is_deleted_only_when_nothing_uses_it() {
    let mut fixture = Fixture::new().await;
    let draft = fixture.create("test-draft", BUILT_IN).await;
    let done = fixture.published("test-done").await;
    let changed = fixture.changed("test-changed").await;
    let wiki = fixture.register("test-wiki").await;
    let (store, admin) = (&fixture.store, &fixture.admin);
    let in_use = Ok(Err(ThemeRejection::InUse));

    let used = Some(done.theme);
    let assigned = store.set_application_theme(admin, wiki, used).await;
    assert_eq!(assigned, Ok(Ok(true)));
    assert_eq!(store.delete_theme(admin, done.theme).await, in_use);
    let default = store.set_default_theme(admin, done.theme).await;
    assert_eq!(default, Ok(Ok(true)));
    assert_eq!(store.delete_theme(admin, done.theme).await, in_use);
    let cleared = store.set_application_theme(admin, wiki, None).await;
    assert_eq!(cleared, Ok(Ok(true)));
    assert_eq!(store.delete_theme(admin, done.theme).await, in_use);
    let default = store.set_default_theme(admin, NOSTROMO).await;
    assert_eq!(default, Ok(Ok(true)));
    let built_in = store.delete_theme(admin, GRAPHITE).await;
    assert_eq!(built_in, Ok(Err(ThemeRejection::BuiltIn)));

    let address = store.published_address(changed.theme).await;
    let published = address.expect("address").expect("published");
    for (theme, mut gone) in [
        (draft.theme, vec![draft.version]),
        (done.theme, vec![done.version]),
        (changed.theme, vec![changed.version, published]),
    ] {
        let mut deleted = store.delete_theme(admin, theme).await.expect("delete");
        if let Ok(addresses) = &mut deleted {
            addresses.sort_unstable();
        }
        gone.sort_unstable();
        assert_eq!(deleted, Ok(gone));
        let again = store.delete_theme(admin, theme).await;
        assert_eq!(again, Ok(Err(ThemeRejection::UnknownTheme)));
    }
    assert_eq!(count(&mut fixture.raw, "theme_versions").await, 0);
    assert_eq!(count(&mut fixture.raw, "theme_files").await, 0);
    for freed in ["test-draft", "test-done", "test-changed"] {
        fixture.create(freed, BUILT_IN).await;
    }
    drop(fixture.raw);
    fixture.database.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_deleted_theme_keeps_its_last_name_while_an_event_has_it() {
    let mut fixture = Fixture::new().await;
    let draft = fixture.create("test-first", BUILT_IN).await;
    let (store, admin) = (&fixture.store, &fixture.admin);
    let wanted = name("test-last");
    let renamed = store.rename_theme(admin, draft.theme, &wanted).await;
    assert_eq!(renamed, Ok(Ok(true)));
    let deleted = store.delete_theme(admin, draft.theme).await;
    assert!(deleted.expect("delete").is_ok());
    let last = (Some("test-last".to_owned()), true);
    assert_eq!(fixture.named(draft.theme).await, last);
    let taker = fixture.create("test-last", BUILT_IN).await;
    assert_ne!(taker.theme, draft.theme);
    assert_eq!(fixture.named(draft.theme).await, last);
    assert_eq!(fixture.store.delete_unused_names().await, Ok(0));
    execute(&mut fixture.raw, "DELETE FROM audit_events").await;
    assert_eq!(fixture.store.delete_unused_names().await, Ok(1));
    drop(fixture.raw);
    fixture.database.drop_database().await;
}

/// What may happen to a theme while it is deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rival {
    Assign,
    Default,
    Rename,
    Save,
    Publish,
    Discard,
    Duplicate,
    Delete,
}

const RIVALS: [Rival; 8] = [
    Rival::Assign,
    Rival::Default,
    Rival::Rename,
    Rival::Save,
    Rival::Publish,
    Rival::Discard,
    Rival::Duplicate,
    Rival::Delete,
];

/// Neither side may fail as a service: a deadlock would.
struct Race<'a> {
    store: &'a PostgresStore,
    actor: &'a ActiveSession,
    theme: ThemeDraft,
    application: Uuid,
    new_name: ThemeName,
}

impl Race<'_> {
    async fn run(&self, rival: Rival) -> Result<(), ThemeRejection> {
        let (store, actor) = (self.store, self.actor);
        let ThemeDraft { theme, version } = self.theme;
        let done = "no dependency error";
        match rival {
            Rival::Assign => {
                let assigned = store.set_application_theme(actor, self.application, Some(theme));
                assigned.await.expect(done).map(drop)
            }
            Rival::Default => {
                let assigned = store.set_default_theme(actor, theme);
                assigned.await.expect(done).map(drop)
            }
            Rival::Rename => {
                let renamed = store.rename_theme(actor, theme, &self.new_name);
                renamed.await.expect(done).map(drop)
            }
            Rival::Save => {
                let file = code(CodeFile::Style, "b {}");
                let saved = store.save_theme_file(actor, theme, version, &file);
                saved.await.expect(done).map(drop)
            }
            Rival::Publish => {
                let published = store.publish_theme(actor, theme, version, false);
                published.await.expect(done).map(drop)
            }
            Rival::Discard => {
                let discarded = store.discard_draft(actor, theme, version);
                discarded.await.expect(done).map(drop)
            }
            Rival::Duplicate => {
                let source = ThemeSource::Stored(theme);
                let copied = store.create_theme(actor, &self.new_name, source);
                copied.await.expect(done).map(drop)
            }
            Rival::Delete => {
                let deleted = store.delete_theme(actor, theme);
                deleted.await.expect(done).map(drop)
            }
        }
    }
}

/// The delete, checked against the database: gone with one event and one kept name, or whole.
async fn settled(fixture: &mut Fixture, theme: Uuid) {
    let found: (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM themes WHERE id = $1), \
         (SELECT count(*) FROM audit_events WHERE theme_id = $1 \
          AND operation = 'theme_delete' AND outcome = 'success'), \
         (SELECT count(*) FROM deleted_names WHERE kind = 'theme' AND id = $1)",
    )
    .bind(theme)
    .fetch_one(&mut fixture.raw)
    .await
    .expect("counts");
    assert!(found == (0, 1, 1) || found == (1, 0, 0), "{found:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_delete_that_races_ends_done_or_refused() {
    let mut fixture = Fixture::new().await;
    let store = fixture.store.clone();
    let (admin, second) = (fixture.admin.clone(), fixture.second.clone());
    let application = fixture.register("test-wiki").await;
    let mut round = 0;
    // Each side first once behind the row, then as they come.
    let orders = [Some(true), Some(false)].into_iter().chain([None; 10]);
    for order in orders {
        for rival in RIVALS {
            round += 1;
            let theme = fixture.changed(&format!("test-{round}")).await;
            let race = Race {
                store: &store,
                actor: &second,
                theme,
                application,
                new_name: name(&format!("test-other-{round}")),
            };
            let delete = async {
                let deleted = store.delete_theme(&admin, theme.theme).await;
                deleted.expect("no dependency error").map(drop)
            };
            let (deleted, other) = match order {
                Some(true) => {
                    let both = fixture.behind_the_row(theme.theme, delete, race.run(rival));
                    both.await
                }
                Some(false) => {
                    let both = fixture.behind_the_row(theme.theme, race.run(rival), delete);
                    let (other, deleted) = both.await;
                    (deleted, other)
                }
                None => tokio::join!(delete, race.run(rival)),
            };
            let gone = Err(ThemeRejection::UnknownTheme);
            let delete_first = (Ok(()), gone);
            let rival_first = match rival {
                Rival::Assign | Rival::Default => (Err(ThemeRejection::InUse), Ok(())),
                Rival::Delete => (gone, Ok(())),
                _ => (Ok(()), Ok(())),
            };
            let outcome = (deleted, other);
            match order {
                Some(true) => assert_eq!(outcome, delete_first, "{rival:?}"),
                Some(false) => assert_eq!(outcome, rival_first, "{rival:?}"),
                None => assert!(
                    outcome == delete_first || outcome == rival_first,
                    "{rival:?} {outcome:?}"
                ),
            }
            settled(&mut fixture, theme.theme).await;
            let cleared = store.set_application_theme(&admin, application, None);
            cleared.await.expect("clear").expect("accepted");
            let default = store.set_default_theme(&admin, NOSTROMO);
            default.await.expect("default").expect("accepted");
            // Twenty own themes are the limit.
            execute(&mut fixture.raw, "DELETE FROM themes WHERE NOT built_in").await;
        }
    }

    let orders = [(true, false), (true, true)].into_iter();
    for (held, swap) in orders.chain([(false, false); 10]) {
        round += 1;
        let one = fixture.create(&format!("test-one-{round}"), BUILT_IN).await;
        let two = fixture.create(&format!("test-two-{round}"), BUILT_IN).await;
        let (first, last) = if swap { (two, one) } else { (one, two) };
        let wanted = name(&format!("test-wanted-{round}"));
        let a = store.rename_theme(&admin, first.theme, &wanted);
        let b = store.rename_theme(&second, last.theme, &wanted);
        let (a, b) = if held {
            fixture.behind_the_row(first.theme, a, b).await
        } else {
            tokio::join!(a, b)
        };
        let results = [a.expect("rename"), b.expect("rename")];
        let taken = Err(ThemeRejection::NameTaken);
        if held {
            assert_eq!(results, [Ok(true), taken]);
        } else {
            assert!(results.contains(&Ok(true)) && results.contains(&taken));
        }
        execute(&mut fixture.raw, "DELETE FROM themes WHERE NOT built_in").await;
    }
    drop(store);
    drop(fixture.raw);
    fixture.database.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_theme_holds_twenty_files_and_three_megabytes() {
    let mut fixture = Fixture::new().await;
    let full: &'static [u8] = vec![b'a'; MAX_THEME_FILE].leak();
    let two: &[(&'static str, &'static [u8])] = &[("a.png", full), ("b.png", full)];
    let big = fixture.create("test-big", ThemeSource::BuiltIn(two)).await;
    let exact = "a".repeat(MAX_THEME - 2 * MAX_THEME_FILE);
    let base = fixture
        .save(big.theme, big.version, CodeFile::Style, &exact)
        .await;
    let before = fixture.snapshot().await;
    let over_file = "a".repeat(MAX_THEME_FILE + 1);
    for (file, body) in [
        (CodeFile::Scene, "a"),
        (CodeFile::Style, over_file.as_str()),
    ] {
        let store = &fixture.store;
        let file = code(file, body);
        let saved = store.save_theme_file(&fixture.admin, big.theme, base, &file);
        assert_eq!(saved.await, Ok(Err(ThemeRejection::TooLarge)));
    }
    assert_eq!(fixture.snapshot().await, before);

    let many: Vec<(&'static str, &'static [u8])> = (0..19)
        .map(|number| (&*format!("{number}.png").leak(), &b"x"[..]))
        .collect();
    let many = fixture
        .create("test-many", ThemeSource::BuiltIn(&many))
        .await;
    let base = fixture
        .save(many.theme, many.version, CodeFile::Style, "a {}")
        .await;
    let store = &fixture.store;
    let file = code(CodeFile::Scene, "a");
    let saved = store.save_theme_file(&fixture.admin, many.theme, base, &file);
    assert_eq!(saved.await, Ok(Err(ThemeRejection::TooManyFiles)));
    // Replacing at twenty adds none.
    fixture
        .save(many.theme, base, CodeFile::Style, "b {}")
        .await;
    fixture.drop_database().await;
}

/// The smallest start of a PNG, padded to `size`.
fn png(size: usize) -> Vec<u8> {
    let mut body = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
    body.resize(size.max(body.len()), 0);
    body
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn two_uploads_on_one_base_cannot_pass_a_limit_together() {
    let mut fixture = Fixture::new().await;
    let full: &'static [u8] = vec![b'a'; MAX_THEME_FILE].leak();
    let nineteen: Vec<(&'static str, &'static [u8])> = (0..19)
        .map(|number| (&*format!("{number}.png").leak(), &b"x"[..]))
        .collect();
    let two = vec![("a.png", full), ("b.png", full)];
    let cases = [
        (
            "test-count",
            nineteen,
            png(16),
            ThemeRejection::TooManyFiles,
        ),
        (
            "test-size",
            two,
            png(MAX_THEME_FILE),
            ThemeRejection::TooLarge,
        ),
    ];
    for (theme_name, files, body, refusal) in cases {
        let theme = fixture
            .create(theme_name, ThemeSource::BuiltIn(&files))
            .await;
        let (id, base) = (theme.theme, theme.version);
        let store = fixture.store.clone();
        let (admin, second) = (fixture.admin.clone(), fixture.second.clone());
        let first = UploadedFile::parse("first.png", &body).expect("png");
        let other = UploadedFile::parse("other.png", &body).expect("png");
        let (a, b) = fixture
            .behind_the_row(
                id,
                store.save_theme_file(&admin, id, base, &first),
                store.save_theme_file(&second, id, base, &other),
            )
            .await;
        let (a, b) = (a.expect("save"), b.expect("save"));
        let (saved, lost, loser) = match (a, b) {
            (Ok(saved), lost) => (saved, lost, &other),
            (lost, Ok(saved)) => (saved, lost, &first),
            refused => panic!("nothing was saved: {refused:?}"),
        };
        assert_eq!(lost, Err(ThemeRejection::Changed), "{theme_name}");
        let again = store.save_theme_file(&admin, id, saved.version, loser);
        assert_eq!(again.await, Ok(Err(refusal)), "{theme_name}");
    }
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn removing_a_file_leaves_what_is_published_and_an_absent_one_changes_nothing() {
    let mut fixture = Fixture::new().await;
    let svg: &[u8] = b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>";
    let files: Vec<(&'static str, &'static [u8])> = [FILES, &[("logo.svg", svg)]].concat();
    let theme = fixture
        .create("test-theme", ThemeSource::BuiltIn(&files))
        .await;
    let id = theme.theme;

    // Only a publish reads the body of an SVG.
    for (bodies, read) in [(Bodies::Code, false), (Bodies::Checked, true)] {
        let detail = fixture.store.theme_detail(id, bodies).await;
        let held = detail.expect("detail").expect("known").content;
        let mut held = held.expect("own").files.into_iter();
        let logo = held.find(|file| file.name.as_str() == "logo.svg");
        assert_eq!(logo.expect("logo").body.is_some(), read);
    }
    fixture.publish(id, theme.version).await;
    let copy = fixture.create("test-copy", ThemeSource::Stored(id)).await;
    assert!(fixture.file(copy.version, "font.woff2").await.is_some());

    let font = AssetName::parse("font.woff2").expect("name");
    let absent = AssetName::parse("none.png").expect("name");
    let store = &fixture.store;
    let admin = &fixture.admin;
    let nothing = store.remove_theme_file(admin, id, theme.version, &absent);
    let nothing = nothing.await.expect("remove").expect("accepted");
    assert_eq!(
        (nothing.version, nothing.state, nothing.retired),
        (theme.version, ThemeState::Published, None)
    );
    let stale = store.remove_theme_file(admin, id, Uuid::from_u128(99), &absent);
    assert_eq!(stale.await, Ok(Err(ThemeRejection::Changed)));

    let removed = store.remove_theme_file(admin, id, theme.version, &font);
    let removed = removed.await.expect("remove").expect("accepted");
    assert_eq!(
        (removed.state, removed.retired),
        (ThemeState::Changed, None)
    );
    assert_eq!(fixture.file(removed.version, "font.woff2").await, None);
    assert!(fixture.file(theme.version, "font.woff2").await.is_some());
    let logo = AssetName::parse("logo.svg").expect("name");
    let next = fixture
        .store
        .remove_theme_file(&fixture.admin, id, removed.version, &logo);
    let next = next.await.expect("remove").expect("accepted");
    assert_eq!(next.retired, Some(removed.version));
    assert_eq!(fixture.events().await.len(), 3);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn every_built_in_theme_can_be_copied_and_saved() {
    let fixture = Fixture::new().await;
    let themes = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("themes");
    for theme in ["graphite", "nostromo", "poster", "orchard", "ridge"] {
        // Built-in files live as long as the binary, so the source asks for `'static`.
        let files: Vec<(&'static str, &'static [u8])> = std::fs::read_dir(themes.join(theme))
            .expect("theme")
            .map(|entry| {
                let path = entry.expect("entry").path();
                let name = path.file_name().and_then(|n| n.to_str()).expect("name");
                let body = std::fs::read(&path).expect("file");
                (&*name.to_owned().leak(), &*body.leak())
            })
            .collect();
        let copy = format!("test-{theme}");
        let created = fixture.create(&copy, ThemeSource::BuiltIn(&files)).await;
        fixture
            .save(created.theme, created.version, CodeFile::Style, "a {}")
            .await;
    }
    fixture.drop_database().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn two_administrators_on_one_base_cannot_both_change_a_theme() {
    let mut fixture = Fixture::new().await;
    let store = fixture.store.clone();
    let (admin, second) = (fixture.admin.clone(), fixture.second.clone());
    let changed = Err(ThemeRejection::Changed);

    for published in [false, true] {
        let label = if published { "published" } else { "draft" };
        let make = |what: &str| format!("test-{what}-{label}");

        let theme = fixture.create(&make("save"), BUILT_IN).await;
        if published {
            fixture.publish(theme.theme, theme.version).await;
        }
        let (id, base) = (theme.theme, theme.version);
        let (a, b) = fixture
            .behind_the_row(
                id,
                store.save_theme_file(&admin, id, base, &code(CodeFile::Style, "a {}")),
                store.save_theme_file(&second, id, base, &code(CodeFile::Style, "b {}")),
            )
            .await;
        let saves = [a.expect("save"), b.expect("save")];
        assert_eq!(
            saves.iter().filter(|save| save.is_ok()).count(),
            1,
            "{label}"
        );
        assert!(saves.contains(&changed), "{label}");

        // Whoever goes first, what gets published or discarded is what was asked for.
        let theme = fixture.create(&make("publish"), BUILT_IN).await;
        let id = theme.theme;
        let mut base = theme.version;
        let mut at_base = b"body {}".to_vec();
        if published {
            fixture.publish(id, base).await;
            base = fixture.save(id, base, CodeFile::Style, "c {}").await;
            at_base = b"c {}".to_vec();
        }
        let events = fixture.events().await.len();
        let (save, publish) = fixture
            .behind_the_row(
                id,
                store.save_theme_file(&admin, id, base, &code(CodeFile::Style, "d {}")),
                store.publish_theme(&second, id, base, false),
            )
            .await;
        let (save, publish) = (save.expect("save"), publish.expect("publish"));
        match publish {
            // Published first: the save starts a new draft from the same address.
            // What was published is what was at the base, without the save that followed.
            Ok(true) => {
                assert!(save.is_ok(), "{label}");
                assert_eq!(fixture.file(base, "theme.css").await, Some(at_base));
            }
            other => {
                assert_eq!(other, Err(ThemeRejection::Changed), "{label}");
                if published {
                    let served = fixture.file(theme.version, "theme.css").await;
                    assert_eq!(served, Some(b"body {}".to_vec()));
                }
                let refusal = event(PUBLISH, SECOND_ADMIN, Some(id), Some("theme_changed"));
                assert_eq!(fixture.events().await[events..], [refusal], "{label}");
            }
        }
        if let Ok(saved) = save {
            assert_eq!(
                fixture.file(saved.version, "theme.css").await,
                Some(b"d {}".to_vec())
            );
        }

        let theme = fixture.create(&make("discard"), BUILT_IN).await;
        let id = theme.theme;
        let mut base = theme.version;
        if published {
            fixture.publish(id, base).await;
            base = fixture.save(id, base, CodeFile::Style, "c {}").await;
        }
        let (save, discard) = fixture
            .behind_the_row(
                id,
                store.save_theme_file(&admin, id, base, &code(CodeFile::Style, "d {}")),
                store.discard_draft(&second, id, base),
            )
            .await;
        let (save, discard) = (save.expect("save"), discard.expect("discard"));
        match save {
            Ok(_) => assert_eq!(discard, Err(ThemeRejection::Changed), "{label}"),
            Err(refusal) => {
                assert_eq!(discard, Ok(true), "{label}");
                let gone = if published {
                    ThemeRejection::Changed
                } else {
                    ThemeRejection::UnknownTheme
                };
                assert_eq!(refusal, gone, "{label}");
            }
        }
    }
    drop(store);
    drop(fixture.raw);
    fixture.database.drop_database().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn only_a_published_theme_is_assigned_and_a_delete_does_not_deadlock() {
    let fixture = Fixture::new().await;
    let app = ApplicationName::parse("test-wiki").expect("synthetic name");
    let callbacks = Callbacks::parse(&["https://test.invalid/callback"]).expect("callback");
    let sign_out = SignOutAddresses::default();
    let registered = fixture
        .store
        .register_application(&fixture.admin, &app, &callbacks, &sign_out, &[7; 32])
        .await;
    let wiki = registered.expect("register").expect("accepted").id;

    for round in 0..10 {
        let draft = fixture.create(&format!("test-{round}"), BUILT_IN).await;
        let theme = Some(draft.theme);
        let (assigned, discarded) = tokio::join!(
            fixture
                .store
                .set_application_theme(&fixture.admin, wiki, theme),
            fixture
                .store
                .discard_draft(&fixture.second, draft.theme, draft.version),
        );
        assert_eq!(discarded, Ok(Ok(true)));
        let refusals = [ThemeRejection::NotPublished, ThemeRejection::UnknownTheme];
        let refused = assigned.expect("assign").expect_err("never assigned");
        assert!(refusals.contains(&refused), "{refused:?}");
    }

    let draft = fixture.create("test-kept", BUILT_IN).await;
    let not_published = Ok(Err(ThemeRejection::NotPublished));
    let store = &fixture.store;
    let admin = &fixture.admin;
    let own = store.set_application_theme(admin, wiki, Some(draft.theme));
    assert_eq!(own.await, not_published);
    let default = store.set_default_theme(admin, draft.theme).await;
    assert_eq!(default, not_published);

    // With a draft over the published version it stays assignable.
    fixture.publish(draft.theme, draft.version).await;
    fixture
        .save(draft.theme, draft.version, CodeFile::Style, "a {}")
        .await;
    let store = &fixture.store;
    let admin = &fixture.admin;
    let own = store.set_application_theme(admin, wiki, Some(draft.theme));
    assert_eq!(own.await, Ok(Ok(true)));
    assert_eq!(store.delete_application(admin, wiki).await, Ok(Ok(())));
    let kept = fixture.state(draft.theme).await.map(|(state, _)| state);
    assert_eq!(kept, Some(ThemeState::Changed));
    assert!(fixture.file(draft.version, "theme.css").await.is_some());

    // A refused assignment keeps both names after its application and theme are gone.
    let gone = fixture.create("test-gone", BUILT_IN).await;
    let app = ApplicationName::parse("test-blog").expect("synthetic name");
    let registered = fixture
        .store
        .register_application(&fixture.admin, &app, &callbacks, &sign_out, &[8; 32])
        .await;
    let blog = registered.expect("register").expect("accepted").id;
    let store = &fixture.store;
    let admin = &fixture.admin;
    let refused = store.set_application_theme(admin, blog, Some(gone.theme));
    assert_eq!(refused.await, not_published);
    assert_eq!(store.delete_application(admin, blog).await, Ok(Ok(())));
    let discarded = store.discard_draft(admin, gone.theme, gone.version);
    assert_eq!(discarded.await, Ok(Ok(true)));
    assert!(store.delete_unused_names().await.is_ok());
    let query = AuditQuery {
        operation: Some(AuditOperation::ApplicationThemeChange),
        ..AuditQuery::default()
    };
    let page = store.audit_events(&query).await.expect("events");
    let last = &page.events[0];
    let names = (last.application_name.as_deref(), last.theme_name.as_deref());
    assert_eq!(names, (Some("test-blog"), Some("test-gone")));
    fixture.drop_database().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn publishes_and_duplicates_at_once_see_one_whole_version() {
    let mut fixture = Fixture::new().await;
    let store = fixture.store.clone();
    let (admin, second) = (fixture.admin.clone(), fixture.second.clone());

    let theme = fixture.create("test-twice", BUILT_IN).await;
    let (id, base) = (theme.theme, theme.version);
    let events = fixture.events().await.len();
    let (a, b) = fixture
        .behind_the_row(
            id,
            store.publish_theme(&admin, id, base, false),
            store.publish_theme(&second, id, base, false),
        )
        .await;
    let published = [a.expect("publish"), b.expect("publish")];
    assert!(published.contains(&Ok(true)) && published.contains(&Ok(false)));
    let written = fixture.events().await.split_off(events);
    assert_eq!(written.len(), 1);
    assert_eq!(written[0].3, None);

    for (round, discard) in [false, true].into_iter().enumerate() {
        let source = fixture
            .create(&format!("test-source-{round}"), BUILT_IN)
            .await;
        let (id, base) = (source.theme, source.version);
        let copy_name = name(&format!("test-copy-{round}"));
        let change = async {
            if discard {
                let discarded = store.discard_draft(&second, id, base).await;
                assert_eq!(discarded, Ok(Ok(true)));
            } else {
                let file = code(CodeFile::Style, "d {}");
                let saved = store.save_theme_file(&second, id, base, &file);
                assert!(matches!(saved.await, Ok(Ok(_))));
            }
        };
        let copy = store.create_theme(&admin, &copy_name, ThemeSource::Stored(id));
        let (copy, ()) = fixture.behind_the_row(id, copy, change).await;
        match copy.expect("create") {
            Ok(copy) => {
                for (file, body) in FILES {
                    let copied = fixture.file(copy.version, file).await.expect("copied");
                    let saved = !discard && *file == "theme.css" && copied == b"d {}";
                    assert!(saved || copied == *body, "{file}");
                }
            }
            Err(refusal) => {
                assert_eq!((discard, refusal), (true, ThemeRejection::UnknownTheme));
                fixture.create(copy_name.as_str(), BUILT_IN).await;
            }
        }
    }

    let callbacks = Callbacks::parse(&["https://test.invalid/callback"]).expect("callback");
    let sign_out = SignOutAddresses::default();
    for round in 0..10u8 {
        let app = ApplicationName::parse(&format!("test-app-{round}")).expect("synthetic name");
        let secret = [round; 32];
        let registered = store.register_application(&admin, &app, &callbacks, &sign_out, &secret);
        let app = registered.await.expect("register").expect("accepted").id;
        let (deleted, assigned) = tokio::join!(
            store.delete_application(&admin, app),
            store.set_application_theme(&second, app, Some(GRAPHITE)),
        );
        assert_eq!(deleted, Ok(Ok(())));
        let gone = Err(ThemeRejection::UnknownApplication);
        let assigned = assigned.expect("assign");
        assert!(assigned == Ok(true) || assigned == gone, "{assigned:?}");
    }
    drop(store);
    drop(fixture.raw);
    fixture.database.drop_database().await;
}
