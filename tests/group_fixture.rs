mod common;

use common::{GroupAuditRow, TestDatabase, count, execute, group_audit_rows};
use kauth::domain::{
    AccountRejection, ActiveSession, BrowserToken, GroupName, GroupRejection,
    SESSION_ABSOLUTE_SECS, SESSION_IDLE_SECS, TokenPurpose, Username,
};
use kauth::storage::{DependencyError, PostgresStore};
use sqlx::PgConnection;
use uuid::Uuid;

const ADMIN: Uuid = Uuid::from_u128(1);
const MEMBER: Uuid = Uuid::from_u128(2);
const OTHER: Uuid = Uuid::from_u128(3);

struct Fixture {
    database: TestDatabase,
    store: PostgresStore,
    raw: PgConnection,
}

fn name(raw: &str) -> GroupName {
    GroupName::parse(raw).expect("synthetic group name")
}

fn row(
    operation: &str,
    target: Option<Uuid>,
    group: Option<Uuid>,
    reason: Option<&str>,
) -> GroupAuditRow {
    let outcome = if reason.is_some() {
        "denied"
    } else {
        "success"
    };
    (
        operation.to_owned(),
        outcome.to_owned(),
        Some(ADMIN),
        target,
        group,
        reason.map(str::to_owned),
    )
}

impl Fixture {
    async fn new() -> Self {
        let database = TestDatabase::create().await;
        let store = database.store().await;
        store.migrate().await.expect("migrate");
        let raw = database.raw().await;
        let mut fixture = Self {
            database,
            store,
            raw,
        };
        fixture.insert(ADMIN, "test-admin", "active", true).await;
        fixture.insert(MEMBER, "test-member", "active", false).await;
        fixture.insert(OTHER, "test-other", "pending", false).await;
        fixture
    }

    async fn insert(&mut self, id: Uuid, username: &str, status: &str, administrator: bool) {
        sqlx::query(
            "INSERT INTO accounts (id, username, status, is_administrator, activated_at) \
             VALUES ($1, $2, $3, $4, CASE WHEN $3 = 'active' THEN now() END)",
        )
        .bind(id)
        .bind(username)
        .bind(status)
        .bind(administrator)
        .execute(&mut self.raw)
        .await
        .expect("insert account");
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

    async fn group(&self, actor: &ActiveSession, raw: &str) -> Uuid {
        let created = self.store.create_group(actor, &name(raw)).await;
        created.expect("create").expect("accepted").id
    }

    async fn members(&self, group: Uuid) -> Vec<(Uuid, String)> {
        let members = self.store.group_members(group).await.expect("members");
        members
            .expect("known group")
            .into_iter()
            .map(|account| (account.id, account.username.as_str().to_owned()))
            .collect()
    }

    async fn drop_database(self) {
        drop((self.store, self.raw));
        self.database.drop_database().await;
    }
}

fn member(id: Uuid, username: &str) -> (Uuid, String) {
    (id, username.to_owned())
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn memberships_follow_the_identity_and_leave_each_other_alone() {
    let mut fixture = Fixture::new().await;
    let acting = fixture.session(ADMIN).await;
    let first = fixture.group(&acting, "test-first").await;
    let second = fixture.group(&acting, "test-second").await;
    let empty = fixture.group(&acting, "test-empty").await;
    for group in [second, first] {
        // MEMBER is added twice and OTHER is pending.
        for (account, changed) in [(MEMBER, true), (MEMBER, false), (OTHER, true)] {
            let added = fixture
                .store
                .add_group_member(&acting, group, account)
                .await;
            assert_eq!(added, Ok(Ok(changed)));
        }
    }

    let renamed = Username::parse("test-renamed").expect("synthetic username");
    let outcome = fixture.store.rename_account(ADMIN, MEMBER, &renamed).await;
    assert!(outcome.expect("rename").is_ok());
    let both = [member(OTHER, "test-other"), member(MEMBER, "test-renamed")];
    assert_eq!(fixture.members(first).await, both);
    assert_eq!(fixture.members(second).await, both);

    for changed in [true, false] {
        let removed = fixture
            .store
            .remove_group_member(&acting, first, MEMBER)
            .await;
        assert_eq!(removed, Ok(Ok(changed)));
    }
    assert_eq!(fixture.members(first).await, [member(OTHER, "test-other")]);
    assert_eq!(fixture.members(second).await, both);
    assert_eq!(fixture.members(empty).await, []);
    assert_eq!(fixture.store.group_members(Uuid::new_v4()).await, Ok(None));
    let listed = fixture.store.groups().await.expect("groups");
    let listed: Vec<Uuid> = listed.iter().map(|group| group.id).collect();
    assert_eq!(listed, [empty, first, second], "ordered by name");

    let change = |operation, account, group| row(operation, Some(account), Some(group), None);
    let expected = [
        row("group_create", None, Some(first), None),
        row("group_create", None, Some(second), None),
        row("group_create", None, Some(empty), None),
        change("group_member_add", MEMBER, second),
        change("group_member_add", OTHER, second),
        change("group_member_add", MEMBER, first),
        change("group_member_add", OTHER, first),
        change("group_member_remove", MEMBER, first),
    ];
    assert_eq!(group_audit_rows(&mut fixture.raw).await, expected);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn taken_names_and_unknown_ids_are_audited() {
    let mut fixture = Fixture::new().await;
    let acting = fixture.session(ADMIN).await;
    let group = fixture.group(&acting, "test-group").await;
    let taken = fixture
        .store
        .create_group(&acting, &name(" Test-GROUP "))
        .await;
    assert_eq!(taken, Ok(Err(GroupRejection::NameTaken)));

    let unknown = Uuid::new_v4();
    let no_account = GroupRejection::Account(AccountRejection::UnknownAccount);
    for (target_group, account, rejection) in [
        (group, unknown, no_account),
        (unknown, MEMBER, GroupRejection::UnknownGroup),
        (unknown, unknown, no_account),
    ] {
        let store = &fixture.store;
        let added = store.add_group_member(&acting, target_group, account).await;
        assert_eq!(added, Ok(Err(rejection)));
        let removed = store
            .remove_group_member(&acting, target_group, account)
            .await;
        assert_eq!(removed, Ok(Err(rejection)));
    }

    let mut expected = vec![
        row("group_create", None, Some(group), None),
        row("group_create", None, Some(group), Some("group_name_taken")),
    ];
    for (account, known_group, reason) in [
        (None, Some(group), "unknown_account"),
        (Some(MEMBER), None, "unknown_group"),
        (None, None, "unknown_account"),
    ] {
        for operation in ["group_member_add", "group_member_remove"] {
            expected.push(row(operation, account, known_group, Some(reason)));
        }
    }
    assert_eq!(group_audit_rows(&mut fixture.raw).await, expected);
    assert_eq!(count(&mut fixture.raw, "groups").await, 1);
    assert_eq!(count(&mut fixture.raw, "group_members").await, 0);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn an_actor_that_lost_its_rights_or_session_changes_nothing() {
    let mut fixture = Fixture::new().await;
    let setup = fixture.session(ADMIN).await;
    let group = fixture.group(&setup, "test-group").await;
    let added = fixture.store.add_group_member(&setup, group, MEMBER).await;
    assert_eq!(added, Ok(Ok(true)));
    let seeded = group_audit_rows(&mut fixture.raw).await.len();

    let demoted = "UPDATE accounts SET is_administrator = false WHERE id = $1";
    let disabled = "UPDATE accounts SET status = 'disabled' WHERE id = $1";
    let ended = "UPDATE sso_sessions SET ended_at = clock_timestamp() WHERE id = $1";
    let idle = "UPDATE sso_sessions SET \
                last_used_at = clock_timestamp() - make_interval(secs => $2) WHERE id = $1";
    let old = "UPDATE sso_sessions SET \
               authenticated_at = clock_timestamp() - make_interval(secs => $2) WHERE id = $1";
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

        let expected = GroupRejection::Account(rejection);
        let store = &fixture.store;
        let created = store.create_group(&acting, &name("test-new")).await;
        assert_eq!(created, Ok(Err(expected)));
        let added = store.add_group_member(&acting, group, OTHER).await;
        assert_eq!(added, Ok(Err(expected)));
        let removed = store.remove_group_member(&acting, group, MEMBER).await;
        assert_eq!(removed, Ok(Err(expected)));

        let reason = Some(rejection.as_str());
        let seen = |id| (!by_account).then_some(id);
        let rows = group_audit_rows(&mut fixture.raw).await;
        let last = [
            row("group_create", None, None, reason),
            row("group_member_add", seen(OTHER), Some(group), reason),
            row("group_member_remove", seen(MEMBER), Some(group), reason),
        ];
        assert_eq!(rows[rows.len() - 3..], last);
        execute(
            &mut fixture.raw,
            "UPDATE accounts SET is_administrator = true, status = 'active' \
             WHERE username = 'test-admin'",
        )
        .await;
    }
    assert_eq!(
        group_audit_rows(&mut fixture.raw).await.len(),
        seeded + 5 * 3
    );
    assert_eq!(count(&mut fixture.raw, "groups").await, 1);
    let kept = [member(MEMBER, "test-member")];
    assert_eq!(fixture.members(group).await, kept);
    fixture.drop_database().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn concurrent_equal_changes_make_one_row() {
    let mut fixture = Fixture::new().await;
    let second_admin = Uuid::from_u128(4);
    fixture
        .insert(second_admin, "test-second-admin", "active", true)
        .await;
    let acting = fixture.session(ADMIN).await;
    let other_acting = fixture.session(second_admin).await;
    let other = fixture.database.store().await;
    other.ping().await.expect("warm up");

    // Two actors, so that only the unique name serializes the creates.
    let group_name = name("test-group");
    let (first, second) = tokio::join!(
        fixture.store.create_group(&acting, &group_name),
        other.create_group(&other_acting, &group_name),
    );
    let outcomes = [first.expect("first"), second.expect("second")];
    assert_eq!(outcomes.iter().filter(|o| o.is_ok()).count(), 1);
    assert!(outcomes.contains(&Err(GroupRejection::NameTaken)));
    assert_eq!(count(&mut fixture.raw, "groups").await, 1);

    let group = fixture.store.groups().await.expect("groups")[0].id;
    let (first, second) = tokio::join!(
        fixture.store.add_group_member(&acting, group, MEMBER),
        other.add_group_member(&other_acting, group, MEMBER),
    );
    let mut changed = [first, second].map(|o| o.expect("add").expect("accepted"));
    changed.sort_unstable();
    assert_eq!(changed, [false, true]);
    assert_eq!(count(&mut fixture.raw, "group_members").await, 1);
    let rows = group_audit_rows(&mut fixture.raw).await;
    assert_eq!(rows.iter().filter(|r| r.0 == "group_member_add").count(), 1);
    drop(other);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn recovery_and_disable_keep_memberships() {
    let mut fixture = Fixture::new().await;
    let acting = fixture.session(ADMIN).await;
    let group = fixture.group(&acting, "test-group").await;
    let added = fixture.store.add_group_member(&acting, group, MEMBER).await;
    assert_eq!(added, Ok(Ok(true)));
    let kept = [member(MEMBER, "test-member")];

    let recovered = fixture.store.recover_account(&acting, MEMBER).await;
    assert!(recovered.expect("recover").is_ok());
    assert_eq!(fixture.members(group).await, kept);
    let disabled = fixture.store.disable_account(ADMIN, MEMBER).await;
    assert!(disabled.expect("disable").is_ok());
    assert_eq!(fixture.members(group).await, kept);

    // A disabled account can still be removed and added.
    let store = &fixture.store;
    let removed = store.remove_group_member(&acting, group, MEMBER).await;
    assert_eq!(removed, Ok(Ok(true)));
    let added = store.add_group_member(&acting, group, MEMBER).await;
    assert_eq!(added, Ok(Ok(true)));
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn the_name_check_agrees_with_group_name() {
    let mut fixture = Fixture::new().await;
    let (max, long) = ("a".repeat(64), "a".repeat(65));
    for raw in [
        "abc", "0.b_c-d", &max, &long, "ab", ".abc", "-abc", "_abc", "a b", "Abc", " abc", "abç",
    ] {
        let parsed = GroupName::parse(raw).is_ok_and(|parsed| parsed.as_str() == raw);
        let stored = sqlx::query("INSERT INTO groups (name) VALUES ($1)")
            .bind(raw)
            .execute(&mut fixture.raw)
            .await;
        assert_eq!(stored.is_ok(), parsed, "{raw:?}");
    }
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn groups_migration_keeps_existing_audit_rows() {
    const ROWS: &str =
        "SELECT (to_jsonb(e) - 'group_id' - 'application_id')::text FROM audit_events e";
    let database = TestDatabase::create().await;
    let mut raw = database.raw().await;
    let migrator = sqlx::migrate!();
    migrator.run_to(8, &mut raw).await.expect("migrate to 8");
    execute(
        &mut raw,
        "INSERT INTO audit_events (operation, outcome, actor_kind) \
         VALUES ('session_end', 'success', 'operator')",
    )
    .await;
    let before: String = sqlx::query_scalar(ROWS)
        .fetch_one(&mut raw)
        .await
        .expect("row");
    let store = database.store().await;
    store.migrate().await.expect("migrate");
    let after: String = sqlx::query_scalar(ROWS)
        .fetch_one(&mut raw)
        .await
        .expect("row");
    assert_eq!(after, before);
    let grouped: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit_events WHERE group_id IS NOT NULL")
            .fetch_one(&mut raw)
            .await
            .expect("count");
    assert_eq!(grouped, 0);
    drop((store, raw));
    database.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_failed_audit_insert_changes_nothing() {
    let mut fixture = Fixture::new().await;
    let acting = fixture.session(ADMIN).await;
    let group = fixture.group(&acting, "test-group").await;
    let added = fixture.store.add_group_member(&acting, group, MEMBER).await;
    assert_eq!(added, Ok(Ok(true)));
    execute(
        &mut fixture.raw,
        "ALTER TABLE audit_events ADD CONSTRAINT blocked \
         CHECK (operation NOT LIKE 'group\\_%') NOT VALID",
    )
    .await;

    let store = &fixture.store;
    let created = store.create_group(&acting, &name("test-new")).await;
    assert_eq!(created.err(), Some(DependencyError::Other));
    let added = store.add_group_member(&acting, group, OTHER).await;
    assert_eq!(added, Err(DependencyError::Other));
    let removed = store.remove_group_member(&acting, group, MEMBER).await;
    assert_eq!(removed, Err(DependencyError::Other));
    assert_eq!(count(&mut fixture.raw, "groups").await, 1);
    let kept = [member(MEMBER, "test-member")];
    assert_eq!(fixture.members(group).await, kept);
    fixture.drop_database().await;
}
