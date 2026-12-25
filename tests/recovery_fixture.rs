mod common;

use common::attestation::register;
use common::http::ORIGIN;
use common::{ActorAuditRow, TestDatabase, account_audit_rows, execute};
use kauth::domain::{
    AccountRejection, AccountStatus, ActiveSession, AuditReason, BrowserToken, EnrollmentCode,
    PublicOrigin, TokenPurpose, Username, relying_party,
};
use kauth::storage::{BootstrapOutcome, DependencyError, PostgresStore, ReissueOutcome};
use sqlx::PgConnection;
use uuid::Uuid;

struct Member {
    id: Uuid,
    username: Username,
    activation: EnrollmentCode,
}

struct Fixture {
    database: TestDatabase,
    store: PostgresStore,
    raw: PgConnection,
    admin: Member,
    member: Member,
}

fn name(raw: &str) -> Username {
    Username::parse(raw).expect("synthetic username")
}

async fn enroll(store: &PostgresStore, member: &Member, code: &EnrollmentCode, credential: &[u8]) {
    let origin = PublicOrigin::parse(ORIGIN).expect("origin");
    let webauthn = relying_party(&origin).expect("relying party");
    let verified = store
        .verify_code(&member.username, code)
        .await
        .expect("verify")
        .expect("accepted");
    let passkey = register(&webauthn, member.id, credential);
    store
        .complete_enrollment(member.id, verified.code_id, &passkey)
        .await
        .expect("complete")
        .expect("enrolled");
}

impl Fixture {
    /// The bootstrap administrator and a member, both enrolled.
    async fn new() -> Self {
        let database = TestDatabase::create().await;
        let store = database.store().await;
        store.migrate().await.expect("migrate");
        let raw = database.raw().await;
        let username = name("test-admin");
        let outcome = store.bootstrap_administrator(&username).await;
        let BootstrapOutcome::Created(issued) = outcome.expect("bootstrap") else {
            panic!("expected a new administrator");
        };
        let admin = Member {
            id: issued.account_id,
            username,
            activation: issued.code,
        };
        enroll(&store, &admin, &admin.activation, b"synthetic-credential-1").await;
        let username = name("test-member");
        let created = store.create_account(admin.id, &username).await;
        let (account, activation) = created.expect("create").expect("accepted");
        let member = Member {
            id: account.id,
            username,
            activation,
        };
        enroll(
            &store,
            &member,
            &member.activation,
            b"synthetic-credential-2",
        )
        .await;
        Self {
            database,
            store,
            raw,
            admin,
            member,
        }
    }

    async fn session(&mut self, account_id: Uuid) -> ([u8; 32], ActiveSession) {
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
        (token, used.expect("live session"))
    }

    async fn set(&mut self, id: Uuid, assignment: &'static str) {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE accounts SET {assignment} WHERE id = $1"
        )))
        .bind(id)
        .execute(&mut self.raw)
        .await
        .expect("set");
    }

    async fn texts(&mut self, sql: &'static str, id: Uuid) -> Vec<String> {
        sqlx::query_scalar(sql)
            .bind(id)
            .fetch_all(&mut self.raw)
            .await
            .expect("rows")
    }

    /// Everything recovery may change, without the audit log.
    async fn state(&mut self) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT a::text FROM accounts a UNION ALL SELECT p::text FROM passkeys p \
             UNION ALL SELECT s::text FROM sso_sessions s \
             UNION ALL SELECT c::text FROM enrollment_codes c ORDER BY 1",
        )
        .fetch_all(&mut self.raw)
        .await
        .expect("state")
    }

    async fn audits(&mut self) -> Vec<ActorAuditRow> {
        account_audit_rows(&mut self.raw).await
    }

    async fn drop_database(self) {
        drop((self.store, self.raw));
        self.database.drop_database().await;
    }
}

fn row(
    operation: &str,
    actor: Option<Uuid>,
    target: Option<Uuid>,
    reason: Option<&str>,
) -> ActorAuditRow {
    let outcome = if reason.is_some() {
        "denied"
    } else {
        "success"
    };
    (
        operation.to_owned(),
        outcome.to_owned(),
        actor.map_or("operator", |_| "account").to_owned(),
        actor,
        target,
        reason.map(str::to_owned),
    )
}

const IDENTITY: &str = "SELECT (to_jsonb(a) - 'status')::text FROM accounts a WHERE id = $1";
const OTHERS: &str = "SELECT a::text FROM accounts a WHERE id <> $1 \
     UNION ALL SELECT p::text FROM passkeys p WHERE account_id <> $1 \
     UNION ALL SELECT s::text FROM sso_sessions s WHERE account_id <> $1 \
     UNION ALL SELECT c::text FROM enrollment_codes c WHERE account_id <> $1 ORDER BY 1";
const PASSKEYS: &str = "SELECT p::text FROM passkeys p WHERE account_id = $1";
const OPEN: &str = "SELECT s::text FROM sso_sessions s WHERE account_id = $1 AND ended_at IS NULL";
const PURPOSES: &str = "SELECT purpose FROM enrollment_codes WHERE account_id = $1";

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn both_paths_keep_identity_and_leave_nothing_old_behind() {
    for operator in [false, true] {
        let mut fixture = Fixture::new().await;
        let admin = fixture.admin.id;
        let target = if operator { admin } else { fixture.member.id };
        let actor = (!operator).then_some(admin);
        let (first, _) = fixture.session(target).await;
        let (second, _) = fixture.session(target).await;
        let (_, acting) = fixture.session(admin).await;
        let identity = fixture.texts(IDENTITY, target).await;
        let others = fixture.texts(OTHERS, target).await;
        let audits = fixture.audits().await;

        let code = if operator {
            let outcome = fixture.store.recover_administrator().await;
            let ReissueOutcome::Issued(issued) = outcome.expect("recover") else {
                panic!("expected a recovery code");
            };
            assert_eq!(issued.account_id, target);
            issued.code
        } else {
            let outcome = fixture.store.recover_account(&acting, target).await;
            let (account, code) = outcome.expect("recover").expect("accepted");
            assert_eq!(
                (account.id, account.status),
                (target, AccountStatus::Pending)
            );
            code
        };

        assert_eq!(fixture.texts(IDENTITY, target).await, identity);
        assert_eq!(fixture.texts(OTHERS, target).await, others);
        assert!(fixture.texts(PASSKEYS, target).await.is_empty());
        assert!(fixture.texts(OPEN, target).await.is_empty());
        assert_eq!(fixture.texts(PURPOSES, target).await, ["recovery"]);
        let mut expected = audits;
        expected.push(row("account_recover", actor, Some(target), None));
        expected.push(row("enrollment_code_issue", actor, Some(target), None));
        assert_eq!(fixture.audits().await, expected);

        let member = if operator {
            &fixture.admin
        } else {
            &fixture.member
        };
        enroll(&fixture.store, member, &code, b"synthetic-credential-3").await;
        for token in [first, second] {
            assert_eq!(fixture.store.use_session(&token).await, Ok(None));
        }
        let old = fixture
            .store
            .verify_code(&member.username, &member.activation)
            .await
            .expect("verify");
        assert!(old.is_err());
        fixture.drop_database().await;
    }
}

/// Requires the exact rejection, one audit row and no other change.
async fn refused(
    fixture: &mut Fixture,
    acting: &ActiveSession,
    target: Uuid,
    rejection: AccountRejection,
    audit_target: Option<Uuid>,
) {
    let state = fixture.state().await;
    let mut audits = fixture.audits().await;
    let outcome = fixture.store.recover_account(acting, target).await;
    assert_eq!(outcome.expect("recover").err(), Some(rejection));
    assert_eq!(fixture.state().await, state);
    let actor = Some(fixture.admin.id);
    let reason = Some(rejection.as_str());
    audits.push(row("account_recover", actor, audit_target, reason));
    assert_eq!(fixture.audits().await, audits);
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn refused_targets_are_audited_and_change_nothing() {
    let mut fixture = Fixture::new().await;
    let (admin, member) = (fixture.admin.id, fixture.member.id);
    let (_, acting) = fixture.session(admin).await;
    let unknown = Uuid::new_v4();

    let own = AccountRejection::SelfRecovery;
    refused(&mut fixture, &acting, admin, own, Some(admin)).await;
    let missing = AccountRejection::UnknownAccount;
    refused(&mut fixture, &acting, unknown, missing, None).await;
    for status in ["status = 'pending'", "status = 'disabled'"] {
        fixture.set(member, status).await;
        let inactive = AccountRejection::NotActive;
        refused(&mut fixture, &acting, member, inactive, Some(member)).await;
    }
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn an_actor_without_authority_or_a_live_session_recovers_nothing() {
    let mut fixture = Fixture::new().await;
    let (admin, member) = (fixture.admin.id, fixture.member.id);
    let unknown = Uuid::new_v4();

    let (_, acting) = fixture.session(admin).await;
    for demotion in ["is_administrator = false", "status = 'disabled'"] {
        fixture.set(admin, demotion).await;
        let rejection = AccountRejection::ActorNotAdministrator;
        refused(&mut fixture, &acting, member, rejection, None).await;
        fixture
            .set(admin, "is_administrator = true, status = 'active'")
            .await;
    }

    for ending in [
        "UPDATE sso_sessions SET ended_at = now() WHERE id = $1",
        "UPDATE sso_sessions SET last_used_at = now() - interval '1 year' WHERE id = $1",
        "UPDATE sso_sessions SET authenticated_at = now() - interval '1 year' WHERE id = $1",
    ] {
        let (_, acting) = fixture.session(admin).await;
        sqlx::query(ending)
            .bind(acting.id)
            .execute(&mut fixture.raw)
            .await
            .expect("end the session");
        let ended = AccountRejection::ActorSessionEnded;
        refused(&mut fixture, &acting, member, ended, Some(member)).await;
        refused(&mut fixture, &acting, unknown, ended, None).await;
    }
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn an_ended_session_reissues_no_code() {
    let mut fixture = Fixture::new().await;
    let (admin, member) = (fixture.admin.id, fixture.member.id);
    let (_, acting) = fixture.session(admin).await;
    fixture.set(member, "status = 'pending'").await;
    sqlx::query("UPDATE sso_sessions SET ended_at = now() WHERE id = $1")
        .bind(acting.id)
        .execute(&mut fixture.raw)
        .await
        .expect("end the session");
    let state = fixture.state().await;
    let mut audits = fixture.audits().await;

    let outcome = fixture.store.reissue_activation_code(&acting, member).await;
    let ended = AccountRejection::ActorSessionEnded;
    assert_eq!(outcome.expect("reissue").err(), Some(ended));
    assert_eq!(fixture.state().await, state);
    let reason = Some(ended.as_str());
    audits.push(row(
        "enrollment_code_issue",
        Some(admin),
        Some(member),
        reason,
    ));
    assert_eq!(fixture.audits().await, audits);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn the_operator_is_refused_before_bootstrap_and_for_an_inactive_administrator() {
    let database = TestDatabase::create().await;
    let store = database.store().await;
    store.migrate().await.expect("migrate");
    let mut raw = database.raw().await;
    let outcome = store.recover_administrator().await.expect("recover");
    assert!(matches!(
        outcome,
        ReissueOutcome::Refused(AuditReason::NotInitialized)
    ));
    assert_eq!(
        account_audit_rows(&mut raw).await,
        [row("account_recover", None, None, Some("not_initialized"))]
    );
    drop((store, raw));
    database.drop_database().await;

    let mut fixture = Fixture::new().await;
    let admin = fixture.admin.id;
    for status in ["status = 'pending'", "status = 'disabled'"] {
        fixture.set(admin, status).await;
        let state = fixture.state().await;
        let mut audits = fixture.audits().await;
        let outcome = fixture.store.recover_administrator().await;
        assert!(matches!(
            outcome.expect("recover"),
            ReissueOutcome::Refused(AuditReason::Account(AccountRejection::NotActive))
        ));
        assert_eq!(fixture.state().await, state);
        audits.push(row(
            "account_recover",
            None,
            Some(admin),
            Some("not_active"),
        ));
        assert_eq!(fixture.audits().await, audits);
    }
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_failed_audit_insert_rolls_back_the_whole_recovery() {
    let mut fixture = Fixture::new().await;
    let (admin, member) = (fixture.admin.id, fixture.member.id);
    fixture.session(member).await;
    let (_, acting) = fixture.session(admin).await;
    let state = fixture.state().await;
    let audits = fixture.audits().await;
    for block in [
        "ALTER TABLE audit_events ADD CONSTRAINT blocked \
         CHECK (operation <> 'account_recover') NOT VALID",
        "ALTER TABLE audit_events ADD CONSTRAINT blocked \
         CHECK (operation <> 'enrollment_code_issue') NOT VALID",
    ] {
        execute(&mut fixture.raw, block).await;
        let console = fixture.store.recover_account(&acting, member).await;
        assert_eq!(console.err(), Some(DependencyError::Other));
        let operator = fixture.store.recover_administrator().await;
        assert_eq!(operator.err(), Some(DependencyError::Other));
        assert_eq!(fixture.state().await, state);
        assert_eq!(fixture.audits().await, audits);
        execute(
            &mut fixture.raw,
            "ALTER TABLE audit_events DROP CONSTRAINT blocked",
        )
        .await;
    }
    fixture.drop_database().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn administrators_recovering_each_other_leave_one_active() {
    let mut fixture = Fixture::new().await;
    let (first, second) = (fixture.admin.id, fixture.member.id);
    fixture.set(second, "is_administrator = true").await;
    let other = fixture.database.store().await;
    other.ping().await.expect("warm up");
    for round in 0..10 {
        fixture.set(first, "status = 'active'").await;
        fixture.set(second, "status = 'active'").await;
        let (_, one) = fixture.session(first).await;
        let (_, two) = fixture.session(second).await;
        let (left, right) = tokio::join!(
            fixture.store.recover_account(&one, second),
            other.recover_account(&two, first),
        );
        let outcomes = [left.expect("left"), right.expect("right")];
        let lost: Vec<_> = outcomes.into_iter().filter_map(Result::err).collect();
        assert_eq!(
            lost,
            [AccountRejection::ActorNotAdministrator],
            "round {round}"
        );
        let active: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM accounts WHERE status = 'active' AND is_administrator",
        )
        .fetch_one(&mut fixture.raw)
        .await
        .expect("active");
        assert_eq!(active, 1);
    }
    drop(other);
    fixture.drop_database().await;
}
