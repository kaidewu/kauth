mod common;

use common::{AccessAuditRow, TestDatabase, access_audit_rows, execute, wait_for_lock_wait};
use kauth::domain::{
    AccessDenial, AccountRejection, ActiveSession, ApplicationName, ApplicationRejection,
    BrowserToken, Callbacks, GroupName, SESSION_ABSOLUTE_SECS, SESSION_IDLE_SECS, TokenPurpose,
};
use kauth::storage::{DependencyError, PostgresStore, decide_access};
use sqlx::{Connection, PgConnection};
use uuid::Uuid;

const ADMIN: Uuid = Uuid::from_u128(1);
const MEMBER: Uuid = Uuid::from_u128(2);
const OTHER: Uuid = Uuid::from_u128(3);

const ALLOWED: Result<(), AccessDenial> = Ok(());
const NO_GROUP: Result<(), AccessDenial> = Err(AccessDenial::NoAllowedGroup);
const NOT_ACTIVE: Result<(), AccessDenial> = Err(AccessDenial::AccountNotActive);

struct Fixture {
    database: TestDatabase,
    store: PostgresStore,
    raw: PgConnection,
}

/// Commits, so that the locks are held for the whole decision and the audit row stays.
async fn decide(
    conn: &mut PgConnection,
    account: Uuid,
    application: Uuid,
) -> Result<Result<Vec<GroupName>, AccessDenial>, DependencyError> {
    let mut tx = conn.begin().await.expect("begin");
    let decision = decide_access(&mut tx, account, application).await;
    tx.commit().await.expect("commit");
    decision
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
        for (id, username, administrator) in [
            (ADMIN, "test-admin", true),
            (MEMBER, "test-member", false),
            (OTHER, "test-other", false),
        ] {
            sqlx::query(
                "INSERT INTO accounts (id, username, status, is_administrator, activated_at) \
                 VALUES ($1, $2, 'active', $3, now())",
            )
            .bind(id)
            .bind(username)
            .bind(administrator)
            .execute(&mut fixture.raw)
            .await
            .expect("insert account");
        }
        fixture
    }

    async fn session(&mut self) -> ActiveSession {
        let token = BrowserToken::generate()
            .expect("token")
            .hash(TokenPurpose::Session);
        sqlx::query("INSERT INTO sso_sessions (account_id, token_hash) VALUES ($1, $2)")
            .bind(ADMIN)
            .bind(token.as_slice())
            .execute(&mut self.raw)
            .await
            .expect("session");
        let used = self.store.use_session(&token).await.expect("use");
        used.expect("live session")
    }

    async fn group(&self, actor: &ActiveSession, raw: &str, members: &[Uuid]) -> Uuid {
        let name = GroupName::parse(raw).expect("synthetic group name");
        let created = self.store.create_group(actor, &name).await;
        let group = created.expect("create").expect("accepted").id;
        for member in members {
            let added = self.store.add_group_member(actor, group, *member).await;
            assert_eq!(added, Ok(Ok(true)));
        }
        group
    }

    async fn application(&self, actor: &ActiveSession, raw: &str, groups: &[Uuid]) -> Uuid {
        let name = ApplicationName::parse(raw).expect("synthetic application name");
        let callbacks =
            Callbacks::parse(&["https://app-one.kauth.test/cb"]).expect("synthetic callbacks");
        let registered = self
            .store
            .register_application(actor, &name, &callbacks, &Default::default(), &[7; 32])
            .await;
        let application = registered.expect("register").expect("accepted").id;
        for group in groups {
            let added = self
                .store
                .add_application_group(actor, application, *group)
                .await;
            assert_eq!(added, Ok(Ok(true)));
        }
        application
    }

    async fn decide(&mut self, account: Uuid, application: Uuid) -> Result<(), AccessDenial> {
        decide(&mut self.raw, account, application)
            .await
            .expect("decision")
            .map(drop)
    }

    async fn drop_database(self) {
        drop((self.store, self.raw));
        self.database.drop_database().await;
    }
}

fn change(
    operation: &str,
    application: Option<Uuid>,
    group: Option<Uuid>,
    reason: Option<&str>,
) -> AccessAuditRow {
    let outcome = if reason.is_some() {
        "denied"
    } else {
        "success"
    };
    (
        operation.to_owned(),
        outcome.to_owned(),
        "account".to_owned(),
        Some(ADMIN),
        None,
        application,
        group,
        reason.map(str::to_owned),
    )
}

fn access(account: Uuid, application: Uuid, denial: Option<&str>) -> AccessAuditRow {
    let outcome = if denial.is_some() {
        "denied"
    } else {
        "success"
    };
    (
        "application_access".to_owned(),
        outcome.to_owned(),
        "account".to_owned(),
        Some(account),
        Some(account),
        Some(application),
        None,
        denial.map(str::to_owned),
    )
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn only_a_member_of_a_group_allowed_on_this_application_enters() {
    let mut fixture = Fixture::new().await;
    let acting = fixture.session().await;
    // OTHER keeps the allowed group non-empty, so MEMBER's denial needs the account filter.
    let allowed = fixture.group(&acting, "test-allowed", &[OTHER]).await;
    let elsewhere = fixture.group(&acting, "test-elsewhere", &[MEMBER]).await;
    let empty = fixture.application(&acting, "test-empty", &[]).await;
    let wiki = fixture.application(&acting, "test-wiki", &[allowed]).await;
    let photos = fixture
        .application(&acting, "test-photos", &[elsewhere])
        .await;

    assert_eq!(fixture.decide(MEMBER, empty).await, NO_GROUP);
    assert_eq!(fixture.decide(MEMBER, wiki).await, NO_GROUP);
    assert_eq!(fixture.decide(OTHER, wiki).await, ALLOWED);
    assert_eq!(fixture.decide(MEMBER, photos).await, ALLOWED);
    for application in [empty, wiki, photos] {
        assert_eq!(fixture.decide(ADMIN, application).await, NO_GROUP);
    }
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn removing_the_last_match_denies_the_next_decision() {
    let mut fixture = Fixture::new().await;
    let acting = fixture.session().await;
    let first = fixture.group(&acting, "test-first", &[MEMBER]).await;
    let second = fixture.group(&acting, "test-second", &[MEMBER]).await;
    let wiki = fixture
        .application(&acting, "test-wiki", &[first, second])
        .await;
    let photos = fixture.application(&acting, "test-photos", &[second]).await;
    let remover = fixture.database.store().await;
    for _ in 0..3 {
        assert_eq!(fixture.decide(MEMBER, wiki).await, ALLOWED);
    }

    // By assignment.
    let removed = remover.remove_application_group(&acting, wiki, first).await;
    assert_eq!(removed, Ok(Ok(true)));
    assert_eq!(fixture.decide(MEMBER, wiki).await, ALLOWED);
    let removed = remover
        .remove_application_group(&acting, wiki, second)
        .await;
    assert_eq!(removed, Ok(Ok(true)));
    assert_eq!(fixture.decide(MEMBER, wiki).await, NO_GROUP);
    assert_eq!(fixture.decide(MEMBER, photos).await, ALLOWED);

    // By membership.
    for group in [first, second] {
        let added = remover.add_application_group(&acting, wiki, group).await;
        assert_eq!(added, Ok(Ok(true)));
    }
    assert_eq!(fixture.decide(MEMBER, wiki).await, ALLOWED);
    let removed = remover.remove_group_member(&acting, first, MEMBER).await;
    assert_eq!(removed, Ok(Ok(true)));
    assert_eq!(fixture.decide(MEMBER, wiki).await, ALLOWED);
    let other = fixture.group(&acting, "test-third", &[MEMBER]).await;
    let added = remover.add_application_group(&acting, photos, other).await;
    assert_eq!(added, Ok(Ok(true)));
    let removed = remover.remove_group_member(&acting, second, MEMBER).await;
    assert_eq!(removed, Ok(Ok(true)));
    assert_eq!(fixture.decide(MEMBER, wiki).await, NO_GROUP);
    assert_eq!(fixture.decide(MEMBER, photos).await, ALLOWED);
    drop(remover);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn an_account_that_is_not_active_never_enters() {
    let mut fixture = Fixture::new().await;
    let acting = fixture.session().await;
    let group = fixture.group(&acting, "test-group", &[MEMBER, OTHER]).await;
    let wiki = fixture.application(&acting, "test-wiki", &[group]).await;
    assert_eq!(fixture.decide(MEMBER, wiki).await, ALLOWED);
    execute(
        &mut fixture.raw,
        "UPDATE accounts SET status = 'pending', activated_at = NULL \
         WHERE username = 'test-member'",
    )
    .await;
    assert_eq!(fixture.decide(MEMBER, wiki).await, NOT_ACTIVE);
    let disabled = fixture.store.disable_account(ADMIN, MEMBER).await;
    assert!(disabled.expect("disable").is_ok());
    assert_eq!(fixture.decide(MEMBER, wiki).await, NOT_ACTIVE);
    let recovered = fixture.store.recover_account(&acting, OTHER).await;
    assert!(recovered.expect("recover").is_ok());
    assert_eq!(fixture.decide(OTHER, wiki).await, NOT_ACTIVE);
    // Status is checked first.
    let bare = fixture.application(&acting, "test-bare", &[]).await;
    assert_eq!(fixture.decide(MEMBER, bare).await, NOT_ACTIVE);
    let rows = access_audit_rows(&mut fixture.raw).await;
    assert_eq!(rows.last(), Some(&access(MEMBER, bare, Some("not_active"))));
    fixture.drop_database().await;
}

/// Holds `lock` and runs `removal` in a raw transaction, then expects a decision to wait and deny.
async fn a_decision_waits_for(lock: &'static str, removal: &'static str) {
    let mut fixture = Fixture::new().await;
    let acting = fixture.session().await;
    let group = fixture.group(&acting, "test-group", &[MEMBER]).await;
    let wiki = fixture.application(&acting, "test-wiki", &[group]).await;
    let mut held = fixture.database.raw().await;
    let mut tx = held.begin().await.expect("begin");
    execute(&mut tx, lock).await;
    execute(&mut tx, removal).await;

    let mut decider = fixture.database.raw().await;
    let decision = tokio::spawn(async move { decide(&mut decider, MEMBER, wiki).await });
    wait_for_lock_wait(&mut fixture.raw).await;
    tx.commit().await.expect("commit");
    let decision = decision.await.expect("join");
    assert_eq!(decision.map(|decided| decided.map(drop)), Ok(NO_GROUP));
    drop(held);
    fixture.drop_database().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_decision_waits_for_a_membership_removal() {
    a_decision_waits_for(
        "SELECT 1 FROM accounts WHERE username = 'test-member' FOR UPDATE",
        "DELETE FROM group_members",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_decision_waits_for_an_assignment_removal() {
    a_decision_waits_for(
        "SELECT 1 FROM applications FOR UPDATE",
        "DELETE FROM application_groups",
    )
    .await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_decision_names_only_the_groups_that_let_the_account_in() {
    let mut fixture = Fixture::new().await;
    let acting = fixture.session().await;
    let mut allowed = Vec::new();
    for name in ["team_a", "team.a", "team-b", "team0"] {
        allowed.push(fixture.group(&acting, name, &[MEMBER]).await);
    }
    fixture.group(&acting, "only-person", &[MEMBER]).await;
    // With another member, so that a join without the account filter would name it.
    allowed.push(fixture.group(&acting, "only-application", &[OTHER]).await);
    let wiki = fixture.application(&acting, "test-wiki", &allowed).await;

    let decision = decide(&mut fixture.raw, MEMBER, wiki).await;
    let printed = format!("{decision:?}");
    for name in ["team", "only-"] {
        assert!(!printed.contains(name), "{printed}");
    }
    let names = decision.expect("decision").expect("allowed");
    let names: Vec<&str> = names.iter().map(GroupName::as_str).collect();
    assert_eq!(names, ["team-b", "team.a", "team0", "team_a"]);
    fixture.drop_database().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_removal_waits_for_a_decision_in_flight() {
    let mut fixture = Fixture::new().await;
    let acting = fixture.session().await;
    let group = fixture.group(&acting, "test-group", &[MEMBER]).await;
    let wiki = fixture.application(&acting, "test-wiki", &[group]).await;
    let mut decider = fixture.database.raw().await;

    for by_assignment in [true, false] {
        let mut tx = decider.begin().await.expect("begin");
        let decision = decide_access(&mut tx, MEMBER, wiki).await;
        assert!(matches!(decision, Ok(Ok(_))), "{decision:?}");
        let (store, actor) = (fixture.database.store().await, acting.clone());
        let removal = tokio::spawn(async move {
            if by_assignment {
                let removed = store.remove_application_group(&actor, wiki, group).await;
                removed == Ok(Ok(true))
            } else {
                store.remove_group_member(&actor, group, MEMBER).await == Ok(Ok(true))
            }
        });
        wait_for_lock_wait(&mut fixture.raw).await;
        tx.commit().await.expect("commit");
        assert!(removal.await.expect("join"));
        assert_eq!(fixture.decide(MEMBER, wiki).await, NO_GROUP);
        if by_assignment {
            let added = fixture.store.add_application_group(&acting, wiki, group);
            assert_eq!(added.await, Ok(Ok(true)));
        }
    }
    drop(decider);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn changes_and_decisions_write_exact_audit_rows() {
    let mut fixture = Fixture::new().await;
    let acting = fixture.session().await;
    let group = fixture.group(&acting, "test-group", &[MEMBER]).await;
    let wiki = fixture.application(&acting, "test-wiki", &[]).await;
    for changed in [true, false] {
        let added = fixture.store.add_application_group(&acting, wiki, group);
        assert_eq!(added.await, Ok(Ok(changed)));
    }
    let listed = fixture
        .store
        .application_groups(wiki)
        .await
        .expect("groups");
    let listed: Vec<Uuid> = listed.expect("known").iter().map(|g| g.id).collect();
    assert_eq!(listed, [group]);
    assert_eq!(fixture.decide(MEMBER, wiki).await, ALLOWED);
    assert_eq!(fixture.decide(ADMIN, wiki).await, NO_GROUP);
    for changed in [true, false] {
        let removed = fixture.store.remove_application_group(&acting, wiki, group);
        assert_eq!(removed.await, Ok(Ok(changed)));
    }
    let empty = fixture.store.application_groups(wiki).await;
    assert_eq!(empty, Ok(Some(Vec::new())));
    let unknown = Uuid::new_v4();
    assert_eq!(fixture.store.application_groups(unknown).await, Ok(None));

    let mut expected = vec![
        change("application_group_add", Some(wiki), Some(group), None),
        access(MEMBER, wiki, None),
        access(ADMIN, wiki, Some("no_allowed_group")),
        change("application_group_remove", Some(wiki), Some(group), None),
    ];
    let no_application = ApplicationRejection::UnknownApplication;
    let no_group = ApplicationRejection::UnknownGroup;
    for (application, target, rejection, reason) in [
        (unknown, group, no_application, "unknown_application"),
        (wiki, unknown, no_group, "unknown_group"),
        (unknown, unknown, no_application, "unknown_application"),
    ] {
        let store = &fixture.store;
        let added = store.add_application_group(&acting, application, target);
        assert_eq!(added.await, Ok(Err(rejection)));
        let removed = store.remove_application_group(&acting, application, target);
        assert_eq!(removed.await, Ok(Err(rejection)));
        for operation in ["application_group_add", "application_group_remove"] {
            expected.push(change(
                operation,
                (application == wiki).then_some(wiki),
                (target == group).then_some(group),
                Some(reason),
            ));
        }
    }
    let decision = decide(&mut fixture.raw, unknown, wiki).await;
    assert_eq!(decision, Err(DependencyError::Other));
    // The application is looked at before the status of the account, and leaves no event.
    let disabled = fixture.store.disable_account(ADMIN, OTHER).await;
    assert!(disabled.expect("disable").is_ok());
    for account in [MEMBER, OTHER] {
        let decision = decide(&mut fixture.raw, account, unknown).await;
        assert_eq!(decision, Ok(Err(AccessDenial::UnknownApplication)));
    }
    assert_eq!(access_audit_rows(&mut fixture.raw).await, expected);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn an_actor_that_lost_its_rights_or_session_changes_nothing() {
    let mut fixture = Fixture::new().await;
    let acting = fixture.session().await;
    let held = fixture.group(&acting, "test-held", &[]).await;
    let free = fixture.group(&acting, "test-free", &[]).await;
    let wiki = fixture.application(&acting, "test-wiki", &[held]).await;
    let demoted = "UPDATE accounts SET is_administrator = false WHERE id = $1";
    let disabled = "UPDATE accounts SET status = 'disabled' WHERE id = $1";
    let ended = "UPDATE sso_sessions SET ended_at = clock_timestamp() WHERE id = $1";
    let idle = "UPDATE sso_sessions SET \
                last_used_at = clock_timestamp() - make_interval(secs => $2) WHERE id = $1";
    let old = "UPDATE sso_sessions SET \
               authenticated_at = clock_timestamp() - make_interval(secs => $2) WHERE id = $1";
    let mut expected = vec![change(
        "application_group_add",
        Some(wiki),
        Some(held),
        None,
    )];
    for (lapse, seconds, rejection) in [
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
        let acting = fixture.session().await;
        let by_account = rejection == AccountRejection::ActorNotAdministrator;
        let query = sqlx::query(lapse).bind(if by_account { ADMIN } else { acting.id });
        let query = if seconds > 0 {
            query.bind(f64::from(seconds))
        } else {
            query
        };
        query.execute(&mut fixture.raw).await.expect("lapse");

        let refused = Ok(Err(ApplicationRejection::Account(rejection)));
        let added = fixture.store.add_application_group(&acting, wiki, free);
        assert_eq!(added.await, refused);
        let removed = fixture.store.remove_application_group(&acting, wiki, held);
        assert_eq!(removed.await, refused);
        let reason = Some(rejection.as_str());
        expected.push(change(
            "application_group_add",
            Some(wiki),
            Some(free),
            reason,
        ));
        expected.push(change(
            "application_group_remove",
            Some(wiki),
            Some(held),
            reason,
        ));
        execute(
            &mut fixture.raw,
            "UPDATE accounts SET is_administrator = true, status = 'active' \
             WHERE username = 'test-admin'",
        )
        .await;
    }
    assert_eq!(access_audit_rows(&mut fixture.raw).await, expected);
    let listed = fixture
        .store
        .application_groups(wiki)
        .await
        .expect("groups");
    let listed: Vec<Uuid> = listed.expect("known").iter().map(|g| g.id).collect();
    assert_eq!(listed, [held]);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_failed_audit_insert_changes_and_allows_nothing() {
    let mut fixture = Fixture::new().await;
    let acting = fixture.session().await;
    let held = fixture.group(&acting, "test-held", &[MEMBER]).await;
    let free = fixture.group(&acting, "test-free", &[]).await;
    let wiki = fixture.application(&acting, "test-wiki", &[held]).await;
    execute(
        &mut fixture.raw,
        "ALTER TABLE audit_events ADD CONSTRAINT blocked CHECK (operation NOT IN \
         ('application_group_add', 'application_group_remove', 'application_access')) NOT VALID",
    )
    .await;
    let added = fixture.store.add_application_group(&acting, wiki, free);
    assert_eq!(added.await, Err(DependencyError::Other));
    let removed = fixture.store.remove_application_group(&acting, wiki, held);
    assert_eq!(removed.await, Err(DependencyError::Other));
    let listed = fixture
        .store
        .application_groups(wiki)
        .await
        .expect("groups");
    let listed: Vec<Uuid> = listed.expect("known").iter().map(|g| g.id).collect();
    assert_eq!(listed, [held]);
    let mut tx = fixture.raw.begin().await.expect("begin");
    let decision = decide_access(&mut tx, MEMBER, wiki).await;
    assert_eq!(decision, Err(DependencyError::Other));
    drop(tx);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn assignments_migration_keeps_existing_audit_rows() {
    const ROWS: &str = "SELECT (to_jsonb(e) - 'theme_id')::text FROM audit_events e ORDER BY id";
    let database = TestDatabase::create().await;
    let mut raw = database.raw().await;
    let migrator = sqlx::migrate!();
    migrator.run_to(10, &mut raw).await.expect("migrate to 10");
    execute(
        &mut raw,
        "INSERT INTO audit_events (operation, outcome, actor_kind) \
         SELECT operation, 'success', 'operator' FROM unnest(ARRAY[\
         'administrator_bootstrap', 'enrollment_code_issue', 'enrollment_code_verify', \
         'enrollment_complete', 'sign_in', 'session_end', 'account_create', 'account_rename', \
         'account_disable', 'passkey_add', 'passkey_remove', 'session_revoke', \
         'account_recover', 'group_create', 'group_member_add', 'group_member_remove', \
         'application_register']) AS operation",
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
    assert_eq!(before.len(), 17);
    assert_eq!(after, before);
    execute(
        &mut raw,
        "INSERT INTO audit_events (operation, outcome, actor_kind) \
         SELECT operation, 'success', 'operator' FROM unnest(ARRAY['application_group_add', \
         'application_group_remove', 'application_access']) AS operation",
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
