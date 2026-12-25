mod common;

use common::{ApplicationAuditRow, TestDatabase, application_audit_rows, count, execute};
use kauth::domain::{
    AccountRejection, ActiveSession, ApplicationName, ApplicationRejection, BrowserToken,
    Callbacks, SESSION_ABSOLUTE_SECS, SESSION_IDLE_SECS, TokenPurpose,
};
use kauth::storage::{DependencyError, PostgresStore};
use sqlx::PgConnection;
use uuid::Uuid;

const ADMIN: Uuid = Uuid::from_u128(1);
const SECOND_ADMIN: Uuid = Uuid::from_u128(2);
const HASH: [u8; 32] = [7; 32];

fn row(application: Option<Uuid>, reason: Option<&str>) -> ApplicationAuditRow {
    let outcome = if reason.is_some() {
        "denied"
    } else {
        "success"
    };
    (
        "application_register".to_owned(),
        outcome.to_owned(),
        "account".to_owned(),
        Some(ADMIN),
        None,
        application,
        reason.map(str::to_owned),
    )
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
        .register_application(&acting, &name("test-wiki"), &one_callback(), &HASH)
        .await
        .expect("register")
        .expect("accepted");
    let photos = store
        .register_application(&acting, &name("test-photos"), &two, &[9; 32])
        .await
        .expect("register")
        .expect("accepted");
    assert_ne!(wiki.id, photos.id);
    let taken = store
        .register_application(&acting, &name(" Test-WIKI "), &two, &HASH)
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
    // Two actors, so that only the unique name serializes the registrations.
    let acting = fixture.session(ADMIN).await;
    let other_acting = fixture.session(SECOND_ADMIN).await;
    let other = fixture.database.store().await;
    other.ping().await.expect("warm up");

    let (app_name, app_callbacks) = (name("test-wiki"), one_callback());
    let (first, second) = tokio::join!(
        fixture
            .store
            .register_application(&acting, &app_name, &app_callbacks, &HASH),
        other.register_application(&other_acting, &app_name, &app_callbacks, &HASH),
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
            .register_application(&acting, &name("test-wiki"), &one_callback(), &HASH)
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
        .register_application(&acting, &name("test-wiki"), &one_callback(), &HASH)
        .await;
    assert_eq!(failed.err(), Some(DependencyError::Other));
    assert_eq!(count(&mut fixture.raw, "applications").await, 0);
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
    const ROWS: &str =
        "SELECT (to_jsonb(e) - 'application_id')::text FROM audit_events e ORDER BY id";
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
         VALUES ('application_delete', 'success', 'operator')",
    );
    assert!(bogus.execute(&mut raw).await.is_err());
    drop((store, raw));
    database.drop_database().await;
}
