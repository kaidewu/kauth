mod common;

use common::{TestDatabase, execute};
use kauth::domain::{
    ActiveSession, ApplicationName, AuditOperation, AuditPage, AuditQuery, AuditRecord,
    AuditSubject, BrowserToken, Callbacks, GRAPHITE, GroupName, IdTokenHint, SignOutClaim,
    SignOutDecision, TokenPurpose,
};
use kauth::storage::PostgresStore;
use sqlx::PgConnection;
use uuid::Uuid;

const ADMIN: Uuid = Uuid::from_u128(1);
const MEMBER: Uuid = Uuid::from_u128(2);
const GROUP: Uuid = Uuid::from_u128(3);
const APPLICATION: Uuid = Uuid::from_u128(4);
const PASSKEY: Uuid = Uuid::from_u128(5);
const SESSION: Uuid = Uuid::from_u128(6);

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
        let raw = database.raw().await;
        Self {
            database,
            store,
            raw,
        }
    }

    async fn rows(&mut self, operation: AuditOperation, count: i64) {
        sqlx::query(
            "INSERT INTO audit_events (operation, outcome, actor_kind) \
             SELECT $1, 'success', 'operator' FROM generate_series(1, $2)",
        )
        .bind(operation.as_str())
        .bind(count)
        .execute(&mut self.raw)
        .await
        .expect("insert events");
    }

    async fn page(&self, before: Option<i64>, operation: Option<AuditOperation>) -> AuditPage {
        let query = AuditQuery {
            before,
            operation,
            subject: None,
        };
        self.read(&query).await
    }

    async fn read(&self, query: &AuditQuery) -> AuditPage {
        self.store.audit_events(query).await.expect("page")
    }

    /// The ids of each page, following `next_before` to the end.
    async fn pages(&self, operation: Option<AuditOperation>) -> Vec<Vec<i64>> {
        let query = AuditQuery {
            operation,
            ..AuditQuery::default()
        };
        self.all_pages(query).await
    }

    async fn all_pages(&self, mut query: AuditQuery) -> Vec<Vec<i64>> {
        let mut pages = Vec::new();
        loop {
            let page = self.read(&query).await;
            pages.push(ids(&page));
            query.before = page.next_before;
            if query.before.is_none() {
                return pages;
            }
        }
    }

    async fn scalar(&mut self, sql: &'static str) -> i64 {
        sqlx::query_scalar(sql)
            .fetch_one(&mut self.raw)
            .await
            .expect("scalar")
    }

    async fn events_left(&mut self) -> i64 {
        self.scalar("SELECT count(*) FROM audit_events").await
    }

    /// The kept names, as `kind:name`.
    async fn kept_names(&mut self) -> Vec<String> {
        sqlx::query_scalar("SELECT kind || ':' || name FROM deleted_names ORDER BY 1")
            .fetch_all(&mut self.raw)
            .await
            .expect("kept names")
    }

    async fn drop_database(self) {
        drop((self.store, self.raw));
        self.database.drop_database().await;
    }
}

fn ids(page: &AuditPage) -> Vec<i64> {
    page.events.iter().map(|event| event.id).collect()
}

fn down(newest: i64, oldest: i64) -> Vec<i64> {
    (oldest..=newest).rev().collect()
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn pages_have_no_gap_and_do_not_move_when_rows_arrive() {
    let mut fixture = Fixture::new().await;
    assert_eq!(fixture.page(None, None).await.next_before, None);
    fixture.rows(AuditOperation::SignIn, 50).await;
    assert_eq!(fixture.pages(None).await, [down(50, 1)]);
    fixture.rows(AuditOperation::SignIn, 51).await;
    let expected = [down(101, 52), down(51, 2), down(1, 1)];
    assert_eq!(fixture.pages(None).await, expected);

    let first = fixture.page(None, None).await;
    assert_eq!(first.next_before, Some(52));
    fixture.rows(AuditOperation::SessionEnd, 1).await;
    let second = fixture.page(first.next_before, None).await;
    assert_eq!(ids(&second), down(51, 2));
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn the_filter_returns_one_operation_across_pages() {
    let mut fixture = Fixture::new().await;
    for _ in 0..51 {
        fixture.rows(AuditOperation::AccountRecover, 1).await;
        fixture.rows(AuditOperation::SignIn, 1).await;
    }
    let odd = |from: i64, to: i64| (from..=to).rev().step_by(2).collect::<Vec<_>>();
    let pages = fixture.pages(Some(AuditOperation::AccountRecover)).await;
    assert_eq!(pages, [odd(3, 101), vec![1]]);
    let none = fixture.page(None, Some(AuditOperation::GroupCreate)).await;
    assert_eq!((ids(&none), none.next_before), (Vec::new(), None));

    let definition: String = sqlx::query_scalar(
        "SELECT pg_get_constraintdef(oid) FROM pg_constraint \
         WHERE conname = 'audit_events_operation_check'",
    )
    .fetch_one(&mut fixture.raw)
    .await
    .expect("constraint");
    let mut allowed: Vec<&str> = definition.split('\'').skip(1).step_by(2).collect();
    let mut known = AuditOperation::ALL.map(AuditOperation::as_str);
    allowed.sort_unstable();
    known.sort_unstable();
    assert_eq!(allowed, known);
    fixture.drop_database().await;
}

/// An administrator with a live session.
async fn administrator(fixture: &mut Fixture) -> ActiveSession {
    execute(
        &mut fixture.raw,
        "INSERT INTO accounts (id, username, status, is_administrator, activated_at) VALUES \
         ('00000000-0000-0000-0000-000000000001', 'test-admin', 'active', true, now())",
    )
    .await;
    let token = BrowserToken::generate()
        .expect("token")
        .hash(TokenPurpose::Session);
    sqlx::query("INSERT INTO sso_sessions (account_id, token_hash) VALUES ($1, $2)")
        .bind(ADMIN)
        .bind(token.as_slice())
        .execute(&mut fixture.raw)
        .await
        .expect("session");
    let used = fixture.store.use_session(&token).await.expect("use");
    used.expect("live session")
}

async fn group(fixture: &Fixture, actor: &ActiveSession, raw: &str) -> Uuid {
    let name = GroupName::parse(raw).expect("synthetic group name");
    let created = fixture.store.create_group(actor, &name).await;
    created.expect("create").expect("accepted").id
}

/// (operation, group, group name, deleted, application name), oldest first.
async fn group_events(
    fixture: &Fixture,
) -> Vec<(String, Uuid, Option<String>, bool, Option<String>)> {
    let events = fixture.page(None, None).await.events;
    events
        .into_iter()
        .rev()
        .filter_map(|event| {
            Some((
                event.operation,
                event.group_id?,
                event.group_name,
                event.group_deleted,
                event.application_name,
            ))
        })
        .collect()
}

fn shown(
    operation: &str,
    group: Uuid,
    name: &str,
    deleted: bool,
    application: Option<&str>,
) -> (String, Uuid, Option<String>, bool, Option<String>) {
    (
        operation.to_owned(),
        group,
        Some(name.to_owned()),
        deleted,
        application.map(str::to_owned),
    )
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_deleted_group_keeps_its_last_name_apart_from_its_new_holder() {
    let mut fixture = Fixture::new().await;
    let acting = administrator(&mut fixture).await;
    let first = group(&fixture, &acting, "test-first").await;
    let renamed = GroupName::parse("test-group").expect("synthetic group name");
    let outcome = fixture.store.rename_group(&acting, first, &renamed).await;
    assert!(outcome.expect("rename").is_ok());
    let deleted = fixture.store.delete_group(&acting, first).await;
    assert_eq!(deleted, Ok(Ok(())));
    let second = group(&fixture, &acting, "test-group").await;

    let gone = |operation| shown(operation, first, "test-group", true, None);
    let mut expected = vec![
        gone("group_create"),
        gone("group_rename"),
        gone("group_delete"),
        shown("group_create", second, "test-group", false, None),
    ];
    assert_eq!(group_events(&fixture).await, expected);

    // The same name again: a second kept row for it.
    let deleted = fixture.store.delete_group(&acting, second).await;
    assert_eq!(deleted, Ok(Ok(())));
    expected[3] = shown("group_create", second, "test-group", true, None);
    expected.push(shown("group_delete", second, "test-group", true, None));
    assert_eq!(group_events(&fixture).await, expected);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn assignments_of_a_deleted_group_keep_both_names() {
    let mut fixture = Fixture::new().await;
    let acting = administrator(&mut fixture).await;
    execute(
        &mut fixture.raw,
        "INSERT INTO applications (id, name, callbacks, secret_hash) VALUES \
         ('00000000-0000-0000-0000-000000000004', 'test-application', \
         '{https://test.invalid/callback}', decode(repeat('00', 32), 'hex'))",
    )
    .await;
    let id = group(&fixture, &acting, "test-group").await;
    let store = &fixture.store;
    let allowed = store.add_application_group(&acting, APPLICATION, id).await;
    assert_eq!(allowed, Ok(Ok(true)));
    // A kept application name with the group's id says nothing about the group.
    sqlx::query(
        "INSERT INTO deleted_names (kind, id, name) VALUES ('application', $1, 'test-other')",
    )
    .bind(id)
    .execute(&mut fixture.raw)
    .await
    .expect("kept application name");
    let before = group_events(&fixture).await;
    let expected = shown("group_create", id, "test-group", false, None);
    assert_eq!(before[0], expected);

    let store = &fixture.store;
    let removed = store
        .remove_application_group(&acting, APPLICATION, id)
        .await;
    assert_eq!(removed, Ok(Ok(true)));
    assert_eq!(store.delete_group(&acting, id).await, Ok(Ok(())));
    let application = Some("test-application");
    let expected = [
        shown("group_create", id, "test-group", true, None),
        shown("application_group_add", id, "test-group", true, application),
        shown(
            "application_group_remove",
            id,
            "test-group",
            true,
            application,
        ),
        shown("group_delete", id, "test-group", true, None),
    ];
    assert_eq!(group_events(&fixture).await, expected);
    fixture.drop_database().await;
}

async fn application(fixture: &Fixture, actor: &ActiveSession) -> Uuid {
    let name = ApplicationName::parse("test-wiki").expect("synthetic application name");
    let callbacks = Callbacks::parse(&["https://test.invalid/callback"]).expect("callbacks");
    let registered = fixture
        .store
        .register_application(actor, &name, &callbacks, &Default::default(), &[0; 32])
        .await;
    registered.expect("register").expect("accepted").id
}

/// (operation, application, application name, deleted), oldest first.
async fn application_events(fixture: &Fixture) -> Vec<(String, Uuid, Option<String>, bool)> {
    let events = fixture.page(None, None).await.events;
    events
        .into_iter()
        .rev()
        .filter_map(|event| {
            Some((
                event.operation,
                event.application_id?,
                event.application_name,
                event.application_deleted,
            ))
        })
        .collect()
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_sign_out_shows_under_its_application_even_after_the_delete() {
    let mut fixture = Fixture::new().await;
    let acting = administrator(&mut fixture).await;
    let id = application(&fixture, &acting).await;
    let token = BrowserToken::generate()
        .expect("token")
        .hash(TokenPurpose::Session);
    sqlx::query("INSERT INTO sso_sessions (account_id, token_hash) VALUES ($1, $2)")
        .bind(ADMIN)
        .bind(token.as_slice())
        .execute(&mut fixture.raw)
        .await
        .expect("session");
    let session: Uuid = sqlx::query_scalar("SELECT id FROM sso_sessions WHERE token_hash = $1")
        .bind(token.as_slice())
        .fetch_one(&mut fixture.raw)
        .await
        .expect("session id");
    let claim = SignOutClaim {
        application_id: Some(id),
        hint: Some(IdTokenHint {
            application_id: id,
            account_id: ADMIN,
            session_id: session,
        }),
        return_to: None,
    };
    let decision = fixture.store.sign_out(Some(&token), &claim, false).await;
    assert!(matches!(
        decision,
        Ok(SignOutDecision::SignedOut { ended: true, .. })
    ));

    let filter = AuditQuery {
        operation: Some(AuditOperation::SessionEnd),
        subject: Some(AuditSubject::Application(id)),
        ..AuditQuery::default()
    };
    let shown = |page: AuditPage| {
        let events = page.events.into_iter();
        events
            .map(|event| (event.application_name, event.application_deleted))
            .collect::<Vec<_>>()
    };
    let named = |deleted| [(Some("test-wiki".to_owned()), deleted)];
    assert_eq!(shown(fixture.read(&filter).await), named(false));
    let deleted = fixture.store.delete_application(&acting, id).await;
    assert_eq!(deleted, Ok(Ok(())));
    assert_eq!(shown(fixture.read(&filter).await), named(true));
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_deleted_application_keeps_its_last_name_apart_from_its_new_holder() {
    let mut fixture = Fixture::new().await;
    let acting = administrator(&mut fixture).await;
    let id = group(&fixture, &acting, "test-group").await;
    let first = application(&fixture, &acting).await;
    // A kept group name with the application's id says nothing about the application.
    sqlx::query("INSERT INTO deleted_names (kind, id, name) VALUES ('group', $1, 'test-other')")
        .bind(first)
        .execute(&mut fixture.raw)
        .await
        .expect("kept group name");
    let allowed = fixture
        .store
        .add_application_group(&acting, first, id)
        .await;
    assert_eq!(allowed, Ok(Ok(true)));
    for operation in ["application_access", "token_exchange"] {
        sqlx::query(
            "INSERT INTO audit_events (operation, outcome, actor_kind, application_id) \
             VALUES ($1, 'success', 'operator', $2)",
        )
        .bind(operation)
        .bind(first)
        .execute(&mut fixture.raw)
        .await
        .expect("insert event");
    }
    let shown = |operation: &str, id: Uuid, deleted: bool| {
        let name = Some("test-wiki".to_owned());
        (operation.to_owned(), id, name, deleted)
    };
    let operations = [
        "application_register",
        "application_group_add",
        "application_access",
        "token_exchange",
    ];
    let before = operations.map(|operation| shown(operation, first, false));
    assert_eq!(application_events(&fixture).await, before);

    let deleted = fixture.store.delete_application(&acting, first).await;
    assert_eq!(deleted, Ok(Ok(())));
    let second = application(&fixture, &acting).await;
    let mut expected: Vec<_> = operations
        .iter()
        .chain(&["application_delete"])
        .map(|operation| shown(operation, first, true))
        .collect();
    expected.push(shown("application_register", second, false));
    assert_eq!(application_events(&fixture).await, expected);

    // The same name again: a second kept row for it.
    let deleted = fixture.store.delete_application(&acting, second).await;
    assert_eq!(deleted, Ok(Ok(())));
    let last = expected.len() - 1;
    expected[last] = shown("application_register", second, true);
    expected.push(shown("application_delete", second, true));
    assert_eq!(application_events(&fixture).await, expected);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_deleted_theme_keeps_its_last_name_while_an_event_refers_to_it() {
    let mut fixture = Fixture::new().await;
    execute(
        &mut fixture.raw,
        "INSERT INTO audit_events (operation, outcome, actor_kind, theme_id) VALUES \
         ('theme_delete', 'success', 'operator', '00000000-0000-0000-0000-000000000007'); \
         INSERT INTO deleted_names (kind, id, name) VALUES \
         ('theme', '00000000-0000-0000-0000-000000000007', 'test-theme'), \
         ('group', '00000000-0000-0000-0000-000000000007', 'test-namesake'), \
         ('theme', '00000000-0000-0000-0000-000000000008', 'test-unused')",
    )
    .await;
    let event = fixture.page(None, None).await.events.remove(0);
    assert_eq!(event.theme_name.as_deref(), Some("test-theme"));
    assert!(event.theme_deleted);
    assert_eq!((event.group_name, event.group_deleted), (None, false));
    assert_eq!(fixture.store.delete_unused_names().await, Ok(2));
    assert_eq!(fixture.kept_names().await, ["theme:test-theme"]);
    fixture.drop_database().await;
}

/// An event of an account that refers to everything a row can refer to.
fn record(operation: AuditOperation, id: i64) -> AuditRecord {
    AuditRecord {
        id,
        occurred_at: String::new(),
        operation: operation.as_str().to_owned(),
        outcome: "success".to_owned(),
        reason: None,
        actor_kind: "account".to_owned(),
        actor_id: Some(ADMIN),
        actor_username: Some("test-admin".to_owned()),
        target_account_id: Some(MEMBER),
        target_username: Some("test-renamed".to_owned()),
        group_id: Some(GROUP),
        group_name: Some("test-group".to_owned()),
        group_deleted: false,
        application_id: Some(APPLICATION),
        application_name: Some("test-application".to_owned()),
        application_deleted: false,
        passkey_id: Some(PASSKEY),
        session_id: Some(SESSION),
        theme_id: Some(GRAPHITE),
        theme_name: Some("graphite".to_owned()),
        theme_deleted: false,
    }
}

/// An event that refers to nothing.
fn bare(id: i64, actor_kind: &str) -> AuditRecord {
    AuditRecord {
        actor_kind: actor_kind.to_owned(),
        actor_id: None,
        actor_username: None,
        target_account_id: None,
        target_username: None,
        group_id: None,
        group_name: None,
        application_id: None,
        application_name: None,
        passkey_id: None,
        session_id: None,
        theme_id: None,
        theme_name: None,
        ..record(AuditOperation::SignIn, id)
    }
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn each_event_is_read_with_current_names() {
    let mut fixture = Fixture::new().await;
    execute(
        &mut fixture.raw,
        "INSERT INTO accounts (id, username, status, is_administrator, activated_at) VALUES \
         ('00000000-0000-0000-0000-000000000001', 'test-admin', 'active', true, now()), \
         ('00000000-0000-0000-0000-000000000002', 'test-member', 'active', false, now()); \
         INSERT INTO groups (id, name) VALUES \
         ('00000000-0000-0000-0000-000000000003', 'test-group'); \
         INSERT INTO applications (id, name, callbacks, secret_hash) VALUES \
         ('00000000-0000-0000-0000-000000000004', 'test-application', \
         '{https://test.invalid/callback}', decode(repeat('00', 32), 'hex'))",
    )
    .await;
    let mut expected = Vec::new();
    for (id, operation) in (1..).zip(AuditOperation::ALL) {
        sqlx::query(
            "INSERT INTO audit_events (operation, outcome, actor_kind, actor_account_id, \
             target_account_id, group_id, application_id, passkey_id, session_id, theme_id) \
             VALUES ($1, 'success', 'account', $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(operation.as_str())
        .bind(ADMIN)
        .bind(MEMBER)
        .bind(GROUP)
        .bind(APPLICATION)
        .bind(PASSKEY)
        .bind(SESSION)
        .bind(GRAPHITE)
        .execute(&mut fixture.raw)
        .await
        .expect("insert event");
        expected.push(record(operation, id));
    }
    execute(
        &mut fixture.raw,
        "INSERT INTO audit_events (operation, outcome, actor_kind, reason) VALUES \
         ('sign_in', 'success', 'operator', NULL), \
         ('sign_in', 'denied', 'unauthenticated', 'test_reason'); \
         UPDATE accounts SET username = 'test-renamed' WHERE username = 'test-member'",
    )
    .await;
    expected.push(bare(38, "operator"));
    expected.push(AuditRecord {
        outcome: "denied".to_owned(),
        reason: Some("test_reason".to_owned()),
        ..bare(39, "unauthenticated")
    });
    expected.reverse();

    let mut events = fixture.page(None, None).await.events;
    for event in &mut events {
        let at = std::mem::take(&mut event.occurred_at);
        assert!(
            at.len() == 27 && &at[10..11] == "T" && at.ends_with('Z'),
            "{at}"
        );
    }
    assert_eq!(events, expected);
    fixture.drop_database().await;
}

const SUBJECT: Uuid = Uuid::from_u128(9);
const OTHER: Uuid = Uuid::from_u128(8);

async fn two_accounts(fixture: &mut Fixture) {
    execute(
        &mut fixture.raw,
        "INSERT INTO accounts (id, username, status, is_administrator, activated_at) VALUES \
         ('00000000-0000-0000-0000-000000000009', 'test-subject', 'active', false, now()), \
         ('00000000-0000-0000-0000-000000000008', 'test-other', 'active', false, now())",
    )
    .await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn each_subject_pages_alone_and_with_a_type() {
    let mut fixture = Fixture::new().await;
    two_accounts(&mut fixture).await;
    // By `id % 6`: the subject acts, is affected, both, is the group, is the application, or none.
    // The group and the application have the subject's id, so a wrong column shows.
    sqlx::query(
        "INSERT INTO audit_events (operation, outcome, actor_kind, actor_account_id, \
         target_account_id, group_id, application_id) \
         SELECT CASE WHEN (n / 6) % 2 = 0 THEN 'sign_in' ELSE 'session_end' END, 'success', \
         CASE WHEN n % 6 IN (4, 5) THEN 'operator' ELSE 'account' END, \
         CASE WHEN n % 6 IN (1, 3) THEN $1 WHEN n % 6 IN (2, 0) THEN $2 END, \
         CASE WHEN n % 6 IN (2, 3) THEN $1 WHEN n % 6 IN (1, 0) THEN $2 END, \
         CASE n % 6 WHEN 4 THEN $1 WHEN 0 THEN $2 END, \
         CASE n % 6 WHEN 5 THEN $1 WHEN 0 THEN $2 END \
         FROM generate_series(1, 1320) AS n",
    )
    .bind(SUBJECT)
    .bind(OTHER)
    .execute(&mut fixture.raw)
    .await
    .expect("insert events");
    execute(
        &mut fixture.raw,
        "INSERT INTO deleted_names (kind, id, name) VALUES \
         ('group', '00000000-0000-0000-0000-000000000009', 'test-gone-group'), \
         ('application', '00000000-0000-0000-0000-000000000009', 'test-gone-application')",
    )
    .await;

    let subjects: [(AuditSubject, &[i64]); 3] = [
        (AuditSubject::Account(SUBJECT), &[1, 2, 3]),
        (AuditSubject::Group(SUBJECT), &[4]),
        (AuditSubject::Application(SUBJECT), &[5]),
    ];
    for (subject, residues) in subjects {
        for operation in [None, Some(AuditOperation::SignIn)] {
            let expected: Vec<i64> = (1..=1320)
                .rev()
                .filter(|n| residues.contains(&(n % 6)))
                .filter(|n| operation.is_none() || (n / 6) % 2 == 0)
                .collect();
            let expected: Vec<Vec<i64>> = expected.chunks(50).map(<[i64]>::to_vec).collect();
            assert!(expected.len() >= 3);
            let query = AuditQuery {
                before: None,
                operation,
                subject: Some(subject),
            };
            let pages = fixture.all_pages(query).await;
            assert_eq!(pages, expected, "{subject:?} {operation:?}");
        }
    }

    for (subject, group, application) in [
        (AuditSubject::Group(SUBJECT), Some("test-gone-group"), None),
        (
            AuditSubject::Application(SUBJECT),
            None,
            Some("test-gone-application"),
        ),
    ] {
        let query = AuditQuery {
            subject: Some(subject),
            ..AuditQuery::default()
        };
        let event = fixture.read(&query).await.events.remove(0);
        assert_eq!(event.group_name.as_deref(), group);
        assert_eq!(event.group_deleted, group.is_some());
        assert_eq!(event.application_name.as_deref(), application);
        assert_eq!(event.application_deleted, application.is_some());
    }

    let unknown = Uuid::from_u128(7);
    for subject in [
        AuditSubject::Account(unknown),
        AuditSubject::Group(unknown),
        AuditSubject::Application(unknown),
    ] {
        let query = AuditQuery {
            subject: Some(subject),
            ..AuditQuery::default()
        };
        let page = fixture.read(&query).await;
        assert_eq!((ids(&page), page.next_before), (Vec::new(), None));
    }
    fixture.drop_database().await;
}

/// (index, scans, tuples read) of each index on the events, and the rows read without one.
async fn reads(raw: &mut PgConnection) -> (Vec<(String, i64, i64)>, i64) {
    let indexes = sqlx::query_as(
        "SELECT indexrelname::text, idx_scan, idx_tup_read FROM pg_stat_user_indexes \
         WHERE relname = 'audit_events' ORDER BY 1",
    )
    .fetch_all(&mut *raw)
    .await
    .expect("index statistics");
    let sequential = sqlx::query_scalar(
        "SELECT seq_tup_read FROM pg_stat_user_tables WHERE relname = 'audit_events'",
    )
    .fetch_one(raw)
    .await
    .expect("table statistics");
    (indexes, sequential)
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn no_filter_or_expiry_batch_reads_through_the_table() {
    let mut fixture = Fixture::new().await;
    two_accounts(&mut fixture).await;
    // The oldest 8000 match every filter; the 12000 newer ones none.
    sqlx::query(
        "INSERT INTO audit_events (occurred_at, operation, outcome, actor_kind, \
         actor_account_id, target_account_id, group_id, application_id) \
         SELECT now() - CASE WHEN n <= 1500 THEN interval '400 days' ELSE interval '1 day' END, \
         CASE WHEN n <= 8000 THEN 'account_recover' ELSE 'sign_in' END, 'success', 'account', \
         s, s, s, s \
         FROM generate_series(1, 20000) AS n, \
         LATERAL (SELECT CASE WHEN n <= 8000 THEN $1 ELSE $2 END AS s) AS chosen",
    )
    .bind(SUBJECT)
    .bind(OTHER)
    .execute(&mut fixture.raw)
    .await
    .expect("insert events");
    // Cleaning the kept names is what reads the theme index.
    execute(
        &mut fixture.raw,
        "INSERT INTO deleted_names (kind, id, name) VALUES \
         ('theme', '00000000-0000-0000-0000-000000000009', 'test-gone-theme')",
    )
    .await;
    execute(&mut fixture.raw, "ANALYZE").await;
    execute(
        &mut fixture.raw,
        "DO $$ BEGIN EXECUTE format(\
         'ALTER DATABASE %I SET plan_cache_mode = force_generic_plan', current_database()); \
         END $$",
    )
    .await;
    let (before, sequential) = reads(&mut fixture.raw).await;

    // Open connections keep the old plan mode, and closing them publishes their statistics.
    let store = fixture.database.store().await;
    let recover = Some(AuditOperation::AccountRecover);
    let mut queries = vec![(recover, None)];
    for subject in [
        AuditSubject::Account(SUBJECT),
        AuditSubject::Group(SUBJECT),
        AuditSubject::Application(SUBJECT),
    ] {
        queries.extend([(None, Some(subject)), (recover, Some(subject))]);
    }
    for (operation, subject) in queries {
        let query = AuditQuery {
            before: None,
            operation,
            subject,
        };
        let page = store.audit_events(&query).await.expect("page");
        assert_eq!(ids(&page), down(8000, 7951), "{query:?}");
    }
    let deleted = store.delete_expired_events().await;
    assert_eq!(deleted, Ok(1000));
    assert_eq!(store.delete_unused_names().await, Ok(1));
    drop(store);

    // Statistics arrive late: wait until every index shows its scan.
    let mut after = reads(&mut fixture.raw).await;
    for _ in 0..150 {
        if after.0.iter().all(|(_, scans, _)| *scans > 0) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        after = reads(&mut fixture.raw).await;
    }
    assert_eq!(after.0.len(), 8);
    for ((name, _, read_before), (_, scans, read)) in before.iter().zip(&after.0) {
        assert!(*scans > 0, "{name} was not used");
        if name == "audit_events_pkey" {
            let grown = read - read_before;
            assert!(grown < 5000, "{grown} rows read on {name}");
        }
    }
    assert_eq!(after.1, sequential);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn events_expire_after_a_year_and_take_unused_names_with_them() {
    let mut fixture = Fixture::new().await;
    // Group 7 has events only as a group, applications 5 and 6 only as applications.
    execute(
        &mut fixture.raw,
        "INSERT INTO groups (id, name) VALUES \
         ('00000000-0000-0000-0000-000000000003', 'test-live'); \
         INSERT INTO audit_events (occurred_at, operation, outcome, actor_kind, group_id, \
         application_id) VALUES \
         (now() - interval '366 days', 'group_delete', 'success', 'operator', \
         '00000000-0000-0000-0000-000000000007', NULL), \
         (now() - interval '364 days', 'group_delete', 'success', 'operator', \
         '00000000-0000-0000-0000-000000000007', NULL), \
         (now() - interval '364 days', 'application_delete', 'success', 'operator', NULL, \
         '00000000-0000-0000-0000-000000000005'), \
         (now() - interval '366 days', 'application_delete', 'success', 'operator', NULL, \
         '00000000-0000-0000-0000-000000000006'); \
         INSERT INTO deleted_names (kind, id, name) VALUES \
         ('group', '00000000-0000-0000-0000-000000000007', 'test-group'), \
         ('application', '00000000-0000-0000-0000-000000000007', 'test-namesake'), \
         ('application', '00000000-0000-0000-0000-000000000005', 'test-kept'), \
         ('application', '00000000-0000-0000-0000-000000000006', 'test-unused')",
    )
    .await;
    assert_eq!(fixture.store.delete_expired_events().await, Ok(2));
    assert_eq!(fixture.events_left().await, 2);
    assert_eq!(fixture.store.delete_unused_names().await, Ok(2));
    let kept = ["application:test-kept", "group:test-group"];
    assert_eq!(fixture.kept_names().await, kept);

    execute(
        &mut fixture.raw,
        "UPDATE audit_events SET occurred_at = now() - interval '366 days'",
    )
    .await;
    assert_eq!(fixture.store.delete_expired_events().await, Ok(2));
    assert_eq!(fixture.store.delete_unused_names().await, Ok(2));
    assert!(fixture.kept_names().await.is_empty());
    let live = fixture.scalar("SELECT count(*) FROM groups").await;
    assert_eq!(live, 1);

    execute(
        &mut fixture.raw,
        "INSERT INTO audit_events (occurred_at, operation, outcome, actor_kind) \
         SELECT now() - interval '366 days', 'sign_in', 'success', 'operator' \
         FROM generate_series(1, 1001)",
    )
    .await;
    assert_eq!(fixture.store.delete_expired_events().await, Ok(1000));
    assert_eq!(fixture.events_left().await, 1);
    assert_eq!(fixture.store.delete_expired_events().await, Ok(1));
    assert_eq!(fixture.events_left().await, 0);
    fixture.drop_database().await;
}
