mod common;

use common::{TestDatabase, ThemeAuditRow, count, execute, theme_audit_rows};
use kauth::domain::{
    AccountRejection, ActiveSession, ApplicationName, AuditOperation, AuditQuery,
    AuthorizationRequest, BrowserToken, Callbacks, GRAPHITE, GroupName, NOSTROMO, Scopes,
    SignOutAddresses, ThemeFileName, ThemeRejection, TokenPurpose,
};
use kauth::storage::{DependencyError, PostgresStore};
use sqlx::PgConnection;
use uuid::Uuid;

const ADMIN: Uuid = Uuid::from_u128(1);
const SECOND_ADMIN: Uuid = Uuid::from_u128(2);
const MEMBER: Uuid = Uuid::from_u128(3);
const CALLBACK: &str = "https://test.invalid/callback";

const APPLICATION_CHANGE: &str = "application_theme_change";
const DEFAULT_CHANGE: &str = "default_theme_change";

fn row(
    operation: &str,
    actor: Uuid,
    application: Option<Uuid>,
    theme: Option<Uuid>,
    reason: Option<&str>,
) -> ThemeAuditRow {
    let outcome = if reason.is_some() {
        "denied"
    } else {
        "success"
    };
    (
        operation.to_owned(),
        outcome.to_owned(),
        Some(actor),
        application,
        theme,
        reason.map(str::to_owned),
    )
}

struct Fixture {
    database: TestDatabase,
    store: PostgresStore,
    raw: PgConnection,
}

impl Fixture {
    async fn new() -> Self {
        let database = TestDatabase::create().await;
        let store = database.store().await;
        store.migrate().await.expect("migrate");
        let mut raw = database.raw().await;
        for (id, username, administrator) in [
            (ADMIN, "test-admin", true),
            (SECOND_ADMIN, "test-second", true),
            (MEMBER, "test-member", false),
        ] {
            sqlx::query(
                "INSERT INTO accounts (id, username, status, is_administrator, activated_at) \
                 VALUES ($1, $2, 'active', $3, now())",
            )
            .bind(id)
            .bind(username)
            .bind(administrator)
            .execute(&mut raw)
            .await
            .expect("insert account");
        }
        Self {
            database,
            store,
            raw,
        }
    }

    /// The session and the hash of its token.
    async fn session(&mut self, account_id: Uuid) -> (ActiveSession, [u8; 32]) {
        let token = BrowserToken::generate()
            .expect("token")
            .hash(TokenPurpose::Session);
        sqlx::query("INSERT INTO sso_sessions (account_id, token_hash) VALUES ($1, $2)")
            .bind(account_id)
            .bind(token.as_slice())
            .execute(&mut self.raw)
            .await
            .expect("session");
        let used = self.store.use_session(&token).await.expect("use");
        (used.expect("live session"), token)
    }

    async fn application(&self, actor: &ActiveSession, raw: &str) -> Uuid {
        let registered = self
            .store
            .register_application(
                actor,
                &ApplicationName::parse(raw).expect("synthetic name"),
                &Callbacks::parse(&[CALLBACK]).expect("synthetic callback"),
                &SignOutAddresses::default(),
                &[7; 32],
            )
            .await;
        registered.expect("register").expect("accepted").id
    }

    async fn theme_of(&self, application: Uuid) -> Option<Uuid> {
        let entry = self.store.application_entry(application).await;
        entry.expect("entry").map(|entry| entry.theme.theme)
    }

    async fn drop_database(self) {
        drop((self.store, self.raw));
        self.database.drop_database().await;
    }
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn an_application_reads_its_own_theme_else_the_default() {
    let mut fixture = Fixture::new().await;
    let (actor, _) = fixture.session(ADMIN).await;
    let wiki = fixture.application(&actor, "test-wiki").await;
    let entry = fixture.store.application_entry(wiki).await;
    let entry = entry.expect("entry").expect("known");
    assert_eq!(entry.callbacks.iter().collect::<Vec<_>>(), [CALLBACK]);
    assert_eq!(entry.theme.theme, NOSTROMO);
    assert_eq!(entry.theme.version, None, "built in");

    let store = &fixture.store;
    let own = store.set_application_theme(&actor, wiki, Some(GRAPHITE));
    assert_eq!(own.await, Ok(Ok(true)));
    assert_eq!(fixture.theme_of(wiki).await, Some(GRAPHITE));
    let cleared = fixture.store.set_application_theme(&actor, wiki, None);
    assert_eq!(cleared.await, Ok(Ok(true)));
    assert_eq!(fixture.theme_of(wiki).await, Some(NOSTROMO));
    let default = fixture.store.set_default_theme(&actor, GRAPHITE).await;
    assert_eq!(default, Ok(Ok(true)));
    assert_eq!(fixture.theme_of(wiki).await, Some(GRAPHITE));
    assert_eq!(fixture.theme_of(Uuid::from_u128(9)).await, None);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn without_the_default_row_sign_in_keeps_working() {
    let mut fixture = Fixture::new().await;
    let (actor, _) = fixture.session(ADMIN).await;
    let wiki = fixture.application(&actor, "test-wiki").await;
    let photos = fixture.application(&actor, "test-photos").await;
    let own = fixture
        .store
        .set_application_theme(&actor, photos, Some(GRAPHITE))
        .await;
    assert_eq!(own, Ok(Ok(true)));
    execute(&mut fixture.raw, "DELETE FROM default_theme").await;

    assert_eq!(fixture.theme_of(wiki).await, Some(NOSTROMO));
    assert_eq!(fixture.theme_of(photos).await, Some(GRAPHITE));
    assert_eq!(fixture.theme_of(Uuid::from_u128(9)).await, None);
    let overview = fixture.store.theme_overview().await.expect("overview");
    assert_eq!(overview.default_theme, NOSTROMO);
    let set = fixture.store.set_default_theme(&actor, GRAPHITE).await;
    assert_eq!(set, Err(DependencyError::Other));
    let rows = theme_audit_rows(&mut fixture.raw).await;
    assert_eq!(rows.len(), 1, "only the assignment");
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn each_change_is_audited_with_names_and_the_same_choice_is_not() {
    let mut fixture = Fixture::new().await;
    let (actor, _) = fixture.session(ADMIN).await;
    let wiki = fixture.application(&actor, "test-wiki").await;
    let store = &fixture.store;

    let unchanged = store.set_application_theme(&actor, wiki, None).await;
    assert_eq!(unchanged, Ok(Ok(false)));
    let unchanged = store.set_default_theme(&actor, NOSTROMO).await;
    assert_eq!(unchanged, Ok(Ok(false)));
    for changed in [true, false] {
        let own = store.set_application_theme(&actor, wiki, Some(GRAPHITE));
        assert_eq!(own.await, Ok(Ok(changed)));
        let default = store.set_default_theme(&actor, GRAPHITE).await;
        assert_eq!(default, Ok(Ok(changed)));
    }
    let overview = store.theme_overview().await.expect("overview");
    let names: Vec<_> = overview.themes.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(
        names,
        ["nostromo", "graphite", "poster", "orchard", "ridge"]
    );
    let built_in = |theme: &kauth::domain::Theme| theme.state == kauth::domain::ThemeState::BuiltIn;
    assert!(overview.themes.iter().all(built_in));
    assert_eq!(overview.default_theme, GRAPHITE);
    assert_eq!(overview.applications.len(), 1);
    assert_eq!(overview.applications[0].application_id, wiki);
    assert_eq!(overview.applications[0].theme_id, Some(GRAPHITE));
    let cleared = store.set_application_theme(&actor, wiki, None).await;
    assert_eq!(cleared, Ok(Ok(true)));

    let expected = [
        row(APPLICATION_CHANGE, ADMIN, Some(wiki), Some(GRAPHITE), None),
        row(DEFAULT_CHANGE, ADMIN, None, Some(GRAPHITE), None),
        row(APPLICATION_CHANGE, ADMIN, Some(wiki), None, None),
    ];
    assert_eq!(theme_audit_rows(&mut fixture.raw).await, expected);
    let query = AuditQuery {
        operation: Some(AuditOperation::ApplicationThemeChange),
        ..AuditQuery::default()
    };
    let page = fixture.store.audit_events(&query).await.expect("events");
    let named: Vec<_> = page
        .events
        .iter()
        .map(|event| {
            let application = event.application_name.as_deref();
            (application, event.theme_name.as_deref())
        })
        .collect();
    let wiki_name = Some("test-wiki");
    assert_eq!(named, [(wiki_name, None), (wiki_name, Some("graphite"))]);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn unknown_ids_and_refused_actors_change_nothing_and_are_audited() {
    let mut fixture = Fixture::new().await;
    let (actor, _) = fixture.session(ADMIN).await;
    let (member, _) = fixture.session(MEMBER).await;
    let (ended, _) = fixture.session(SECOND_ADMIN).await;
    sqlx::query("UPDATE sso_sessions SET ended_at = clock_timestamp() WHERE id = $1")
        .bind(ended.id)
        .execute(&mut fixture.raw)
        .await
        .expect("end session");
    let wiki = fixture.application(&actor, "test-wiki").await;
    let unknown = Uuid::from_u128(9);
    let store = &fixture.store;

    let refused = store.set_application_theme(&actor, unknown, Some(GRAPHITE));
    assert_eq!(refused.await, Ok(Err(ThemeRejection::UnknownApplication)));
    let refused = store.set_application_theme(&actor, wiki, Some(unknown));
    assert_eq!(refused.await, Ok(Err(ThemeRejection::UnknownTheme)));
    let refused = store.set_default_theme(&actor, unknown).await;
    assert_eq!(refused, Ok(Err(ThemeRejection::UnknownTheme)));
    let not_administrator = AccountRejection::ActorNotAdministrator;
    let refused = store.set_application_theme(&member, wiki, Some(GRAPHITE));
    let expected = Ok(Err(ThemeRejection::Account(not_administrator)));
    assert_eq!(refused.await, expected);
    let refused = store.set_default_theme(&ended, GRAPHITE).await;
    let session_ended = AccountRejection::ActorSessionEnded;
    assert_eq!(refused, Ok(Err(ThemeRejection::Account(session_ended))));

    let graphite = Some(GRAPHITE);
    let unknown_application = Some("unknown_application");
    let unknown_theme = Some("unknown_theme");
    let expected = [
        row(
            APPLICATION_CHANGE,
            ADMIN,
            None,
            graphite,
            unknown_application,
        ),
        row(APPLICATION_CHANGE, ADMIN, Some(wiki), None, unknown_theme),
        row(DEFAULT_CHANGE, ADMIN, None, None, unknown_theme),
        row(
            APPLICATION_CHANGE,
            MEMBER,
            Some(wiki),
            graphite,
            Some("actor_not_administrator"),
        ),
        row(
            DEFAULT_CHANGE,
            SECOND_ADMIN,
            None,
            graphite,
            Some("session_ended"),
        ),
    ];
    assert_eq!(theme_audit_rows(&mut fixture.raw).await, expected);
    assert_eq!(fixture.theme_of(wiki).await, Some(NOSTROMO));
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_failed_audit_insert_undoes_the_change() {
    let mut fixture = Fixture::new().await;
    let (actor, _) = fixture.session(ADMIN).await;
    let wiki = fixture.application(&actor, "test-wiki").await;
    execute(
        &mut fixture.raw,
        "ALTER TABLE audit_events ADD CONSTRAINT blocked \
         CHECK (operation NOT LIKE '%theme_change')",
    )
    .await;
    let store = &fixture.store;
    let own = store.set_application_theme(&actor, wiki, Some(GRAPHITE));
    assert_eq!(own.await, Err(DependencyError::Other));
    let default = store.set_default_theme(&actor, GRAPHITE).await;
    assert_eq!(default, Err(DependencyError::Other));
    let overview = store.theme_overview().await.expect("overview");
    assert_eq!(overview.default_theme, NOSTROMO);
    assert_eq!(overview.applications[0].theme_id, None);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn an_application_with_a_theme_can_be_deleted() {
    let mut fixture = Fixture::new().await;
    let (actor, _) = fixture.session(ADMIN).await;
    let wiki = fixture.application(&actor, "test-wiki").await;
    let store = &fixture.store;
    let own = store.set_application_theme(&actor, wiki, Some(GRAPHITE));
    assert_eq!(own.await, Ok(Ok(true)));
    assert_eq!(store.delete_application(&actor, wiki).await, Ok(Ok(())));
    assert_eq!(count(&mut fixture.raw, "applications").await, 0);
    assert_eq!(count(&mut fixture.raw, "themes").await, 5);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn the_tables_of_versions_bound_what_they_hold() {
    let mut fixture = Fixture::new().await;
    let raw = &mut fixture.raw;
    assert_eq!(count(raw, "theme_versions").await, 0);
    let theme: Uuid =
        sqlx::query_scalar("INSERT INTO themes (name) VALUES ('test-theme') RETURNING id")
            .fetch_one(&mut *raw)
            .await
            .expect("theme");
    let version = "INSERT INTO theme_versions (theme_id, state) VALUES ($1, $2) RETURNING id";
    let draft: Uuid = sqlx::query_scalar(version)
        .bind(theme)
        .bind("draft")
        .fetch_one(&mut *raw)
        .await
        .expect("draft");
    for refused in ["draft", "built_in"] {
        let query = sqlx::query(version).bind(theme).bind(refused);
        assert!(query.execute(&mut *raw).await.is_err(), "{refused}");
    }

    let file = "INSERT INTO theme_files (version_id, name, body) VALUES ($1, $2, $3)";
    let longest = "a".repeat(64);
    let too_long = "a".repeat(65);
    for name in [
        "theme.css",
        "A-1_b.png",
        &longest,
        &too_long,
        "",
        "..",
        ".hidden",
        "a/b",
        "a b",
        "-a",
        "é.css",
        "a\n",
    ] {
        let query = sqlx::query(file)
            .bind(draft)
            .bind(name)
            .bind(Vec::<u8>::new());
        let stored = query.execute(&mut *raw).await.is_ok();
        assert_eq!(stored, ThemeFileName::parse(name).is_some(), "{name:?}");
    }
    for (name, size, fits) in [("full", 1_048_576, true), ("over", 1_048_577, false)] {
        let query = sqlx::query(file)
            .bind(draft)
            .bind(name)
            .bind(vec![0_u8; size]);
        assert_eq!(query.execute(&mut *raw).await.is_ok(), fits, "{name}");
    }

    execute(raw, "DELETE FROM themes WHERE name = 'test-theme'").await;
    assert_eq!(count(raw, "theme_versions").await, 0);
    assert_eq!(count(raw, "theme_files").await, 0);
    fixture.drop_database().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn assignments_and_sign_ins_at_once_do_not_deadlock() {
    let mut fixture = Fixture::new().await;
    let (actor, token) = fixture.session(ADMIN).await;
    let (second, _) = fixture.session(SECOND_ADMIN).await;
    let wiki = fixture.application(&actor, "test-wiki").await;
    let name = GroupName::parse("test-group").expect("synthetic name");
    let group = fixture.store.create_group(&actor, &name).await;
    let group = group.expect("group").expect("accepted").id;
    let added = fixture.store.add_group_member(&actor, group, ADMIN).await;
    assert_eq!(added, Ok(Ok(true)));
    let allowed = fixture.store.add_application_group(&actor, wiki, group);
    assert_eq!(allowed.await, Ok(Ok(true)));
    let other = fixture.database.store().await;
    other.ping().await.expect("warm up");
    let request = AuthorizationRequest {
        application_id: wiki,
        callback: CALLBACK.to_owned(),
        state: "test-state".to_owned(),
        nonce: None,
        code_challenge: [9; 32],
        prompt_none: false,
        max_age: None,
        scopes: Scopes {
            profile: false,
            email: false,
            groups: false,
            offline_access: false,
        },
    };
    for round in 0..20u8 {
        let (own, cleared) = if round % 2 == 0 {
            (Some(GRAPHITE), Some(NOSTROMO))
        } else {
            (Some(NOSTROMO), None)
        };
        let (first, last) = tokio::join!(
            fixture.store.set_application_theme(&actor, wiki, own),
            other.set_application_theme(&second, wiki, cleared),
        );
        assert!(matches!(first, Ok(Ok(_))), "{first:?}");
        assert!(matches!(last, Ok(Ok(_))), "{last:?}");

        let code_hash = [round; 32];
        let (assigned, decided, default) = tokio::join!(
            fixture.store.set_application_theme(&actor, wiki, own),
            other.authorize(&token, &request, &code_hash),
            other.set_default_theme(&second, own.unwrap_or(NOSTROMO)),
        );
        assert!(matches!(assigned, Ok(Ok(_))), "{assigned:?}");
        assert!(decided.is_ok(), "{decided:?}");
        assert!(matches!(default, Ok(Ok(_))), "{default:?}");
    }
    fixture.drop_database().await;
}
