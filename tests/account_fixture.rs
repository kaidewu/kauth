mod common;

use std::time::Duration;

use common::{ActorAuditRow, TestDatabase, account_audit_rows, count, execute};
use kauth::domain::{
    Account, AccountRejection, AccountStatus, ActiveSession, EnrollmentCode, EnrollmentRejection,
    GroupName, Username,
};
use kauth::storage::{BootstrapOutcome, DependencyError, PostgresStore, ReissueOutcome};
use sqlx::{Connection, PgConnection};
use uuid::Uuid;

const ADMIN: Uuid = Uuid::from_u128(1);

fn name(raw: &str) -> Username {
    Username::parse(raw).expect("synthetic username")
}

async fn insert(raw: &mut PgConnection, id: Uuid, username: &str, status: &str, activated: bool) {
    sqlx::query(
        "INSERT INTO accounts (id, username, status, is_administrator, activated_at) \
         VALUES ($1, $2, $3, $2 = 'test-admin', CASE WHEN $4 THEN now() END)",
    )
    .bind(id)
    .bind(username)
    .bind(status)
    .bind(activated)
    .execute(raw)
    .await
    .expect("insert account");
}

async fn migrated() -> (TestDatabase, PostgresStore, PgConnection) {
    let database = TestDatabase::create().await;
    let store = database.store().await;
    store.migrate().await.expect("migrate");
    let raw = database.raw().await;
    (database, store, raw)
}

async fn with_admin() -> (TestDatabase, PostgresStore, PgConnection) {
    let (database, store, mut raw) = migrated().await;
    insert(&mut raw, ADMIN, "test-admin", "active", true).await;
    (database, store, raw)
}

async fn create(store: &PostgresStore, username: &str) -> (Account, EnrollmentCode) {
    store
        .create_account(ADMIN, &name(username))
        .await
        .expect("create")
        .expect("accepted")
}

fn row(operation: &str, target: Option<Uuid>, reason: Option<&str>) -> ActorAuditRow {
    (
        operation.to_owned(),
        if reason.is_some() {
            "denied"
        } else {
            "success"
        }
        .to_owned(),
        "account".to_owned(),
        Some(ADMIN),
        target,
        reason.map(str::to_owned),
    )
}

async fn codes(raw: &mut PgConnection) -> Vec<String> {
    sqlx::query_scalar("SELECT c::text FROM enrollment_codes c ORDER BY account_id")
        .fetch_all(raw)
        .await
        .expect("codes")
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn creates_a_pending_non_administrator_and_lists_it() {
    let (database, store, mut raw) = with_admin().await;
    let (account, code) = create(&store, "test-member").await;
    assert_eq!(account.status, AccountStatus::Pending);
    assert!(!account.is_administrator);

    let listed = store.accounts().await.expect("list");
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].id, ADMIN, "ordered by username");
    assert_eq!(listed[1], account);

    let verified = store.verify_code(&account.username, &code).await;
    assert!(verified.expect("verify").is_ok());
    assert_eq!(count(&mut raw, "enrollment_codes").await, 1);
    drop((store, raw));
    database.drop_database().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn concurrent_creates_of_one_name_make_one_account() {
    let (database, store, mut raw) = with_admin().await;
    let other = database.store().await;
    other.ping().await.expect("warm up");
    let username = name("test-member");
    let (first, second) = tokio::join!(
        store.create_account(ADMIN, &username),
        other.create_account(ADMIN, &username),
    );
    let outcomes = [first.expect("first"), second.expect("second")];
    assert_eq!(outcomes.iter().filter(|o| o.is_ok()).count(), 1);
    assert!(
        outcomes
            .iter()
            .any(|o| matches!(o, Err(AccountRejection::UsernameTaken)))
    );
    assert_eq!(count(&mut raw, "accounts").await, 2);
    assert_eq!(count(&mut raw, "enrollment_codes").await, 1);
    drop((store, other, raw));
    database.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn every_outcome_is_audited_with_the_administrator_as_actor() {
    let (database, store, mut raw) = with_admin().await;
    let (account, old) = create(&store, "test-member").await;
    let taken = store.create_account(ADMIN, &account.username).await;
    assert!(matches!(taken, Ok(Err(AccountRejection::UsernameTaken))));
    let own = store.create_account(ADMIN, &name("test-admin")).await;
    assert!(matches!(own, Ok(Err(AccountRejection::UsernameTaken))));

    let acting = session(&mut raw, &store, ADMIN, [9; 32]).await;
    let reissued = store.reissue_activation_code(&acting, account.id).await;
    let (same, new) = reissued.expect("reissue").expect("accepted");
    assert_eq!(same, account);
    let stale = store.verify_code(&account.username, &old).await;
    assert_eq!(stale, Ok(Err(EnrollmentRejection::WrongCode)));
    let fresh = store.verify_code(&account.username, &new).await;
    assert!(fresh.expect("verify").is_ok());

    let active = store.reissue_activation_code(&acting, ADMIN).await;
    assert!(matches!(active, Ok(Err(AccountRejection::NotPending))));
    let unknown = store.reissue_activation_code(&acting, Uuid::new_v4()).await;
    assert!(matches!(unknown, Ok(Err(AccountRejection::UnknownAccount))));

    let target = Some(account.id);
    let expected = vec![
        row("account_create", target, None),
        row("enrollment_code_issue", target, None),
        row("account_create", target, Some("username_taken")),
        row("account_create", Some(ADMIN), Some("username_taken")),
        row("enrollment_code_issue", target, None),
        row("enrollment_code_issue", Some(ADMIN), Some("not_pending")),
        row("enrollment_code_issue", None, Some("unknown_account")),
    ];
    assert_eq!(account_audit_rows(&mut raw).await, expected);
    drop((store, raw));
    database.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn reissue_covers_recovery_and_refuses_active_disabled_and_unknown() {
    let (database, store, mut raw) = with_admin().await;
    let (active, _) = create(&store, "test-active").await;
    let (disabled, _) = create(&store, "test-disabled").await;
    let (recovering, old) = create(&store, "test-recovering").await;
    sqlx::query(
        "UPDATE accounts SET activated_at = now(), status = CASE id \
         WHEN $1 THEN 'active' WHEN $2 THEN 'disabled' ELSE 'pending' END \
         WHERE id IN ($1, $2, $3)",
    )
    .bind(active.id)
    .bind(disabled.id)
    .bind(recovering.id)
    .execute(&mut raw)
    .await
    .expect("activate");
    let before = codes(&mut raw).await;
    assert_eq!(before.len(), 3);
    let acting = session(&mut raw, &store, ADMIN, [9; 32]).await;

    for (target, expected) in [
        (active.id, AccountRejection::NotPending),
        (disabled.id, AccountRejection::NotPending),
        (Uuid::new_v4(), AccountRejection::UnknownAccount),
    ] {
        let outcome = store.reissue_activation_code(&acting, target).await;
        assert_eq!(outcome.expect("reissue").err(), Some(expected));
    }
    assert_eq!(codes(&mut raw).await, before);

    let reissued = store.reissue_activation_code(&acting, recovering.id).await;
    let (_, new) = reissued.expect("reissue").expect("accepted");
    let purpose: String =
        sqlx::query_scalar("SELECT purpose FROM enrollment_codes WHERE account_id = $1")
            .bind(recovering.id)
            .fetch_one(&mut raw)
            .await
            .expect("purpose");
    assert_eq!(purpose, "recovery");
    let stale = store.verify_code(&recovering.username, &old).await;
    assert_eq!(stale, Ok(Err(EnrollmentRejection::WrongCode)));
    let fresh = store.verify_code(&recovering.username, &new).await;
    assert!(fresh.expect("verify").is_ok());
    drop((store, raw));
    database.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_failed_audit_insert_creates_nothing_and_keeps_the_old_code() {
    let (database, store, mut raw) = with_admin().await;
    let (account, old) = create(&store, "test-member").await;
    let rows = account_audit_rows(&mut raw).await;
    let acting = session(&mut raw, &store, ADMIN, [9; 32]).await;
    execute(
        &mut raw,
        "ALTER TABLE audit_events ADD CONSTRAINT no_issue \
         CHECK (operation <> 'enrollment_code_issue') NOT VALID",
    )
    .await;

    let created = store.create_account(ADMIN, &name("test-other")).await;
    assert_eq!(created.err(), Some(DependencyError::Other));
    let reissued = store.reissue_activation_code(&acting, account.id).await;
    assert_eq!(reissued.err(), Some(DependencyError::Other));

    assert_eq!(count(&mut raw, "accounts").await, 2);
    assert_eq!(account_audit_rows(&mut raw).await, rows);
    let kept = store.verify_code(&account.username, &old).await;
    assert!(kept.expect("verify").is_ok());
    drop((store, raw));
    database.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn account_create_migration_keeps_existing_audit_rows() {
    let database = TestDatabase::create().await;
    let mut raw = database.raw().await;
    let migrator = sqlx::migrate!();
    migrator.run_to(3, &mut raw).await.expect("migrate to 3");
    execute(
        &mut raw,
        "INSERT INTO audit_events (operation, outcome, actor_kind) \
         VALUES ('session_end', 'success', 'operator')",
    )
    .await;
    let existing = "SELECT (to_jsonb(e) - 'passkey_id' - 'session_id' - 'group_id' \
         - 'application_id')::text FROM audit_events e";
    let before: String = sqlx::query_scalar(existing)
        .fetch_one(&mut raw)
        .await
        .expect("row");
    database.store().await.migrate().await.expect("migrate");
    let after: String = sqlx::query_scalar(existing)
        .fetch_one(&mut raw)
        .await
        .expect("row");
    assert_eq!(after, before);
    execute(
        &mut raw,
        "INSERT INTO audit_events (operation, outcome, actor_kind) \
         VALUES ('account_create', 'success', 'operator')",
    )
    .await;
    drop(raw);
    database.drop_database().await;
}

/// Holds the lower id, waits for `call` to block on it, then requires the higher id to be free.
async fn waits_without_holding_the_higher_id<T: Send + 'static>(
    database: &TestDatabase,
    lower: Uuid,
    higher: Uuid,
    call: impl Future<Output = T> + Send + 'static,
) -> T {
    const LOCK: &str = "SELECT id FROM accounts WHERE id = $1 FOR UPDATE";
    let mut holder = database.raw().await;
    let mut held = holder.begin().await.expect("begin");
    sqlx::query(LOCK)
        .bind(lower)
        .execute(&mut *held)
        .await
        .expect("hold the lower id");
    let call = tokio::spawn(call);

    let mut probe = database.raw().await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let waiting: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity \
                 WHERE datname = current_database() AND wait_event_type = 'Lock'",
            )
            .fetch_one(&mut probe)
            .await
            .expect("activity");
            if waiting > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the call waits for the lower id");
    sqlx::query(sqlx::AssertSqlSafe(format!("{LOCK} NOWAIT")))
        .bind(higher)
        .execute(&mut probe)
        .await
        .expect("the higher id is free");

    held.commit().await.expect("release");
    call.await.expect("join")
}

async fn session(
    raw: &mut PgConnection,
    store: &PostgresStore,
    account_id: Uuid,
    token_hash: [u8; 32],
) -> ActiveSession {
    sqlx::query("INSERT INTO sso_sessions (account_id, token_hash) VALUES ($1, $2)")
        .bind(account_id)
        .bind(token_hash.as_slice())
        .execute(raw)
        .await
        .expect("session");
    let used = store.use_session(&token_hash).await.expect("use");
    used.expect("live session")
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn account_mutations_lock_in_id_order() {
    let (low, high) = (ADMIN, Uuid::from_u128(2));
    for (actor, target) in [(low, high), (high, low)] {
        let (database, store, mut raw) = migrated().await;
        // Higher id first, so that physical order does not match id order.
        for id in [high, low] {
            let (username, status) = if id == actor {
                ("test-admin", "active")
            } else {
                ("test-member", "pending")
            };
            insert(&mut raw, id, username, status, id == actor).await;
        }

        let other = store.clone();
        let created = waits_without_holding_the_higher_id(&database, low, high, async move {
            other.create_account(actor, &name("test-member")).await
        })
        .await;
        assert!(matches!(created, Ok(Err(AccountRejection::UsernameTaken))));

        let other = store.clone();
        let acting = session(&mut raw, &store, actor, [4; 32]).await;
        let reissued = waits_without_holding_the_higher_id(&database, low, high, async move {
            other.reissue_activation_code(&acting, target).await
        })
        .await;
        assert!(matches!(reissued, Ok(Ok(_))), "{reissued:?}");

        let other = store.clone();
        let renamed = waits_without_holding_the_higher_id(&database, low, high, async move {
            other
                .rename_account(actor, target, &name("test-renamed"))
                .await
        })
        .await;
        assert!(matches!(renamed, Ok(Ok(_))), "{renamed:?}");

        let acting = session(&mut raw, &store, actor, [1; 32]).await;
        let revoked = session(&mut raw, &store, actor, [2; 32]).await.id;
        sqlx::query("UPDATE sso_sessions SET account_id = $1 WHERE id = $2")
            .bind(target)
            .bind(revoked)
            .execute(&mut raw)
            .await
            .expect("move to the pending target");
        let other = store.clone();
        let ended = waits_without_holding_the_higher_id(&database, low, high, async move {
            other.revoke_session(&acting, target, revoked).await
        })
        .await;
        assert!(matches!(ended, Ok(Ok(()))), "{ended:?}");

        sqlx::query("UPDATE accounts SET status = 'active', activated_at = now() WHERE id = $1")
            .bind(target)
            .execute(&mut raw)
            .await
            .expect("activate the target");
        let acting = session(&mut raw, &store, actor, [3; 32]).await;
        let other = store.clone();
        let recovered = waits_without_holding_the_higher_id(&database, low, high, async move {
            other.recover_account(&acting, target).await
        })
        .await;
        assert!(matches!(recovered, Ok(Ok(_))), "{recovered:?}");

        let acting = session(&mut raw, &store, actor, [5; 32]).await;
        let group = GroupName::parse("test-group").expect("synthetic group name");
        let group = store.create_group(&acting, &group).await;
        let group = group.expect("create group").expect("accepted").id;
        let other = store.clone();
        let added = waits_without_holding_the_higher_id(&database, low, high, async move {
            other.add_group_member(&acting, group, target).await
        })
        .await;
        assert_eq!(added, Ok(Ok(true)));

        let acting = session(&mut raw, &store, actor, [6; 32]).await;
        let other = store.clone();
        let removed = waits_without_holding_the_higher_id(&database, low, high, async move {
            other.remove_group_member(&acting, group, target).await
        })
        .await;
        assert_eq!(removed, Ok(Ok(true)));

        let other = store.clone();
        let disabled = waits_without_holding_the_higher_id(&database, low, high, async move {
            other.disable_account(actor, target).await
        })
        .await;
        assert!(matches!(disabled, Ok(Ok(_))), "{disabled:?}");
        drop((store, raw));
        database.drop_database().await;
    }
}

async fn texts(raw: &mut PgConnection, sql: &'static str) -> Vec<String> {
    sqlx::query_scalar(sql).fetch_all(raw).await.expect("rows")
}

const ACCOUNTS: &str = "SELECT a::text FROM accounts a ORDER BY id";
const SESSIONS: &str = "SELECT s::text FROM sso_sessions s ORDER BY id";
const PASSKEYS: &str = "SELECT p::text FROM passkeys p ORDER BY id";
const AUDITS: &str = "SELECT (to_jsonb(e) - 'passkey_id' - 'session_id' - 'group_id' \
     - 'application_id')::text FROM audit_events e ORDER BY id";

/// One passkey row and one live session row for the account.
async fn credentials(raw: &mut PgConnection, id: Uuid) {
    sqlx::query(
        "INSERT INTO passkeys (account_id, credential_id, credential) \
         VALUES ($1, uuid_send($1), '{}')",
    )
    .bind(id)
    .execute(&mut *raw)
    .await
    .expect("passkey");
    sqlx::query(
        "INSERT INTO sso_sessions (account_id, token_hash) \
         VALUES ($1, sha256(uuid_send($1)))",
    )
    .bind(id)
    .execute(raw)
    .await
    .expect("session");
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn rename_keeps_identity_in_every_status() {
    let (database, store, mut raw) = with_admin().await;
    let second = Uuid::from_u128(2);
    insert(&mut raw, second, "test-pending", "pending", false).await;
    insert(&mut raw, Uuid::from_u128(3), "test-active", "active", true).await;
    insert(
        &mut raw,
        Uuid::from_u128(4),
        "test-disabled",
        "disabled",
        true,
    )
    .await;
    for before in store.accounts().await.expect("list") {
        credentials(&mut raw, before.id).await;
        let passkeys = texts(&mut raw, PASSKEYS).await;
        let sessions = texts(&mut raw, SESSIONS).await;
        let new = name(&format!("{}-renamed", before.username.as_str()));
        let renamed = store.rename_account(ADMIN, before.id, &new).await;
        let expected = Account {
            username: new.clone(),
            ..before.clone()
        };
        assert_eq!(renamed.expect("rename"), Ok(expected.clone()));
        assert!(store.accounts().await.expect("list").contains(&expected));
        assert_eq!(texts(&mut raw, PASSKEYS).await, passkeys);
        assert_eq!(texts(&mut raw, SESSIONS).await, sessions);

        let audits = texts(&mut raw, AUDITS).await;
        let same = store.rename_account(ADMIN, before.id, &new).await;
        assert_eq!(same.expect("same name"), Ok(expected));
        assert_eq!(texts(&mut raw, AUDITS).await, audits);
    }
    let (reused, _) = create(&store, "test-pending").await;
    assert_ne!(reused.id, second);
    drop((store, raw));
    database.drop_database().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_taken_name_is_refused_even_when_create_races_rename() {
    let (database, store, mut raw) = with_admin().await;
    let (member, _) = create(&store, "test-member").await;
    let before = texts(&mut raw, ACCOUNTS).await;
    let taken = store
        .rename_account(ADMIN, member.id, &name("test-admin"))
        .await;
    assert_eq!(taken.expect("rename"), Err(AccountRejection::UsernameTaken));
    assert_eq!(texts(&mut raw, ACCOUNTS).await, before);

    let other = database.store().await;
    other.ping().await.expect("warm up");
    for round in 0..10 {
        let wanted = name(&format!("test-wanted-{round}"));
        let (created, renamed) = tokio::join!(
            store.create_account(ADMIN, &wanted),
            other.rename_account(ADMIN, member.id, &wanted),
        );
        let lost = [
            created.expect("no error").err(),
            renamed.expect("no error").err(),
        ];
        let lost: Vec<_> = lost.into_iter().flatten().collect();
        assert_eq!(lost, [AccountRejection::UsernameTaken], "round {round}");
    }
    drop((store, other, raw));
    database.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn create_and_rename_wait_for_the_claim_lock_before_any_row() {
    let (database, store, raw) = with_admin().await;
    let mut holder = database.raw().await;
    let mut held = holder.begin().await.expect("begin");
    sqlx::query("SELECT pg_advisory_xact_lock(5001)")
        .execute(&mut *held)
        .await
        .expect("hold the claim lock");
    let (first, second) = (store.clone(), store.clone());
    let created = tokio::spawn(async move { first.create_account(ADMIN, &name("test-new")).await });
    let renamed = tokio::spawn(async move {
        second
            .rename_account(ADMIN, ADMIN, &name("test-renamed"))
            .await
    });

    let mut probe = database.raw().await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let waiting: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND NOT granted \
                 AND database = (SELECT oid FROM pg_database WHERE datname = current_database())",
            )
            .fetch_one(&mut probe)
            .await
            .expect("locks");
            if waiting == 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("both calls wait for the claim lock");
    sqlx::query("SELECT id FROM accounts FOR UPDATE NOWAIT")
        .execute(&mut probe)
        .await
        .expect("no account row is locked yet");

    held.commit().await.expect("release");
    assert!(matches!(created.await.expect("join"), Ok(Ok(_))));
    assert!(matches!(renamed.await.expect("join"), Ok(Ok(_))));
    drop((store, raw));
    database.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn rename_and_disable_audit_every_outcome_without_usernames() {
    let (database, store, mut raw) = with_admin().await;
    let member = Uuid::from_u128(2);
    insert(&mut raw, member, "test-member", "active", true).await;
    let unknown = Uuid::new_v4();
    let new = name("test-renamed");
    for (target, username) in [
        (member, &new),
        (member, &new),
        (member, &name("test-admin")),
        (unknown, &new),
    ] {
        let outcome = store.rename_account(ADMIN, target, username).await;
        outcome.expect("rename").ok();
    }
    for target in [member, member, ADMIN, unknown] {
        let outcome = store.disable_account(ADMIN, target).await;
        outcome.expect("disable").ok();
    }
    let expected = vec![
        row("account_rename", Some(member), None),
        row("account_rename", Some(member), Some("username_taken")),
        row("account_rename", None, Some("unknown_account")),
        row("account_disable", Some(member), None),
        row("account_disable", Some(ADMIN), Some("self_disable")),
        row("account_disable", None, Some("unknown_account")),
    ];
    assert_eq!(account_audit_rows(&mut raw).await, expected);
    let audits = texts(&mut raw, AUDITS).await.concat();
    for username in ["test-admin", "test-member", "test-renamed"] {
        assert!(!audits.contains(username), "{username}");
    }
    let kept: bool =
        sqlx::query_scalar("SELECT activated_at IS NOT NULL FROM accounts WHERE id = $1")
            .bind(member)
            .fetch_one(&mut raw)
            .await
            .expect("activated_at");
    assert!(kept);
    drop((store, raw));
    database.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_failed_audit_insert_keeps_name_status_and_sessions() {
    let (database, store, mut raw) = with_admin().await;
    let member = Uuid::from_u128(2);
    insert(&mut raw, member, "test-member", "active", true).await;
    credentials(&mut raw, member).await;
    let accounts = texts(&mut raw, ACCOUNTS).await;
    let sessions = texts(&mut raw, SESSIONS).await;
    execute(
        &mut raw,
        "ALTER TABLE audit_events ADD CONSTRAINT no_change \
         CHECK (operation NOT IN ('account_rename', 'account_disable')) NOT VALID",
    )
    .await;
    let renamed = store
        .rename_account(ADMIN, member, &name("test-renamed"))
        .await;
    assert_eq!(renamed.err(), Some(DependencyError::Other));
    let disabled = store.disable_account(ADMIN, member).await;
    assert_eq!(disabled.err(), Some(DependencyError::Other));
    assert_eq!(texts(&mut raw, ACCOUNTS).await, accounts);
    assert_eq!(texts(&mut raw, SESSIONS).await, sessions);
    drop((store, raw));
    database.drop_database().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn administrators_disabling_each_other_leave_one_active() {
    let (database, store, mut raw) = with_admin().await;
    let second = Uuid::from_u128(2);
    insert(&mut raw, second, "test-second", "active", true).await;
    execute(&mut raw, "UPDATE accounts SET is_administrator = true").await;
    let own = store.disable_account(ADMIN, ADMIN).await;
    assert_eq!(own.expect("disable"), Err(AccountRejection::SelfDisable));
    let other = database.store().await;
    other.ping().await.expect("warm up");
    for round in 1..=10 {
        execute(&mut raw, "UPDATE accounts SET status = 'active'").await;
        let (first, last) = tokio::join!(
            store.disable_account(ADMIN, second),
            other.disable_account(second, ADMIN),
        );
        let outcomes = [first.expect("first"), last.expect("second")];
        let refused: Vec<_> = outcomes.into_iter().filter_map(Result::err).collect();
        assert_eq!(refused, [AccountRejection::ActorNotAdministrator]);
        let active: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM accounts WHERE status = 'active' AND is_administrator",
        )
        .fetch_one(&mut raw)
        .await
        .expect("active");
        assert_eq!(active, 1);
        let succeeded: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM audit_events \
             WHERE operation = 'account_disable' AND outcome = 'success'",
        )
        .fetch_one(&mut raw)
        .await
        .expect("audits");
        assert_eq!(succeeded, round);
    }
    drop((store, other, raw));
    database.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn an_actor_that_is_not_an_active_administrator_changes_nothing() {
    let (database, store, mut raw) = with_admin().await;
    let (member, _) = create(&store, "test-member").await;
    let acting = session(&mut raw, &store, ADMIN, [9; 32]).await;
    for demotion in [
        "UPDATE accounts SET status = 'disabled' WHERE is_administrator",
        "UPDATE accounts SET status = 'active', is_administrator = false WHERE username = 'test-admin'",
    ] {
        execute(&mut raw, demotion).await;
        let accounts = texts(&mut raw, ACCOUNTS).await;
        let audits = texts(&mut raw, AUDITS).await;
        let codes_before = codes(&mut raw).await;
        let refused = AccountRejection::ActorNotAdministrator;
        for actor in [ADMIN, Uuid::new_v4()] {
            for username in ["test-other", "test-member"] {
                let created = store.create_account(actor, &name(username)).await;
                assert_eq!(created.expect("create").err(), Some(refused));
            }
            for target in [member.id, actor, Uuid::new_v4()] {
                let mut acting = acting.clone();
                acting.account_id = actor;
                let reissued = store.reissue_activation_code(&acting, target).await;
                assert_eq!(reissued.expect("reissue").err(), Some(refused));
                let renamed = store.rename_account(actor, target, &name("test-x")).await;
                assert_eq!(renamed.expect("rename"), Err(refused));
                let disabled = store.disable_account(actor, target).await;
                assert_eq!(disabled.expect("disable"), Err(refused));
            }
        }
        assert_eq!(texts(&mut raw, ACCOUNTS).await, accounts);
        assert_eq!(texts(&mut raw, AUDITS).await, audits);
        assert_eq!(codes(&mut raw).await, codes_before);
    }
    drop((store, raw));
    database.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn the_operator_reissues_without_an_actor_account() {
    let (database, store, raw) = migrated().await;
    let outcome = store.bootstrap_administrator(&name("test-admin")).await;
    assert!(matches!(outcome, Ok(BootstrapOutcome::Created(_))));
    let outcome = store.reissue_administrator_code().await;
    assert!(matches!(outcome, Ok(ReissueOutcome::Issued(_))));
    drop((store, raw));
    database.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn disable_migration_keeps_existing_accounts_and_audit_rows() {
    let database = TestDatabase::create().await;
    let mut raw = database.raw().await;
    let migrator = sqlx::migrate!();
    migrator.run_to(4, &mut raw).await.expect("migrate to 4");
    insert(&mut raw, ADMIN, "test-admin", "active", true).await;
    execute(
        &mut raw,
        "INSERT INTO audit_events (operation, outcome, actor_kind) \
         SELECT operation, 'success', 'operator' FROM unnest(ARRAY[\
         'administrator_bootstrap', 'enrollment_code_issue', 'enrollment_code_verify', \
         'enrollment_complete', 'sign_in', 'session_end', 'account_create']) AS operation",
    )
    .await;
    let accounts = texts(&mut raw, ACCOUNTS).await;
    let audits = texts(&mut raw, AUDITS).await;
    database.store().await.migrate().await.expect("migrate");
    assert_eq!(texts(&mut raw, ACCOUNTS).await, accounts);
    assert_eq!(texts(&mut raw, AUDITS).await, audits);
    execute(
        &mut raw,
        "INSERT INTO audit_events (operation, outcome, actor_kind) VALUES \
         ('account_rename', 'success', 'operator'), ('account_disable', 'success', 'operator')",
    )
    .await;
    execute(&mut raw, "UPDATE accounts SET status = 'disabled'").await;
    for bogus in [
        "INSERT INTO audit_events (operation, outcome, actor_kind) \
         VALUES ('account_delete', 'success', 'operator')",
        "UPDATE accounts SET status = 'deleted'",
    ] {
        assert!(sqlx::raw_sql(bogus).execute(&mut raw).await.is_err());
    }
    drop(raw);
    database.drop_database().await;
}
