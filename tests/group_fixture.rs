mod common;

use std::time::Duration;

use common::{GroupAuditRow, TestDatabase, count, execute, group_audit_rows, wait_for_lock_wait};
use kauth::domain::{
    AccountRejection, ActiveSession, BrowserToken, Group, GroupName, GroupRejection,
    SESSION_ABSOLUTE_SECS, SESSION_IDLE_SECS, TokenPurpose, Username,
};
use kauth::storage::{DependencyError, PostgresStore};
use sqlx::{Connection, PgConnection};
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
        let renamed = store
            .rename_group(&acting, group, &name("test-renamed"))
            .await;
        assert_eq!(renamed, Ok(Err(expected)));
        assert_eq!(store.delete_group(&acting, group).await, Ok(Err(expected)));

        let reason = Some(rejection.as_str());
        let seen = |id| (!by_account).then_some(id);
        let rows = group_audit_rows(&mut fixture.raw).await;
        let last = [
            row("group_create", None, None, reason),
            row("group_member_add", seen(OTHER), Some(group), reason),
            row("group_member_remove", seen(MEMBER), Some(group), reason),
            row("group_rename", None, Some(group), reason),
            row("group_delete", None, Some(group), reason),
        ];
        assert_eq!(rows[rows.len() - 5..], last);
        execute(
            &mut fixture.raw,
            "UPDATE accounts SET is_administrator = true, status = 'active' \
             WHERE username = 'test-admin'",
        )
        .await;
    }
    assert_eq!(
        group_audit_rows(&mut fixture.raw).await.len(),
        seeded + 5 * 5
    );
    assert_eq!(count(&mut fixture.raw, "groups").await, 1);
    let listed = fixture.store.groups().await.expect("groups");
    assert_eq!(listed[0].name, name("test-group"));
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

    // Two actors, so that only the claim lock serializes the creates.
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
async fn an_account_lists_only_its_groups_by_name() {
    let mut fixture = Fixture::new().await;
    let acting = fixture.session(ADMIN).await;
    let readers = fixture.group(&acting, "test-readers").await;
    let family = fixture.group(&acting, "test-family").await;
    let other = fixture.group(&acting, "test-other-group").await;
    for (group, account) in [(readers, MEMBER), (family, MEMBER), (other, OTHER)] {
        let added = fixture
            .store
            .add_group_member(&acting, group, account)
            .await;
        assert_eq!(added, Ok(Ok(true)));
    }
    let disabled = fixture.store.disable_account(ADMIN, MEMBER).await;
    assert!(disabled.expect("disable").is_ok());
    let both = vec![
        group_value(family, "test-family"),
        group_value(readers, "test-readers"),
    ];
    let store = &fixture.store;
    assert_eq!(store.account_groups(MEMBER).await, Ok(Some(both)));
    assert_eq!(store.account_groups(ADMIN).await, Ok(Some(Vec::new())));
    assert_eq!(store.account_groups(Uuid::new_v4()).await, Ok(None));

    let renamed = store
        .rename_group(&acting, readers, &name("test-archive"))
        .await;
    assert!(renamed.expect("rename").is_ok());
    let deleted = store.delete_group(&acting, family).await;
    assert!(deleted.expect("delete").is_ok());
    let left = vec![group_value(readers, "test-archive")];
    assert_eq!(store.account_groups(MEMBER).await, Ok(Some(left)));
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
    const ROWS: &str = "SELECT (to_jsonb(e) - 'group_id' - 'application_id' - 'theme_id')::text FROM audit_events e";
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
    let renamed = store
        .rename_group(&acting, group, &name("test-renamed"))
        .await;
    assert_eq!(renamed, Err(DependencyError::Other));
    let deleted = store.delete_group(&acting, group).await;
    assert_eq!(deleted, Err(DependencyError::Other));
    assert_eq!(count(&mut fixture.raw, "groups").await, 1);
    let listed = fixture.store.groups().await.expect("groups");
    assert_eq!(listed[0].name, name("test-group"));
    let kept = [member(MEMBER, "test-member")];
    assert_eq!(fixture.members(group).await, kept);
    assert_eq!(count(&mut fixture.raw, "deleted_names").await, 0);
    fixture.drop_database().await;
}

fn group_value(id: Uuid, raw: &str) -> Group {
    Group {
        id,
        name: name(raw),
    }
}

async fn application(conn: &mut PgConnection) -> Uuid {
    execute(
        conn,
        "INSERT INTO applications (id, name, callbacks, secret_hash) VALUES \
         ('00000000-0000-0000-0000-000000000009', 'test-application', \
         '{https://test.invalid/callback}', decode(repeat('00', 32), 'hex'))",
    )
    .await;
    Uuid::from_u128(9)
}

async fn kept_names(conn: &mut PgConnection) -> Vec<(String, Uuid, String)> {
    sqlx::query_as("SELECT kind, id, name FROM deleted_names ORDER BY name")
        .fetch_all(conn)
        .await
        .expect("kept names")
}

fn kept(id: Uuid, raw: &str) -> (String, Uuid, String) {
    ("group".to_owned(), id, raw.to_owned())
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_rename_keeps_members_and_allowed_applications() {
    let mut fixture = Fixture::new().await;
    let acting = fixture.session(ADMIN).await;
    let group = fixture.group(&acting, "test-group").await;
    let other = fixture.group(&acting, "test-other-group").await;
    let added = fixture.store.add_group_member(&acting, group, MEMBER).await;
    assert_eq!(added, Ok(Ok(true)));
    let app = application(&mut fixture.raw).await;
    let store = &fixture.store;
    let allowed = store.add_application_group(&acting, app, group).await;
    assert_eq!(allowed, Ok(Ok(true)));

    let renamed = group_value(group, "test-renamed");
    for (raw, changed) in [("test-renamed", true), (" Test-RENAMED ", false)] {
        let outcome = store.rename_group(&acting, group, &name(raw)).await;
        assert_eq!(outcome, Ok(Ok((renamed.clone(), changed))));
    }
    let taken = store
        .rename_group(&acting, group, &name("test-other-group"))
        .await;
    assert_eq!(taken, Ok(Err(GroupRejection::NameTaken)));
    let unknown = store
        .rename_group(&acting, Uuid::new_v4(), &name("test-other-group"))
        .await;
    assert_eq!(unknown, Ok(Err(GroupRejection::UnknownGroup)));

    let kept = [member(MEMBER, "test-member")];
    assert_eq!(fixture.members(group).await, kept);
    let allowed = fixture.store.application_groups(app).await.expect("groups");
    assert_eq!(allowed, Some(vec![renamed]));
    let rows = group_audit_rows(&mut fixture.raw).await;
    let expected = [
        row("group_rename", None, Some(group), None),
        row("group_rename", None, Some(group), Some("group_name_taken")),
        row("group_rename", None, None, Some("unknown_group")),
    ];
    assert_eq!(rows[3..], expected);
    assert_eq!(fixture.members(other).await, []);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_delete_keeps_the_accounts_and_the_name_and_is_refused_while_in_use() {
    let mut fixture = Fixture::new().await;
    let acting = fixture.session(ADMIN).await;
    let group = fixture.group(&acting, "test-group").await;
    for account in [MEMBER, OTHER] {
        let added = fixture
            .store
            .add_group_member(&acting, group, account)
            .await;
        assert_eq!(added, Ok(Ok(true)));
    }
    let app = application(&mut fixture.raw).await;
    let store = &fixture.store;
    let allowed = store.add_application_group(&acting, app, group).await;
    assert_eq!(allowed, Ok(Ok(true)));
    let refused = store.delete_group(&acting, group).await;
    assert_eq!(refused, Ok(Err(GroupRejection::InUse)));
    assert_eq!(fixture.members(group).await.len(), 2);
    assert_eq!(count(&mut fixture.raw, "deleted_names").await, 0);

    let store = &fixture.store;
    let removed = store.remove_application_group(&acting, app, group).await;
    assert_eq!(removed, Ok(Ok(true)));
    assert_eq!(store.delete_group(&acting, group).await, Ok(Ok(())));
    let gone = Ok(Err(GroupRejection::UnknownGroup));
    assert_eq!(store.delete_group(&acting, group).await, gone);
    let renamed = store
        .rename_group(&acting, group, &name("test-renamed"))
        .await;
    assert_eq!(renamed, Ok(Err(GroupRejection::UnknownGroup)));
    assert_eq!(store.group_members(group).await, Ok(None));
    assert_eq!(count(&mut fixture.raw, "groups").await, 0);
    assert_eq!(count(&mut fixture.raw, "group_members").await, 0);
    assert_eq!(count(&mut fixture.raw, "accounts").await, 3);
    let expected = [kept(group, "test-group")];
    assert_eq!(kept_names(&mut fixture.raw).await, expected);

    let rows = group_audit_rows(&mut fixture.raw).await;
    let expected = [
        row("group_delete", None, Some(group), Some("group_in_use")),
        row("group_delete", None, Some(group), None),
        row("group_delete", None, None, Some("unknown_group")),
        row("group_rename", None, None, Some("unknown_group")),
    ];
    assert_eq!(rows[3..], expected);
    fixture.drop_database().await;
}

/// Runs `call` while another transaction holds `sql`, which commits once the call waits for it.
async fn behind<T>(
    database: &TestDatabase,
    sql: &'static str,
    group: Uuid,
    call: impl Future<Output = T>,
) -> T {
    let mut holder = database.raw().await;
    let mut probe = database.raw().await;
    let mut held = holder.begin().await.expect("begin");
    sqlx::query(sql)
        .bind(group)
        .execute(&mut *held)
        .await
        .expect("hold");
    let release = async {
        wait_for_lock_wait(&mut probe).await;
        held.commit().await.expect("release");
    };
    tokio::join!(call, release).0
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn changes_wait_for_a_delete_or_a_rename_in_progress() {
    let mut fixture = Fixture::new().await;
    let acting = fixture.session(ADMIN).await;
    let group = fixture.group(&acting, "test-group").await;
    let (database, store) = (&fixture.database, &fixture.store);

    let rename = "UPDATE groups SET name = 'test-renamed' WHERE id = $1";
    let add = store.add_group_member(&acting, group, MEMBER);
    assert_eq!(behind(database, rename, group, add).await, Ok(Ok(true)));

    let delete = "WITH gone AS (DELETE FROM group_members WHERE group_id = $1) \
                  DELETE FROM groups WHERE id = $1";
    let add = store.add_group_member(&acting, group, OTHER);
    let refused = Ok(Err(GroupRejection::UnknownGroup));
    assert_eq!(behind(database, delete, group, add).await, refused);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_delete_waits_for_a_membership_or_an_assignment_in_progress() {
    let mut fixture = Fixture::new().await;
    let acting = fixture.session(ADMIN).await;
    let joined = fixture.group(&acting, "test-joined").await;
    let allowed = fixture.group(&acting, "test-allowed").await;
    application(&mut fixture.raw).await;
    let (database, store) = (&fixture.database, &fixture.store);

    // `MEMBER`: the foreign key locks the account, which must not be the actor's.
    let join = "INSERT INTO group_members (group_id, account_id) \
                VALUES ($1, '00000000-0000-0000-0000-000000000002')";
    let delete = store.delete_group(&acting, joined);
    assert_eq!(behind(database, join, joined, delete).await, Ok(Ok(())));

    let allow = "INSERT INTO application_groups (group_id, application_id) \
                 VALUES ($1, '00000000-0000-0000-0000-000000000009')";
    let delete = store.delete_group(&acting, allowed);
    let refused = Ok(Err(GroupRejection::InUse));
    assert_eq!(behind(database, allow, allowed, delete).await, refused);
    assert_eq!(count(&mut fixture.raw, "groups").await, 1);
    assert_eq!(count(&mut fixture.raw, "group_members").await, 0);
    fixture.drop_database().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn create_rename_and_delete_wait_for_the_claim_lock_before_any_row() {
    let mut fixture = Fixture::new().await;
    let acting = fixture.session(ADMIN).await;
    let renamed = fixture.group(&acting, "test-renaming").await;
    let deleted = fixture.group(&acting, "test-deleting").await;
    let mut holder = fixture.database.raw().await;
    let mut probe = fixture.database.raw().await;
    let mut held = holder.begin().await.expect("begin");
    sqlx::query("SELECT pg_advisory_xact_lock(5002)")
        .execute(&mut *held)
        .await
        .expect("hold the claim lock");

    let (new, after) = (name("test-new"), name("test-renamed"));
    let release = async {
        let all_wait = async {
            loop {
                let waiting: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND NOT granted \
                     AND database = (SELECT oid FROM pg_database WHERE datname = current_database())",
                )
                .fetch_one(&mut probe)
                .await
                .expect("locks");
                if waiting == 3 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), all_wait)
            .await
            .expect("every call waits for the claim lock");
        sqlx::query("SELECT id FROM accounts FOR UPDATE NOWAIT")
            .execute(&mut probe)
            .await
            .expect("no account row is locked yet");
        held.commit().await.expect("release");
    };
    let store = &fixture.store;
    let (created, renamed, deleted, ()) = tokio::join!(
        store.create_group(&acting, &new),
        store.rename_group(&acting, renamed, &after),
        store.delete_group(&acting, deleted),
        release,
    );
    assert!(matches!(created, Ok(Ok(_))));
    assert!(matches!(renamed, Ok(Ok((_, true)))));
    assert_eq!(deleted, Ok(Ok(())));
    fixture.drop_database().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn claims_from_two_stores_never_fail() {
    let mut fixture = Fixture::new().await;
    let second_admin = Uuid::from_u128(4);
    fixture
        .insert(second_admin, "test-second-admin", "active", true)
        .await;
    // Two actors, so that the account locks do not serialize the calls.
    let acting = fixture.session(ADMIN).await;
    let other_acting = fixture.session(second_admin).await;
    let other = fixture.database.store().await;
    other.ping().await.expect("warm up");
    let taken = GroupRejection::NameTaken;
    let gone = GroupRejection::UnknownGroup;

    for round in 0..20 {
        let label = |what: &str| format!("test-{what}-{round}");
        let first = fixture.group(&acting, &label("first")).await;
        let second = fixture.group(&acting, &label("second")).await;
        let store = &fixture.store;

        let wanted = name(&label("wanted"));
        let (one, two) = tokio::join!(
            store.rename_group(&acting, first, &wanted),
            other.rename_group(&other_acting, second, &wanted),
        );
        let lost = [one.expect("one").err(), two.expect("two").err()];
        let lost: Vec<_> = lost.into_iter().flatten().collect();
        assert_eq!(lost, [taken], "rename against rename, round {round}");

        let claimed = name(&label("claimed"));
        let (one, two) = tokio::join!(
            store.create_group(&acting, &claimed),
            other.rename_group(&other_acting, first, &claimed),
        );
        let lost = [one.expect("create").err(), two.expect("rename").err()];
        let lost: Vec<_> = lost.into_iter().flatten().collect();
        assert_eq!(lost, [taken], "create against rename, round {round}");

        // The rename frees the name that the create wants.
        let freed = fixture.group(&acting, &label("freed")).await;
        let (old, new) = (name(&label("freed")), name(&label("moved")));
        let (one, two) = tokio::join!(
            store.create_group(&acting, &old),
            other.rename_group(&other_acting, freed, &new),
        );
        assert!(matches!(two, Ok(Ok((_, true)))), "round {round}");
        let created = one.expect("create of a freed name");
        assert!(created.is_ok() || created == Err(taken), "round {round}");

        let doomed = fixture.group(&acting, &label("doomed")).await;
        let held = name(&label("doomed"));
        let (one, two) = tokio::join!(
            store.create_group(&acting, &held),
            other.delete_group(&other_acting, doomed),
        );
        assert_eq!(two, Ok(Ok(())), "round {round}");
        let created = one.expect("create of a taken name");
        assert!(created.is_ok() || created == Err(taken), "round {round}");

        let both = fixture.group(&acting, &label("both")).await;
        let after = name(&label("after"));
        let (one, two) = tokio::join!(
            store.rename_group(&acting, both, &after),
            other.delete_group(&other_acting, both),
        );
        assert_eq!(two, Ok(Ok(())), "round {round}");
        let renamed = one.expect("rename against delete");
        let last = if renamed.is_ok() {
            label("after")
        } else {
            assert_eq!(renamed, Err(gone), "round {round}");
            label("both")
        };
        let found = kept_names(&mut fixture.raw).await;
        assert!(found.contains(&kept(both, &last)), "round {round}");

        let twice = fixture.group(&acting, &label("twice")).await;
        let (one, two) = tokio::join!(
            store.delete_group(&acting, twice),
            other.delete_group(&other_acting, twice),
        );
        let lost = [one.expect("one").err(), two.expect("two").err()];
        let lost: Vec<_> = lost.into_iter().flatten().collect();
        assert_eq!(lost, [gone], "delete against delete, round {round}");
        let found = kept_names(&mut fixture.raw).await;
        assert_eq!(found.iter().filter(|row| row.1 == twice).count(), 1);
    }
    drop(other);
    fixture.drop_database().await;
}
