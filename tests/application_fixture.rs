mod common;

use std::sync::LazyLock;

use common::{
    ApplicationAuditRow, TestDatabase, application_audit_rows, count, execute, wait_for_lock_wait,
};
use kauth::domain::{
    AccountRejection, ActiveSession, Application, ApplicationName, ApplicationRejection,
    BrowserToken, Callbacks, GroupName, GroupRejection, SESSION_ABSOLUTE_SECS, SESSION_IDLE_SECS,
    SignOutAddresses, TokenPurpose,
};
use kauth::storage::{DependencyError, PostgresStore};
use sqlx::{Connection, PgConnection};
use uuid::Uuid;

const ADMIN: Uuid = Uuid::from_u128(1);
const SECOND_ADMIN: Uuid = Uuid::from_u128(2);
const HASH: [u8; 32] = [7; 32];
/// No sign-out addresses, borrowed for as long as a `join!` needs.
static NONE: LazyLock<SignOutAddresses> = LazyLock::new(Default::default);

fn event(
    operation: &str,
    actor: Uuid,
    application: Option<Uuid>,
    reason: Option<&str>,
) -> ApplicationAuditRow {
    let outcome = if reason.is_some() {
        "denied"
    } else {
        "success"
    };
    (
        operation.to_owned(),
        outcome.to_owned(),
        "account".to_owned(),
        Some(actor),
        None,
        application,
        reason.map(str::to_owned),
    )
}

fn row(application: Option<Uuid>, reason: Option<&str>) -> ApplicationAuditRow {
    event("application_register", ADMIN, application, reason)
}

fn edit_row(application: Option<Uuid>, reason: Option<&str>) -> ApplicationAuditRow {
    event("application_edit", ADMIN, application, reason)
}

fn renew_row(application: Option<Uuid>, reason: Option<&str>) -> ApplicationAuditRow {
    event("application_secret_renew", ADMIN, application, reason)
}

fn name(raw: &str) -> ApplicationName {
    ApplicationName::parse(raw).expect("synthetic application name")
}

fn callbacks(raw: &[&str]) -> Callbacks {
    Callbacks::parse(raw).expect("synthetic callbacks")
}

fn one_callback() -> Callbacks {
    callbacks(&["https://app-one.kauth.test/callback"])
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
        for (id, username) in [(ADMIN, "test-admin"), (SECOND_ADMIN, "test-second")] {
            sqlx::query(
                "INSERT INTO accounts (id, username, status, is_administrator, activated_at) \
                 VALUES ($1, $2, 'active', true, now())",
            )
            .bind(id)
            .bind(username)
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

    async fn session(&mut self, account_id: Uuid) -> ActiveSession {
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
        used.expect("live session")
    }

    async fn drop_database(self) {
        drop((self.store, self.raw));
        self.database.drop_database().await;
    }
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn registrations_keep_their_own_id_hash_and_callback_order() {
    let mut fixture = Fixture::new().await;
    let acting = fixture.session(ADMIN).await;
    let two = callbacks(&[
        "https://app-two.kauth.test/z",
        "https://app-two.kauth.test/a?x=1",
    ]);
    let store = &fixture.store;
    let wiki = store
        .register_application(&acting, &name("test-wiki"), &one_callback(), &NONE, &HASH)
        .await
        .expect("register")
        .expect("accepted");
    let photos = store
        .register_application(&acting, &name("test-photos"), &two, &NONE, &[9; 32])
        .await
        .expect("register")
        .expect("accepted");
    assert_ne!(wiki.id, photos.id);
    let taken = store
        .register_application(&acting, &name(" Test-WIKI "), &two, &NONE, &HASH)
        .await;
    assert_eq!(taken, Ok(Err(ApplicationRejection::NameTaken)));

    // A second store stands for a restarted process.
    let restarted = fixture.database.store().await;
    let listed = restarted.applications().await.expect("applications");
    assert_eq!(listed, [photos.clone(), wiki.clone()], "ordered by name");
    drop(restarted);

    let hashes: Vec<(Uuid, Vec<u8>)> =
        sqlx::query_as("SELECT id, secret_hash FROM applications ORDER BY name")
            .fetch_all(&mut fixture.raw)
            .await
            .expect("hashes");
    assert_eq!(hashes, [(photos.id, vec![9; 32]), (wiki.id, HASH.to_vec())]);
    let expected = [
        row(Some(wiki.id), None),
        row(Some(photos.id), None),
        row(Some(wiki.id), Some("application_name_taken")),
    ];
    assert_eq!(application_audit_rows(&mut fixture.raw).await, expected);
    fixture.drop_database().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn the_same_name_at_once_makes_one_application() {
    let mut fixture = Fixture::new().await;
    // Two actors, so that only the claim lock serializes the registrations.
    let acting = fixture.session(ADMIN).await;
    let other_acting = fixture.session(SECOND_ADMIN).await;
    let other = fixture.database.store().await;
    other.ping().await.expect("warm up");

    let (app_name, app_callbacks) = (name("test-wiki"), one_callback());
    let (first, second) = tokio::join!(
        fixture
            .store
            .register_application(&acting, &app_name, &app_callbacks, &NONE, &HASH),
        other.register_application(&other_acting, &app_name, &app_callbacks, &NONE, &HASH),
    );
    let outcomes = [first.expect("first"), second.expect("second")];
    assert_eq!(outcomes.iter().filter(|o| o.is_ok()).count(), 1);
    assert!(outcomes.contains(&Err(ApplicationRejection::NameTaken)));
    assert_eq!(count(&mut fixture.raw, "applications").await, 1);
    drop(other);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn an_actor_that_lost_its_rights_or_session_registers_nothing() {
    let mut fixture = Fixture::new().await;
    let demoted = "UPDATE accounts SET is_administrator = false WHERE id = $1";
    let disabled = "UPDATE accounts SET status = 'disabled' WHERE id = $1";
    let ended = "UPDATE sso_sessions SET ended_at = clock_timestamp() WHERE id = $1";
    let idle = "UPDATE sso_sessions SET \
                last_used_at = clock_timestamp() - make_interval(secs => $2) WHERE id = $1";
    let old = "UPDATE sso_sessions SET \
               authenticated_at = clock_timestamp() - make_interval(secs => $2) WHERE id = $1";
    let mut expected = Vec::new();
    for (change, seconds, rejection) in [
        (demoted, 0, AccountRejection::ActorNotAdministrator),
        (disabled, 0, AccountRejection::ActorNotAdministrator),
        (ended, 0, AccountRejection::ActorSessionEnded),
        (idle, SESSION_IDLE_SECS, AccountRejection::ActorSessionEnded),
        (
            old,
            SESSION_ABSOLUTE_SECS,
            AccountRejection::ActorSessionEnded,
        ),
    ] {
        let acting = fixture.session(ADMIN).await;
        let by_account = rejection == AccountRejection::ActorNotAdministrator;
        let query = sqlx::query(change).bind(if by_account { ADMIN } else { acting.id });
        let query = if seconds > 0 {
            query.bind(f64::from(seconds))
        } else {
            query
        };
        query.execute(&mut fixture.raw).await.expect("change");

        let refused = fixture
            .store
            .register_application(&acting, &name("test-wiki"), &one_callback(), &NONE, &HASH)
            .await;
        assert_eq!(refused, Ok(Err(ApplicationRejection::Account(rejection))));
        expected.push(row(None, Some(rejection.as_str())));
        execute(
            &mut fixture.raw,
            "UPDATE accounts SET is_administrator = true, status = 'active'",
        )
        .await;
    }
    assert_eq!(application_audit_rows(&mut fixture.raw).await, expected);
    assert_eq!(count(&mut fixture.raw, "applications").await, 0);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_failed_audit_insert_registers_nothing() {
    let mut fixture = Fixture::new().await;
    let acting = fixture.session(ADMIN).await;
    execute(
        &mut fixture.raw,
        "ALTER TABLE audit_events ADD CONSTRAINT blocked \
         CHECK (operation <> 'application_register')",
    )
    .await;
    let failed = fixture
        .store
        .register_application(&acting, &name("test-wiki"), &one_callback(), &NONE, &HASH)
        .await;
    assert_eq!(failed.err(), Some(DependencyError::Other));
    assert_eq!(count(&mut fixture.raw, "applications").await, 0);
    fixture.drop_database().await;
}

async fn group(fixture: &Fixture, actor: &ActiveSession, raw: &str) -> Uuid {
    let name = GroupName::parse(raw).expect("synthetic group name");
    let created = fixture.store.create_group(actor, &name).await;
    created.expect("create").expect("accepted").id
}

async fn register(fixture: &Fixture, actor: &ActiveSession, raw: &str) -> Application {
    let (app_name, app_callbacks) = (name(raw), one_callback());
    let registered = fixture
        .store
        .register_application(actor, &app_name, &app_callbacks, &NONE, &HASH)
        .await;
    registered.expect("register").expect("accepted")
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn allowing_a_group_waits_for_a_rename_or_a_delete_in_progress() {
    let mut fixture = Fixture::new().await;
    let acting = fixture.session(ADMIN).await;
    let wiki = register(&fixture, &acting, "test-wiki").await;
    let renamed = group(&fixture, &acting, "test-renaming").await;
    let deleted = group(&fixture, &acting, "test-deleting").await;
    for (sql, id, expected) in [
        (
            "UPDATE groups SET name = 'test-renamed' WHERE id = $1",
            renamed,
            Ok(true),
        ),
        (
            "DELETE FROM groups WHERE id = $1",
            deleted,
            Err(ApplicationRejection::UnknownGroup),
        ),
    ] {
        let mut holder = fixture.database.raw().await;
        let mut probe = fixture.database.raw().await;
        let mut held = holder.begin().await.expect("begin");
        sqlx::query(sql)
            .bind(id)
            .execute(&mut *held)
            .await
            .expect("hold");
        let release = async {
            wait_for_lock_wait(&mut probe).await;
            held.commit().await.expect("release");
        };
        let allow = fixture.store.add_application_group(&acting, wiki.id, id);
        let (allowed, ()) = tokio::join!(allow, release);
        assert_eq!(allowed, Ok(expected));
    }
    fixture.drop_database().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn allowing_against_deleting_ends_in_one_of_two_states() {
    let mut fixture = Fixture::new().await;
    let acting = fixture.session(ADMIN).await;
    let other_acting = fixture.session(SECOND_ADMIN).await;
    let other = fixture.database.store().await;
    other.ping().await.expect("warm up");
    let wiki = register(&fixture, &acting, "test-wiki").await;
    for round in 0..20 {
        let id = group(&fixture, &acting, &format!("test-group-{round}")).await;
        let (allowed, deleted) = tokio::join!(
            fixture.store.add_application_group(&acting, wiki.id, id),
            other.delete_group(&other_acting, id),
        );
        let ended = (allowed.expect("allow"), deleted.expect("delete"));
        assert!(
            matches!(
                ended,
                (Ok(true), Err(GroupRejection::InUse))
                    | (Err(ApplicationRejection::UnknownGroup), Ok(()))
            ),
            "round {round}: {ended:?}"
        );
    }
    drop(other);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn the_applications_of_a_group_are_listed_by_name() {
    let mut fixture = Fixture::new().await;
    let acting = fixture.session(ADMIN).await;
    let wiki = register(&fixture, &acting, "test-wiki").await;
    let photos = register(&fixture, &acting, "test-photos").await;
    register(&fixture, &acting, "test-unrelated").await;
    let id = group(&fixture, &acting, "test-group").await;
    let store = &fixture.store;
    assert_eq!(store.group_applications(id).await, Ok(Some(Vec::new())));
    for application in [&wiki, &photos] {
        let allowed = store
            .add_application_group(&acting, application.id, id)
            .await;
        assert_eq!(allowed, Ok(Ok(true)));
    }
    let listed = store.group_applications(id).await;
    assert_eq!(listed, Ok(Some(vec![photos, wiki])));
    assert_eq!(store.group_applications(Uuid::new_v4()).await, Ok(None));
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn the_name_check_agrees_with_application_name() {
    let mut fixture = Fixture::new().await;
    let (max, long) = ("a".repeat(64), "a".repeat(65));
    for raw in [
        "abc", "0.b_c-d", &max, &long, "ab", ".abc", "-abc", "_abc", "a b", "Abc", " abc", "abç",
    ] {
        let parsed = ApplicationName::parse(raw).is_ok_and(|parsed| parsed.as_str() == raw);
        let stored = sqlx::query(
            "INSERT INTO applications (name, callbacks, secret_hash) \
             VALUES ($1, ARRAY['https://app-one.kauth.test/cb'], $2)",
        )
        .bind(raw)
        .bind(HASH.as_slice())
        .execute(&mut fixture.raw)
        .await;
        assert_eq!(stored.is_ok(), parsed, "{raw:?}");
    }
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn applications_migration_keeps_existing_audit_rows() {
    const ROWS: &str = "SELECT (to_jsonb(e) - 'application_id' - 'theme_id')::text FROM audit_events e ORDER BY id";
    let database = TestDatabase::create().await;
    let mut raw = database.raw().await;
    let migrator = sqlx::migrate!();
    migrator.run_to(9, &mut raw).await.expect("migrate to 9");
    execute(
        &mut raw,
        "INSERT INTO audit_events (operation, outcome, actor_kind) \
         SELECT operation, 'success', 'operator' FROM unnest(ARRAY[\
         'administrator_bootstrap', 'enrollment_code_issue', 'enrollment_code_verify', \
         'enrollment_complete', 'sign_in', 'session_end', 'account_create', 'account_rename', \
         'account_disable', 'passkey_add', 'passkey_remove', 'session_revoke', \
         'account_recover', 'group_create', 'group_member_add', 'group_member_remove']) \
         AS operation",
    )
    .await;
    let before: Vec<String> = sqlx::query_scalar(ROWS)
        .fetch_all(&mut raw)
        .await
        .expect("rows");
    let store = database.store().await;
    store.migrate().await.expect("migrate");
    let after: Vec<String> = sqlx::query_scalar(ROWS)
        .fetch_all(&mut raw)
        .await
        .expect("rows");
    assert_eq!(before.len(), 16);
    assert_eq!(after, before);
    execute(
        &mut raw,
        "INSERT INTO audit_events (operation, outcome, actor_kind) \
         VALUES ('application_register', 'success', 'operator')",
    )
    .await;
    let bogus = sqlx::raw_sql(
        "INSERT INTO audit_events (operation, outcome, actor_kind) \
         VALUES ('application_purge', 'success', 'operator')",
    );
    assert!(bogus.execute(&mut raw).await.is_err());
    drop((store, raw));
    database.drop_database().await;
}

/// The name, callbacks, secret hash and group ids of an application.
async fn stored(
    fixture: &mut Fixture,
    application: Uuid,
) -> (String, Vec<String>, Vec<u8>, Vec<Uuid>) {
    sqlx::query_as(
        "SELECT name, callbacks, secret_hash, \
         ARRAY(SELECT group_id FROM application_groups WHERE application_id = id) \
         FROM applications WHERE id = $1",
    )
    .bind(application)
    .fetch_one(&mut fixture.raw)
    .await
    .expect("application")
}

async fn changes(
    fixture: &Fixture,
    actor: &ActiveSession,
    application: Uuid,
    new_name: &str,
    new_callbacks: &[&str],
) -> (bool, bool) {
    let (new_name, new_callbacks) = (name(new_name), callbacks(new_callbacks));
    let edited = fixture
        .store
        .edit_application(actor, application, &new_name, &new_callbacks, &NONE)
        .await
        .expect("edit")
        .expect("accepted");
    let expected = Application {
        id: application,
        name: new_name,
        callbacks: new_callbacks,
        sign_out_addresses: Default::default(),
    };
    assert_eq!(edited.application, expected);
    (edited.name_changed, edited.callbacks_changed)
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn sign_out_addresses_are_stored_and_edited_alone() {
    let mut fixture = Fixture::new().await;
    let acting = fixture.session(ADMIN).await;
    let ten: Vec<String> = (0..10)
        .map(|n| format!("https://app-one.kauth.test/{n}"))
        .collect();
    let ten = SignOutAddresses::parse(&ten).expect("ten");
    let registered = fixture
        .store
        .register_application(&acting, &name("test-wiki"), &one_callback(), &ten, &HASH)
        .await
        .expect("register")
        .expect("accepted");
    assert_eq!(registered.sign_out_addresses, ten);
    assert!(!format!("{registered:?}").contains("kauth.test"));
    let listed = fixture.store.applications().await.expect("applications");
    assert_eq!(listed, std::slice::from_ref(&registered));

    let bare = SignOutAddresses::parse(&["https://app-one.kauth.test"]).expect("bare");
    for (new, changed) in [(&bare, true), (&bare, false), (&NONE, true)] {
        let edited = fixture
            .store
            .edit_application(
                &acting,
                registered.id,
                &registered.name,
                &registered.callbacks,
                new,
            )
            .await
            .expect("edit")
            .expect("accepted");
        assert_eq!(
            (edited.name_changed, edited.callbacks_changed),
            (false, false)
        );
        assert_eq!(edited.sign_out_addresses_changed, changed);
        let listed = fixture.store.applications().await.expect("applications");
        assert_eq!(&listed[0].sign_out_addresses, new);
    }
    let events = application_audit_rows(&mut fixture.raw).await;
    let expected = [
        row(Some(registered.id), None),
        edit_row(Some(registered.id), None),
        edit_row(Some(registered.id), None),
    ];
    assert_eq!(events, expected);
    let eleven = sqlx::query(
        "UPDATE applications SET sign_out_addresses = array_fill('x'::text, ARRAY[11])",
    )
    .execute(&mut fixture.raw)
    .await;
    assert!(eleven.is_err());
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn an_edit_changes_name_and_callbacks_and_nothing_else() {
    const A: &str = "https://app-one.kauth.test/a";
    const B: &str = "https://app-one.kauth.test/b";
    let mut fixture = Fixture::new().await;
    let acting = fixture.session(ADMIN).await;
    let wiki = register(&fixture, &acting, "test-wiki").await;
    let id = group(&fixture, &acting, "test-group").await;
    let allowed = fixture
        .store
        .add_application_group(&acting, wiki.id, id)
        .await;
    assert_eq!(allowed, Ok(Ok(true)));
    let first = one_callback();
    let first: Vec<&str> = first.iter().collect();

    let cases: [(&str, &[&str], (bool, bool)); 6] = [
        ("test-docs", &first, (true, false)),
        ("test-docs", &[A, B], (false, true)),
        ("test-pages", &[A], (true, true)),
        ("test-pages", &[A, B], (false, true)),
        // The order is stored and shown, so a new one is a change.
        ("test-pages", &[B, A], (false, true)),
        (" Test-PAGES ", &[B, A], (false, false)),
    ];
    for (new_name, new_callbacks, expected) in cases {
        let changed = changes(&fixture, &acting, wiki.id, new_name, new_callbacks).await;
        assert_eq!(changed, expected, "{new_name} {new_callbacks:?}");
        let (stored_name, stored_callbacks, hash, groups) = stored(&mut fixture, wiki.id).await;
        assert_eq!(stored_name, name(new_name).as_str());
        assert_eq!(stored_callbacks, new_callbacks);
        assert_eq!((hash, groups), (HASH.to_vec(), vec![id]));
    }
    let mut expected = vec![row(Some(wiki.id), None)];
    expected.extend(vec![edit_row(Some(wiki.id), None); 5]);
    assert_eq!(application_audit_rows(&mut fixture.raw).await, expected);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_renewal_changes_only_the_secret_hash() {
    let mut fixture = Fixture::new().await;
    let acting = fixture.session(ADMIN).await;
    let wiki = register(&fixture, &acting, "test-wiki").await;
    let id = group(&fixture, &acting, "test-group").await;
    let allowed = fixture
        .store
        .add_application_group(&acting, wiki.id, id)
        .await;
    assert_eq!(allowed, Ok(Ok(true)));
    let before = stored(&mut fixture, wiki.id).await;

    let renewed = fixture
        .store
        .renew_application_secret(&acting, wiki.id, &[9; 32])
        .await;
    assert_eq!(renewed, Ok(Ok(wiki.clone())));
    let after = stored(&mut fixture, wiki.id).await;
    assert_eq!(after, (before.0, before.1, vec![9; 32], before.3));
    for (hash, known) in [(HASH, false), ([9; 32], true)] {
        let authenticated = fixture.store.authenticate_application(wiki.id, &hash).await;
        assert_eq!(authenticated, Ok(known));
    }
    let expected = [row(Some(wiki.id), None), renew_row(Some(wiki.id), None)];
    assert_eq!(application_audit_rows(&mut fixture.raw).await, expected);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_refused_edit_or_renewal_changes_nothing_and_is_audited() {
    let mut fixture = Fixture::new().await;
    let acting = fixture.session(ADMIN).await;
    let wiki = register(&fixture, &acting, "test-wiki").await;
    let photos = register(&fixture, &acting, "test-photos").await;
    let before = stored(&mut fixture, wiki.id).await;
    let other_callbacks = callbacks(&["https://app-two.kauth.test/cb"]);
    let unknown = Uuid::new_v4();
    let taken = name("test-photos");
    for (application, new_name, rejection) in [
        (wiki.id, &taken, ApplicationRejection::NameTaken),
        (
            unknown,
            &name("test-free"),
            ApplicationRejection::UnknownApplication,
        ),
        (unknown, &taken, ApplicationRejection::UnknownApplication),
    ] {
        let edited = fixture
            .store
            .edit_application(&acting, application, new_name, &other_callbacks, &NONE)
            .await;
        assert_eq!(edited, Ok(Err(rejection)));
    }
    let renewed = fixture
        .store
        .renew_application_secret(&acting, unknown, &[9; 32])
        .await;
    assert_eq!(renewed, Ok(Err(ApplicationRejection::UnknownApplication)));
    let taken_id = Some(wiki.id);
    let mut expected = vec![
        row(Some(wiki.id), None),
        row(Some(photos.id), None),
        edit_row(taken_id, Some("application_name_taken")),
        edit_row(None, Some("unknown_application")),
        edit_row(None, Some("unknown_application")),
        renew_row(None, Some("unknown_application")),
    ];

    let ended = "UPDATE sso_sessions SET ended_at = clock_timestamp()";
    let demoted = "UPDATE accounts SET is_administrator = false";
    for (change, rejection) in [
        (ended, AccountRejection::ActorSessionEnded),
        (demoted, AccountRejection::ActorNotAdministrator),
    ] {
        let acting = fixture.session(ADMIN).await;
        execute(&mut fixture.raw, change).await;
        let refused = Err(ApplicationRejection::Account(rejection));
        let edited = fixture
            .store
            .edit_application(
                &acting,
                wiki.id,
                &name("test-free"),
                &other_callbacks,
                &NONE,
            )
            .await;
        assert_eq!(edited.map(|edited| edited.map(drop)), Ok(refused));
        let renewed = fixture
            .store
            .renew_application_secret(&acting, wiki.id, &[9; 32])
            .await;
        assert_eq!(renewed.map(|renewed| renewed.map(drop)), Ok(refused));
        expected.push(edit_row(Some(wiki.id), Some(rejection.as_str())));
        expected.push(renew_row(Some(wiki.id), Some(rejection.as_str())));
    }
    assert_eq!(stored(&mut fixture, wiki.id).await, before);
    assert_eq!(application_audit_rows(&mut fixture.raw).await, expected);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_failed_audit_insert_undoes_an_edit_and_a_renewal() {
    let mut fixture = Fixture::new().await;
    let acting = fixture.session(ADMIN).await;
    let wiki = register(&fixture, &acting, "test-wiki").await;
    let before = stored(&mut fixture, wiki.id).await;
    execute(
        &mut fixture.raw,
        "ALTER TABLE audit_events ADD CONSTRAINT blocked \
         CHECK (operation NOT IN ('application_edit', 'application_secret_renew'))",
    )
    .await;
    let edited = fixture
        .store
        .edit_application(&acting, wiki.id, &name("test-docs"), &one_callback(), &NONE)
        .await;
    assert_eq!(edited.err(), Some(DependencyError::Other));
    let renewed = fixture
        .store
        .renew_application_secret(&acting, wiki.id, &[9; 32])
        .await;
    assert_eq!(renewed.err(), Some(DependencyError::Other));
    assert_eq!(stored(&mut fixture, wiki.id).await, before);
    fixture.drop_database().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn register_and_edit_take_the_claim_lock_before_any_account() {
    let mut fixture = Fixture::new().await;
    let acting = fixture.session(ADMIN).await;
    let wiki = register(&fixture, &acting, "test-wiki").await;
    for edit in [false, true] {
        let mut holder = fixture.database.raw().await;
        let mut probe = fixture.database.raw().await;
        let mut held = holder.begin().await.expect("begin");
        execute(&mut held, "SELECT pg_advisory_xact_lock(5003)").await;
        let release = async {
            wait_for_lock_wait(&mut probe).await;
            // Fails if the waiting call already holds the actor.
            execute(&mut probe, "SELECT 1 FROM accounts FOR UPDATE NOWAIT").await;
            held.commit().await.expect("release");
        };
        let call = async {
            let (new_name, new_callbacks) = (name("test-docs"), one_callback());
            let store = &fixture.store;
            if edit {
                let edited = store
                    .edit_application(&acting, wiki.id, &new_name, &new_callbacks, &NONE)
                    .await;
                edited.map(|edited| edited.map(drop))
            } else {
                let new_name = name("test-photos");
                let registered = store
                    .register_application(&acting, &new_name, &new_callbacks, &NONE, &HASH)
                    .await;
                registered.map(|registered| registered.map(drop))
            }
        };
        let (outcome, ()) = tokio::join!(call, release);
        assert_eq!(outcome, Ok(Ok(())), "edit: {edit}");
    }
    fixture.drop_database().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn names_claimed_at_once_never_fail_as_a_dependency() {
    let mut fixture = Fixture::new().await;
    let acting = fixture.session(ADMIN).await;
    let other_acting = fixture.session(SECOND_ADMIN).await;
    let other = fixture.database.store().await;
    other.ping().await.expect("warm up");
    let wiki = register(&fixture, &acting, "test-wiki").await;
    let photos = register(&fixture, &acting, "test-photos").await;
    let one = one_callback();
    let taken = |outcomes: [Option<ApplicationRejection>; 2]| {
        let refused: Vec<_> = outcomes.into_iter().flatten().collect();
        assert_eq!(refused, [ApplicationRejection::NameTaken]);
    };
    for round in 0..20 {
        let target = name(&format!("test-both-{round}"));
        let (first, second) = tokio::join!(
            fixture
                .store
                .edit_application(&acting, wiki.id, &target, &one, &NONE),
            other.edit_application(&other_acting, photos.id, &target, &one, &NONE),
        );
        taken([first.expect("edit").err(), second.expect("edit").err()]);

        let target = name(&format!("test-new-{round}"));
        let (first, second) = tokio::join!(
            fixture
                .store
                .register_application(&acting, &target, &one, &NONE, &HASH),
            other.edit_application(&other_acting, photos.id, &target, &one, &NONE),
        );
        taken([first.expect("register").err(), second.expect("edit").err()]);

        // A rename frees the name that the registration asks for.
        let held = name(&format!("test-held-{round}"));
        let freed = fixture
            .store
            .edit_application(&acting, wiki.id, &held, &one, &NONE)
            .await;
        freed.expect("edit").expect("accepted");
        let next = name(&format!("test-next-{round}"));
        let (registered, renamed) = tokio::join!(
            fixture
                .store
                .register_application(&acting, &held, &one, &NONE, &HASH),
            other.edit_application(&other_acting, wiki.id, &next, &one, &NONE),
        );
        renamed.expect("edit").expect("accepted");
        let registered = registered.expect("register");
        assert!(
            matches!(registered, Ok(_) | Err(ApplicationRejection::NameTaken)),
            "round {round}: {registered:?}"
        );
    }
    drop(other);
    fixture.drop_database().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn an_edit_and_a_renewal_wait_for_a_delete_in_progress() {
    let mut fixture = Fixture::new().await;
    let acting = fixture.session(ADMIN).await;
    let mut expected = Vec::new();
    for edit in [true, false] {
        let gone = register(&fixture, &acting, &format!("test-gone-{edit}")).await;
        let mut holder = fixture.database.raw().await;
        let mut probe = fixture.database.raw().await;
        let mut held = holder.begin().await.expect("begin");
        sqlx::query("DELETE FROM applications WHERE id = $1")
            .bind(gone.id)
            .execute(&mut *held)
            .await
            .expect("delete");
        let release = async {
            wait_for_lock_wait(&mut probe).await;
            held.commit().await.expect("release");
        };
        let call = async {
            let store = &fixture.store;
            if edit {
                let (new_name, new_callbacks) = (name("test-docs"), one_callback());
                let edited = store
                    .edit_application(&acting, gone.id, &new_name, &new_callbacks, &NONE)
                    .await;
                edited.map(|edited| edited.map(drop))
            } else {
                let renewed = store
                    .renew_application_secret(&acting, gone.id, &[9; 32])
                    .await;
                renewed.map(|renewed| renewed.map(drop))
            }
        };
        let (outcome, ()) = tokio::join!(call, release);
        assert_eq!(outcome, Ok(Err(ApplicationRejection::UnknownApplication)));
        expected.push(row(Some(gone.id), None));
        let refused = if edit { edit_row } else { renew_row };
        expected.push(refused(None, Some("unknown_application")));
    }
    assert_eq!(application_audit_rows(&mut fixture.raw).await, expected);
    fixture.drop_database().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn two_renewals_at_once_leave_one_working_secret() {
    let mut fixture = Fixture::new().await;
    // Two actors, so that only the application row serializes the renewals.
    let acting = fixture.session(ADMIN).await;
    let other_acting = fixture.session(SECOND_ADMIN).await;
    let other = fixture.database.store().await;
    other.ping().await.expect("warm up");
    let wiki = register(&fixture, &acting, "test-wiki").await;
    let (first, second) = tokio::join!(
        fixture
            .store
            .renew_application_secret(&acting, wiki.id, &[9; 32]),
        other.renew_application_secret(&other_acting, wiki.id, &[11; 32]),
    );
    assert_eq!(first, Ok(Ok(wiki.clone())));
    assert_eq!(second, Ok(Ok(wiki.clone())));
    let mut working = 0;
    for hash in [[9; 32], [11; 32]] {
        let authenticated = fixture.store.authenticate_application(wiki.id, &hash).await;
        working += i32::from(authenticated.expect("authenticate"));
    }
    assert_eq!(working, 1);
    let rows = application_audit_rows(&mut fixture.raw).await;
    assert_eq!(rows.len(), 3);
    for actor in [ADMIN, SECOND_ADMIN] {
        let renewed = event("application_secret_renew", actor, Some(wiki.id), None);
        assert!(rows.contains(&renewed), "{rows:?}");
    }
    drop(other);
    fixture.drop_database().await;
}

fn delete_row(application: Option<Uuid>, reason: Option<&str>) -> ApplicationAuditRow {
    event("application_delete", ADMIN, application, reason)
}

/// A code and a refresh token of the actor in the application.
async fn sign_into(fixture: &mut Fixture, actor: &ActiveSession, application: Uuid) {
    for statement in [
        "INSERT INTO authorization_codes (code_hash, account_id, application_id, session_id, \
         callback, code_challenge, scope) VALUES (sha256(gen_random_uuid()::text::bytea), $1, $2, \
         $3, 'https://app-one.kauth.test/callback', sha256('x'), 'openid')",
        "INSERT INTO refresh_tokens (token_hash, account_id, application_id, session_id, scope) \
         VALUES (sha256(gen_random_uuid()::text::bytea), $1, $2, $3, 'openid offline_access')",
    ] {
        sqlx::query(statement)
            .bind(actor.account_id)
            .bind(application)
            .bind(actor.id)
            .execute(&mut fixture.raw)
            .await
            .expect("sign into");
    }
}

/// Allowed groups, codes and refresh tokens of the application.
async fn held_by(fixture: &mut Fixture, application: Uuid) -> (i64, i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM application_groups WHERE application_id = $1), \
         (SELECT count(*) FROM authorization_codes WHERE application_id = $1), \
         (SELECT count(*) FROM refresh_tokens WHERE application_id = $1)",
    )
    .bind(application)
    .fetch_one(&mut fixture.raw)
    .await
    .expect("rows")
}

async fn kept_names(fixture: &mut Fixture) -> Vec<(String, Uuid, String)> {
    sqlx::query_as("SELECT kind, id, name FROM deleted_names ORDER BY name")
        .fetch_all(&mut fixture.raw)
        .await
        .expect("kept names")
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_delete_takes_what_belongs_to_the_application_and_keeps_its_name() {
    let mut fixture = Fixture::new().await;
    let acting = fixture.session(ADMIN).await;
    let wiki = register(&fixture, &acting, "test-wiki").await;
    let photos = register(&fixture, &acting, "test-photos").await;
    let only_wiki = group(&fixture, &acting, "test-only-wiki").await;
    let both = group(&fixture, &acting, "test-both").await;
    for (application, id) in [(wiki.id, only_wiki), (wiki.id, both), (photos.id, both)] {
        let added = fixture
            .store
            .add_application_group(&acting, application, id)
            .await;
        assert_eq!(added, Ok(Ok(true)));
    }
    for application in [wiki.id, photos.id] {
        sign_into(&mut fixture, &acting, application).await;
    }

    let deleted = fixture.store.delete_application(&acting, wiki.id).await;
    assert_eq!(deleted, Ok(Ok(())));
    assert_eq!(held_by(&mut fixture, wiki.id).await, (0, 0, 0));
    assert_eq!(held_by(&mut fixture, photos.id).await, (1, 1, 1));
    assert_eq!(fixture.store.applications().await, Ok(vec![photos.clone()]));
    assert_eq!(count(&mut fixture.raw, "groups").await, 2);
    let kept = [("application".to_owned(), wiki.id, "test-wiki".to_owned())];
    assert_eq!(kept_names(&mut fixture).await, kept);

    let again = fixture.store.delete_application(&acting, wiki.id).await;
    assert_eq!(again, Ok(Err(ApplicationRejection::UnknownApplication)));
    assert_eq!(kept_names(&mut fixture).await, kept);
    let removed = fixture.store.delete_group(&acting, only_wiki).await;
    assert_eq!(removed, Ok(Ok(())));
    let next = register(&fixture, &acting, "test-wiki").await;
    assert_ne!(next.id, wiki.id);
    let expected = [
        row(Some(wiki.id), None),
        row(Some(photos.id), None),
        delete_row(Some(wiki.id), None),
        delete_row(None, Some("unknown_application")),
        row(Some(next.id), None),
    ];
    assert_eq!(application_audit_rows(&mut fixture.raw).await, expected);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_refused_or_failed_delete_changes_nothing() {
    let mut fixture = Fixture::new().await;
    let acting = fixture.session(ADMIN).await;
    let wiki = register(&fixture, &acting, "test-wiki").await;
    let id = group(&fixture, &acting, "test-group").await;
    let added = fixture
        .store
        .add_application_group(&acting, wiki.id, id)
        .await;
    assert_eq!(added, Ok(Ok(true)));
    sign_into(&mut fixture, &acting, wiki.id).await;

    execute(
        &mut fixture.raw,
        "ALTER TABLE audit_events ADD CONSTRAINT blocked \
         CHECK (operation <> 'application_delete') NOT VALID",
    )
    .await;
    let failed = fixture.store.delete_application(&acting, wiki.id).await;
    assert_eq!(failed, Err(DependencyError::Other));
    execute(
        &mut fixture.raw,
        "ALTER TABLE audit_events DROP CONSTRAINT blocked",
    )
    .await;

    let mut expected = vec![row(Some(wiki.id), None)];
    let ended = "UPDATE sso_sessions SET ended_at = clock_timestamp()";
    let demoted = "UPDATE accounts SET is_administrator = false";
    for (change, rejection, reason) in [
        (ended, AccountRejection::ActorSessionEnded, "session_ended"),
        (
            demoted,
            AccountRejection::ActorNotAdministrator,
            "actor_not_administrator",
        ),
    ] {
        let acting = fixture.session(ADMIN).await;
        execute(&mut fixture.raw, change).await;
        let deleted = fixture.store.delete_application(&acting, wiki.id).await;
        assert_eq!(deleted, Ok(Err(ApplicationRejection::Account(rejection))));
        expected.push(delete_row(Some(wiki.id), Some(reason)));
    }
    assert_eq!(held_by(&mut fixture, wiki.id).await, (1, 1, 1));
    assert_eq!(count(&mut fixture.raw, "applications").await, 1);
    assert_eq!(kept_names(&mut fixture).await, []);
    assert_eq!(application_audit_rows(&mut fixture.raw).await, expected);
    fixture.drop_database().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_delete_takes_the_claim_lock_before_any_account() {
    let mut fixture = Fixture::new().await;
    let acting = fixture.session(ADMIN).await;
    let wiki = register(&fixture, &acting, "test-wiki").await;
    let mut holder = fixture.database.raw().await;
    let mut probe = fixture.database.raw().await;
    let mut held = holder.begin().await.expect("begin");
    execute(&mut held, "SELECT pg_advisory_xact_lock(5003)").await;
    let release = async {
        wait_for_lock_wait(&mut probe).await;
        // Fails if the waiting call already holds the actor.
        execute(&mut probe, "SELECT 1 FROM accounts FOR UPDATE NOWAIT").await;
        held.commit().await.expect("release");
    };
    let delete = fixture.store.delete_application(&acting, wiki.id);
    let (deleted, ()) = tokio::join!(delete, release);
    assert_eq!(deleted, Ok(Ok(())));
    fixture.drop_database().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_delete_against_other_changes_ends_in_a_known_state() {
    let mut fixture = Fixture::new().await;
    let acting = fixture.session(ADMIN).await;
    let other_acting = fixture.session(SECOND_ADMIN).await;
    let other = fixture.database.store().await;
    other.ping().await.expect("warm up");
    let id = group(&fixture, &acting, "test-group").await;
    let one = one_callback();
    let unknown = ApplicationRejection::UnknownApplication;
    for round in 0..20 {
        let raw_name = format!("test-twice-{round}");
        let gone = register(&fixture, &acting, &raw_name).await.id;
        let (first, second) = tokio::join!(
            fixture.store.delete_application(&acting, gone),
            other.delete_application(&other_acting, gone),
        );
        let ended = [first.expect("delete"), second.expect("delete")];
        assert!(
            ended.contains(&Ok(())) && ended.contains(&Err(unknown)),
            "round {round}: {ended:?}"
        );

        let gone = register(&fixture, &acting, &format!("test-old-{round}"))
            .await
            .id;
        let committed = format!("test-renamed-{round}");
        let new_name = name(&committed);
        let (edited, deleted) = tokio::join!(
            fixture
                .store
                .edit_application(&acting, gone, &new_name, &one, &NONE),
            other.delete_application(&other_acting, gone),
        );
        assert_eq!(deleted, Ok(Ok(())), "round {round}");
        let last = match edited.expect("edit") {
            Ok(_) => committed,
            Err(rejection) => {
                assert_eq!(rejection, unknown, "round {round}");
                format!("test-old-{round}")
            }
        };
        let kept: String = sqlx::query_scalar("SELECT name FROM deleted_names WHERE id = $1")
            .bind(gone)
            .fetch_one(&mut fixture.raw)
            .await
            .expect("kept name");
        assert_eq!(kept, last, "round {round}");

        let raw_name = format!("test-freed-{round}");
        let gone = register(&fixture, &acting, &raw_name).await.id;
        let freed = name(&raw_name);
        let (registered, deleted) = tokio::join!(
            fixture
                .store
                .register_application(&acting, &freed, &one, &NONE, &HASH),
            other.delete_application(&other_acting, gone),
        );
        assert_eq!(deleted, Ok(Ok(())), "round {round}");
        let registered = registered.expect("register");
        assert!(
            matches!(registered, Ok(_) | Err(ApplicationRejection::NameTaken)),
            "round {round}: {registered:?}"
        );

        let gone = register(&fixture, &acting, &format!("test-allow-{round}"))
            .await
            .id;
        let (allowed, deleted) = tokio::join!(
            fixture.store.add_application_group(&acting, gone, id),
            other.delete_application(&other_acting, gone),
        );
        assert_eq!(deleted, Ok(Ok(())), "round {round}");
        let allowed = allowed.expect("allow");
        assert!(
            allowed == Ok(true) || allowed == Err(unknown),
            "round {round}: {allowed:?}"
        );
    }
    drop(other);
    fixture.drop_database().await;
}
