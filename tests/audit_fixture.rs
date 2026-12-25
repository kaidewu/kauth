mod common;

use common::{TestDatabase, execute};
use kauth::domain::{AuditOperation, AuditPage, AuditQuery, AuditRecord};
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
        let query = AuditQuery { before, operation };
        self.store.audit_events(&query).await.expect("page")
    }

    /// The ids of each page, following `next_before` to the end.
    async fn pages(&self, operation: Option<AuditOperation>) -> Vec<Vec<i64>> {
        let mut pages = Vec::new();
        let mut before = None;
        loop {
            let page = self.page(before, operation).await;
            pages.push(ids(&page));
            before = page.next_before;
            if before.is_none() {
                return pages;
            }
        }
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
        application_id: Some(APPLICATION),
        application_name: Some("test-application".to_owned()),
        passkey_id: Some(PASSKEY),
        session_id: Some(SESSION),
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
             target_account_id, group_id, application_id, passkey_id, session_id) \
             VALUES ($1, 'success', 'account', $2, $3, $4, $5, $6, $7)",
        )
        .bind(operation.as_str())
        .bind(ADMIN)
        .bind(MEMBER)
        .bind(GROUP)
        .bind(APPLICATION)
        .bind(PASSKEY)
        .bind(SESSION)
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
    expected.push(bare(22, "operator"));
    expected.push(AuditRecord {
        outcome: "denied".to_owned(),
        reason: Some("test_reason".to_owned()),
        ..bare(23, "unauthenticated")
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
