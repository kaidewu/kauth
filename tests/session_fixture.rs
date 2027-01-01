mod common;

use std::time::Duration;

use common::assertion::{Assertion, USER_PRESENT_AND_VERIFIED};
use common::attestation::register;
use common::http::{ORIGIN, RP_ID};
use common::{
    ActorAuditRow, RevokeAuditRow, TestDatabase, count, execute, revoke_audit_rows,
    session_audit_rows, wait_for_lock_wait,
};
use kauth::domain::{
    AccountRejection, ActiveSession, BrowserToken, ClientLabel, IdTokenHint, PublicOrigin,
    SESSION_ABSOLUTE_SECS, SESSION_IDLE_SECS, SignInRejection, SignOutAddress, SignOutClaim,
    SignOutDecision, TokenPurpose, Username, relying_party,
};
use kauth::storage::{BootstrapOutcome, PostgresStore};
use sqlx::PgConnection;
use sqlx::types::Json;
use uuid::Uuid;
use webauthn_rs::Webauthn;
use webauthn_rs::prelude::AuthenticationResult;

struct Account {
    id: Uuid,
    username: Username,
    credential_id: &'static [u8],
}

struct Fixture {
    database: TestDatabase,
    store: PostgresStore,
    raw: PgConnection,
    webauthn: Webauthn,
    admin: Account,
}

fn new_token() -> [u8; 32] {
    BrowserToken::generate()
        .expect("token")
        .hash(TokenPurpose::Session)
}

impl Fixture {
    async fn new() -> Self {
        let database = TestDatabase::create().await;
        let store = database.store().await;
        store.migrate().await.expect("migrate");
        let raw = database.raw().await;
        let origin = PublicOrigin::parse(ORIGIN).expect("origin");
        let webauthn = relying_party(&origin).expect("relying party");
        let username = Username::parse("test-admin").expect("username");
        let outcome = store.bootstrap_administrator(&username).await;
        let BootstrapOutcome::Created(issued) = outcome.expect("bootstrap") else {
            panic!("expected a new administrator");
        };
        let admin = Account {
            id: issued.account_id,
            username,
            credential_id: b"synthetic-credential-1",
        };
        let verified = store
            .verify_code(&admin.username, &issued.code)
            .await
            .expect("verify")
            .expect("accepted");
        let passkey = register(&webauthn, admin.id, admin.credential_id);
        store
            .complete_enrollment(admin.id, verified.code_id, &passkey)
            .await
            .expect("complete")
            .expect("enrolled");
        Self {
            database,
            store,
            raw,
            webauthn,
            admin,
        }
    }

    /// A second, non-administrator account.
    async fn member(&mut self) -> Account {
        let username = Username::parse("test-member").expect("username");
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO accounts (username, status, activated_at) \
             VALUES ($1, 'active', now()) RETURNING id",
        )
        .bind(username.as_str())
        .fetch_one(&mut self.raw)
        .await
        .expect("member");
        let credential_id: &'static [u8] = b"synthetic-credential-2";
        let passkey = register(&self.webauthn, id, credential_id);
        sqlx::query(
            "INSERT INTO passkeys (account_id, credential_id, credential) VALUES ($1, $2, $3)",
        )
        .bind(id)
        .bind(credential_id)
        .bind(Json(&passkey))
        .execute(&mut self.raw)
        .await
        .expect("member passkey");
        Account {
            id,
            username,
            credential_id,
        }
    }

    /// A verified ceremony opened against the credential as currently stored.
    async fn assertion(&self, account: &Account, counter: u32) -> AuthenticationResult {
        let candidate = self
            .store
            .passkeys_for_sign_in(&account.username)
            .await
            .expect("passkeys")
            .expect("eligible");
        assert_eq!(candidate.account_id, account.id);
        let (options, state) = self
            .webauthn
            .start_passkey_authentication(&candidate.passkeys)
            .expect("start");
        let options = serde_json::to_value(options).expect("options");
        let credential = Assertion {
            challenge: options["publicKey"]["challenge"]
                .as_str()
                .expect("challenge"),
            origin: ORIGIN,
            rp_id: RP_ID,
            flags: USER_PRESENT_AND_VERIFIED,
            counter,
            credential_id: account.credential_id,
        }
        .build();
        self.webauthn
            .finish_passkey_authentication(&credential, &state)
            .expect("finish")
    }

    async fn complete(
        &self,
        account: &Account,
        result: &AuthenticationResult,
        token: &[u8; 32],
        replaced: Option<&[u8; 32]>,
    ) -> Result<ActiveSession, SignInRejection> {
        self.store
            .complete_sign_in(account.id, result, token, replaced, None)
            .await
            .expect("complete sign-in")
    }

    async fn sign_in(&self, account: &Account) -> [u8; 32] {
        let token = new_token();
        let result = self.assertion(account, 0).await;
        self.complete(account, &result, &token, None)
            .await
            .expect("signed in");
        token
    }

    async fn live(&self, token: &[u8; 32]) -> bool {
        self.store.use_session(token).await.expect("use").is_some()
    }

    async fn end(&self, token: &[u8; 32]) -> bool {
        self.store.end_session(token).await.expect("end")
    }

    async fn age(&mut self, token: &[u8; 32], since_sign_in: u32, idle: u32) {
        sqlx::query(
            "UPDATE sso_sessions SET \
             authenticated_at = clock_timestamp() - make_interval(secs => $1), \
             last_used_at = clock_timestamp() - make_interval(secs => $2) WHERE token_hash = $3",
        )
        .bind(f64::from(since_sign_in))
        .bind(f64::from(idle))
        .bind(token.as_slice())
        .execute(&mut self.raw)
        .await
        .expect("age");
    }

    async fn stored_counter(&mut self, credential_id: &[u8]) -> i64 {
        sqlx::query_scalar(
            "SELECT (credential->'cred'->>'counter')::bigint FROM passkeys \
             WHERE credential_id = $1",
        )
        .bind(credential_id)
        .fetch_one(&mut self.raw)
        .await
        .expect("counter")
    }

    async fn audits(&mut self) -> Vec<ActorAuditRow> {
        session_audit_rows(&mut self.raw).await
    }

    async fn drop_database(self) {
        drop((self.store, self.raw));
        self.database.drop_database().await;
    }
}

fn signed_in(account: &Account) -> ActorAuditRow {
    let id = Some(account.id);
    (
        "sign_in".into(),
        "success".into(),
        "account".into(),
        id,
        id,
        None,
    )
}

fn denied(account: &Account, reason: &str) -> ActorAuditRow {
    let target = Some(account.id);
    let reason = Some(reason.into());
    (
        "sign_in".into(),
        "denied".into(),
        "unauthenticated".into(),
        None,
        target,
        reason,
    )
}

fn ended(actor: &Account, owner: &Account) -> ActorAuditRow {
    let (actor, owner) = (Some(actor.id), Some(owner.id));
    (
        "session_end".into(),
        "success".into(),
        "account".into(),
        actor,
        owner,
        None,
    )
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn sign_in_creates_a_session_and_sign_out_ends_only_it() {
    let mut fixture = Fixture::new().await;
    let token = new_token();
    let result = fixture.assertion(&fixture.admin, 3).await;
    let created = fixture
        .complete(&fixture.admin, &result, &token, None)
        .await;
    let created = created.expect("signed in");
    assert_eq!(created.account_id, fixture.admin.id);
    assert_eq!(created.username, fixture.admin.username);
    assert!(created.is_administrator);
    let used = fixture.store.use_session(&token).await.expect("use");
    assert_eq!(used, Some(created));
    let admin_credential = fixture.admin.credential_id;
    assert_eq!(fixture.stored_counter(admin_credential).await, 3);
    assert!(!fixture.live(&new_token()).await);

    let other = new_token();
    let result = fixture.assertion(&fixture.admin, 4).await;
    let second = fixture
        .complete(&fixture.admin, &result, &other, None)
        .await;
    second.expect("second session");
    assert!(fixture.end(&token).await);
    assert!(!fixture.end(&token).await);
    assert!(!fixture.live(&token).await);
    assert!(fixture.live(&other).await);
    let admin = &fixture.admin;
    let expected = [signed_in(admin), signed_in(admin), ended(admin, admin)];
    assert_eq!(fixture.audits().await, expected);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn denials_are_audited_and_change_nothing_else() {
    use SignInRejection as R;
    let mut fixture = Fixture::new().await;
    let kept = fixture.sign_in(&fixture.admin).await;
    let token = new_token();

    // Both ceremonies are opened at counter 0.
    let first = fixture.assertion(&fixture.admin, 7).await;
    let second = fixture.assertion(&fixture.admin, 7).await;
    let pending = fixture.assertion(&fixture.admin, 8).await;
    let accepted = new_token();
    let outcome = fixture
        .complete(&fixture.admin, &first, &accepted, None)
        .await;
    outcome.expect("counter 7");
    let outcome = fixture
        .complete(&fixture.admin, &second, &token, Some(&kept))
        .await;
    assert_eq!(outcome, Err(R::CounterRegressed));
    let admin_credential = fixture.admin.credential_id;
    assert_eq!(fixture.stored_counter(admin_credential).await, 7);

    execute(&mut fixture.raw, "UPDATE accounts SET status = 'pending'").await;
    let outcome = fixture
        .complete(&fixture.admin, &pending, &token, Some(&kept))
        .await;
    assert_eq!(outcome, Err(R::NotActive));
    let lookup = fixture.store.passkeys_for_sign_in(&fixture.admin.username);
    assert_eq!(lookup.await.expect("lookup").err(), Some(R::NotActive));
    execute(&mut fixture.raw, "UPDATE accounts SET status = 'active'").await;

    execute(&mut fixture.raw, "DELETE FROM passkeys").await;
    let outcome = fixture
        .complete(&fixture.admin, &pending, &token, Some(&kept))
        .await;
    assert_eq!(outcome, Err(R::PasskeyRemoved));
    let lookup = fixture.store.passkeys_for_sign_in(&fixture.admin.username);
    assert_eq!(lookup.await.expect("lookup").err(), Some(R::NoPasskey));
    let nobody = Username::parse("test-nobody").expect("username");
    let lookup = fixture.store.passkeys_for_sign_in(&nobody).await;
    assert_eq!(lookup.expect("lookup").err(), Some(R::UnknownAccount));

    let denial = fixture
        .store
        .record_sign_in_denial(fixture.admin.id, R::PasskeyInvalid);
    denial.await.expect("record");

    assert!(fixture.live(&kept).await);
    assert!(!fixture.live(&token).await);
    assert_eq!(count(&mut fixture.raw, "sso_sessions").await, 2);
    let admin = &fixture.admin;
    let expected = [
        signed_in(admin),
        signed_in(admin),
        denied(admin, "counter_regressed"),
        denied(admin, "not_active"),
        denied(admin, "passkey_removed"),
        denied(admin, "passkey_invalid"),
    ];
    assert_eq!(fixture.audits().await, expected);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_new_sign_in_ends_the_presented_session() {
    let mut fixture = Fixture::new().await;
    let member = fixture.member().await;
    let old = fixture.sign_in(&fixture.admin).await;

    let same = new_token();
    let result = fixture.assertion(&fixture.admin, 0).await;
    let outcome = fixture
        .complete(&fixture.admin, &result, &same, Some(&old))
        .await;
    outcome.expect("same account");
    assert!(!fixture.live(&old).await);

    let other = new_token();
    let result = fixture.assertion(&member, 0).await;
    let outcome = fixture
        .complete(&member, &result, &other, Some(&same))
        .await;
    assert!(!outcome.expect("other account").is_administrator);
    assert!(!fixture.live(&same).await);
    assert!(fixture.live(&other).await);
    let admin = &fixture.admin;
    let expected = [
        signed_in(admin),
        ended(admin, admin),
        signed_in(admin),
        ended(&member, admin),
        signed_in(&member),
    ];
    assert_eq!(fixture.audits().await, expected);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn account_status_and_revocation_stop_every_session_of_one_account() {
    let mut fixture = Fixture::new().await;
    let member = fixture.member().await;
    let first = fixture.sign_in(&fixture.admin).await;
    let second = fixture.sign_in(&fixture.admin).await;
    let other = fixture.sign_in(&member).await;
    let set_status = "UPDATE accounts SET status = $1 WHERE id = $2";

    sqlx::query(set_status)
        .bind("pending")
        .bind(fixture.admin.id)
        .execute(&mut fixture.raw)
        .await
        .expect("pending");
    assert!(!fixture.live(&first).await);
    assert!(!fixture.live(&second).await);
    assert!(fixture.live(&other).await);
    sqlx::query(set_status)
        .bind("active")
        .bind(fixture.admin.id)
        .execute(&mut fixture.raw)
        .await
        .expect("active");
    assert!(fixture.live(&first).await);

    // The contract of arch section 5.3.
    sqlx::query(
        "UPDATE sso_sessions SET ended_at = clock_timestamp() \
         WHERE account_id = $1 AND ended_at IS NULL",
    )
    .bind(fixture.admin.id)
    .execute(&mut fixture.raw)
    .await
    .expect("revoke");
    assert!(!fixture.live(&first).await);
    assert!(!fixture.live(&second).await);
    assert!(fixture.live(&other).await);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn idle_and_absolute_limits_expire_sessions() {
    let mut fixture = Fixture::new().await;
    let token = fixture.sign_in(&fixture.admin).await;
    let (idle, absolute) = (SESSION_IDLE_SECS, SESSION_ABSOLUTE_SECS);

    fixture.age(&token, idle, idle - 10).await;
    assert!(fixture.live(&token).await);
    fixture.age(&token, idle, idle).await;
    assert!(!fixture.live(&token).await);
    fixture.age(&token, absolute - 10, 0).await;
    assert!(fixture.live(&token).await);
    // Recent use does not extend the absolute limit.
    fixture.age(&token, absolute, 0).await;
    assert!(!fixture.live(&token).await);
    assert!(fixture.end(&token).await, "sign-out ends expired sessions");
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_failed_audit_insert_creates_and_ends_nothing() {
    let mut fixture = Fixture::new().await;
    let kept = fixture.sign_in(&fixture.admin).await;
    let result = fixture.assertion(&fixture.admin, 5).await;
    execute(
        &mut fixture.raw,
        "ALTER TABLE audit_events ADD CONSTRAINT no_sign_in \
         CHECK (operation <> 'sign_in') NOT VALID",
    )
    .await;
    let token = new_token();
    let outcome = fixture
        .store
        .complete_sign_in(fixture.admin.id, &result, &token, Some(&kept), None)
        .await;
    assert!(outcome.is_err());
    assert!(fixture.live(&kept).await);
    assert_eq!(count(&mut fixture.raw, "sso_sessions").await, 1);
    let admin_credential = fixture.admin.credential_id;
    assert_eq!(fixture.stored_counter(admin_credential).await, 0);

    execute(
        &mut fixture.raw,
        "ALTER TABLE audit_events ADD CONSTRAINT no_session_end \
         CHECK (operation <> 'session_end') NOT VALID",
    )
    .await;
    assert!(fixture.store.end_session(&kept).await.is_err());
    assert!(fixture.live(&kept).await);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn sign_out_locks_the_account_before_the_session() {
    let fixture = Fixture::new().await;
    let token = fixture.sign_in(&fixture.admin).await;
    let mut revoker = fixture.database.raw().await;
    let mut tx = sqlx::Connection::begin(&mut revoker).await.expect("begin");
    sqlx::query("SELECT id FROM accounts WHERE id = $1 FOR UPDATE")
        .bind(fixture.admin.id)
        .execute(&mut *tx)
        .await
        .expect("lock account");
    let store = fixture.store.clone();
    let sign_out = tokio::spawn(async move { store.end_session(&token).await });
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!sign_out.is_finished(), "waits for the account lock");
    // Deadlocks here if sign-out already holds the session row.
    sqlx::query("UPDATE sso_sessions SET ended_at = clock_timestamp() WHERE account_id = $1")
        .bind(fixture.admin.id)
        .execute(&mut *tx)
        .await
        .expect("revoke");
    tx.commit().await.expect("commit");
    assert_eq!(sign_out.await.expect("join"), Ok(false));
    drop(revoker);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn sessions_migration_keeps_existing_audit_rows() {
    let database = TestDatabase::create().await;
    let mut raw = database.raw().await;
    let migrator = sqlx::migrate!();
    migrator.run_to(2, &mut raw).await.expect("migrate to 2");
    execute(
        &mut raw,
        "INSERT INTO audit_events (operation, outcome, actor_kind) \
         VALUES ('administrator_bootstrap', 'success', 'operator')",
    )
    .await;
    let store = database.store().await;
    store.migrate().await.expect("migrate");
    assert_eq!(store.applied_migrations().await.expect("count"), 28);
    assert_eq!(count(&mut raw, "audit_events").await, 1);
    let unnamed = sqlx::query(
        "INSERT INTO audit_events (operation, outcome, actor_kind) \
         VALUES ('sign_in', 'success', 'account')",
    )
    .execute(&mut raw)
    .await;
    assert!(unnamed.is_err(), "an account actor needs its id");
    drop((store, raw));
    database.drop_database().await;
}

async fn open_rows(raw: &mut PgConnection, account_id: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM sso_sessions WHERE account_id = $1 AND ended_at IS NULL",
    )
    .bind(account_id)
    .fetch_one(raw)
    .await
    .expect("open sessions")
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn disable_ends_the_sessions_of_one_account_for_good() {
    let mut fixture = Fixture::new().await;
    let member = fixture.member().await;
    let kept = fixture.sign_in(&fixture.admin).await;
    let first = fixture.sign_in(&member).await;
    let second = fixture.sign_in(&member).await;
    assert!(fixture.live(&first).await && fixture.live(&second).await);

    execute(
        &mut fixture.raw,
        "ALTER TABLE audit_events ADD CONSTRAINT no_disable \
         CHECK (operation <> 'account_disable') NOT VALID",
    )
    .await;
    let failed = fixture
        .store
        .disable_account(fixture.admin.id, member.id)
        .await;
    assert!(failed.is_err());
    assert_eq!(open_rows(&mut fixture.raw, member.id).await, 2);
    execute(
        &mut fixture.raw,
        "ALTER TABLE audit_events DROP CONSTRAINT no_disable",
    )
    .await;

    let disabled = fixture
        .store
        .disable_account(fixture.admin.id, member.id)
        .await;
    disabled.expect("disable").expect("accepted");
    assert!(!fixture.live(&first).await);
    assert!(!fixture.live(&second).await);
    assert!(fixture.live(&kept).await);
    assert_eq!(open_rows(&mut fixture.raw, member.id).await, 0);
    execute(&mut fixture.raw, "UPDATE accounts SET status = 'active'").await;
    assert!(!fixture.live(&first).await);
    assert!(!fixture.live(&second).await);
    assert!(fixture.live(&kept).await);
    let admin = &fixture.admin;
    let expected = [signed_in(admin), signed_in(&member), signed_in(&member)];
    assert_eq!(fixture.audits().await, expected, "no session_end rows");
    fixture.drop_database().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_sign_in_racing_a_disable_leaves_no_open_session() {
    let mut fixture = Fixture::new().await;
    let member = fixture.member().await;
    let other = fixture.database.store().await;
    other.ping().await.expect("warm up");
    for round in 0..10 {
        execute(&mut fixture.raw, "UPDATE accounts SET status = 'active'").await;
        let result = fixture.assertion(&member, 0).await;
        let token = new_token();
        let (signed, disabled) = tokio::join!(
            fixture.complete(&member, &result, &token, None),
            other.disable_account(fixture.admin.id, member.id),
        );
        disabled.expect("disable").expect("accepted");
        assert!(matches!(signed, Ok(_) | Err(SignInRejection::NotActive)));
        assert_eq!(open_rows(&mut fixture.raw, member.id).await, 0, "{round}");
        let status: String = sqlx::query_scalar("SELECT status FROM accounts WHERE id = $1")
            .bind(member.id)
            .fetch_one(&mut fixture.raw)
            .await
            .expect("status");
        assert_eq!(status, "disabled");
    }
    drop(other);
    fixture.drop_database().await;
}

const SESSION_ROWS: &str = "SELECT s::text FROM sso_sessions s ORDER BY id";

impl Fixture {
    /// The session as a request presents it. Records a use, so take it before aging anything.
    async fn session(&self, token: &[u8; 32]) -> ActiveSession {
        let used = self.store.use_session(token).await.expect("use");
        used.expect("live session")
    }

    async fn rows(&mut self) -> Vec<String> {
        sqlx::query_scalar(SESSION_ROWS)
            .fetch_all(&mut self.raw)
            .await
            .expect("sessions")
    }

    async fn listed(&self, account_id: Uuid) -> Vec<Uuid> {
        let sessions = self.store.account_sessions(account_id).await.expect("list");
        let sessions = sessions.expect("known account");
        sessions.into_iter().map(|session| session.id).collect()
    }

    async fn revoke(
        &self,
        actor: &ActiveSession,
        account_id: Uuid,
        session_id: Uuid,
    ) -> Result<(), AccountRejection> {
        self.store
            .revoke_session(actor, account_id, session_id)
            .await
            .expect("revoke")
    }

    /// Signs in and returns the token with the session's id.
    async fn open(&self, account: &Account) -> ([u8; 32], Uuid) {
        let token = self.sign_in(account).await;
        (token, self.session(&token).await.id)
    }

    /// One session that is ended, one idle and one past the absolute limit.
    async fn dead_sessions(&mut self, account: &Account) -> [Uuid; 3] {
        let (ended, ended_id) = self.open(account).await;
        let (idle, idle_id) = self.open(account).await;
        let (old, old_id) = self.open(account).await;
        assert!(self.end(&ended).await);
        self.age(&idle, SESSION_IDLE_SECS, SESSION_IDLE_SECS).await;
        self.age(&old, SESSION_ABSOLUTE_SECS, 0).await;
        [ended_id, idle_id, old_id]
    }
}

fn revoke_row(
    actor: &Account,
    target: Option<Uuid>,
    session_id: Option<Uuid>,
    reason: Option<&str>,
) -> RevokeAuditRow {
    let outcome = if reason.is_some() {
        "denied"
    } else {
        "success"
    };
    (
        outcome.into(),
        Some(actor.id),
        target,
        session_id,
        reason.map(str::to_owned),
    )
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn the_list_holds_only_live_sessions_of_one_active_account() {
    let mut fixture = Fixture::new().await;
    let member = fixture.member().await;
    fixture.open(&fixture.admin).await;
    let (_, older) = fixture.open(&member).await;
    fixture.dead_sessions(&member).await;
    let label = ClientLabel::from_user_agent("synthetic (Android) Chrome/1").expect("label");
    let token = new_token();
    let result = fixture.assertion(&member, 0).await;
    fixture
        .store
        .complete_sign_in(member.id, &result, &token, None, Some(&label))
        .await
        .expect("complete")
        .expect("signed in");

    let before = fixture.rows().await;
    let sessions = fixture.store.account_sessions(member.id).await;
    let sessions = sessions.expect("list").expect("known account");
    assert_eq!(fixture.rows().await, before, "reading is not a use");
    assert_eq!(sessions.len(), 2);
    assert_eq!(sessions[0].client.as_deref(), Some("Chrome on Android"));
    assert_eq!(sessions[1].id, older);
    assert_eq!(sessions[1].client, None);
    assert!(sessions[0].signed_in_at.ends_with('Z'));
    assert!(sessions[0].last_used_at.ends_with('Z'));
    let unknown = fixture.store.account_sessions(Uuid::new_v4()).await;
    assert_eq!(unknown, Ok(None));

    execute(&mut fixture.raw, "UPDATE accounts SET status = 'disabled'").await;
    assert!(fixture.listed(member.id).await.is_empty());
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn revoking_one_session_ends_only_that_one() {
    let mut fixture = Fixture::new().await;
    let member = fixture.member().await;
    let (acting, _) = fixture.open(&fixture.admin).await;
    let (own, own_id) = fixture.open(&fixture.admin).await;
    let (first, first_id) = fixture.open(&member).await;
    let (second, _) = fixture.open(&member).await;
    let actor = fixture.session(&acting).await;

    assert_eq!(fixture.revoke(&actor, member.id, first_id).await, Ok(()));
    assert!(!fixture.live(&first).await);
    assert!(fixture.live(&second).await);
    assert!(fixture.live(&own).await);
    assert_eq!(
        fixture.revoke(&actor, actor.account_id, own_id).await,
        Ok(())
    );
    assert!(!fixture.live(&own).await);
    assert!(fixture.live(&acting).await);
    assert!(fixture.live(&second).await);
    assert_eq!(open_rows(&mut fixture.raw, member.id).await, 1);
    let admin = &fixture.admin;
    let expected = [
        revoke_row(admin, Some(member.id), Some(first_id), None),
        revoke_row(admin, Some(admin.id), Some(own_id), None),
    ];
    assert_eq!(revoke_audit_rows(&mut fixture.raw).await, expected);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_session_that_is_not_live_under_the_account_changes_nothing() {
    let mut fixture = Fixture::new().await;
    let member = fixture.member().await;
    let (acting, foreign) = fixture.open(&fixture.admin).await;
    let actor = fixture.session(&acting).await;
    let [ended, idle, old] = fixture.dead_sessions(&member).await;
    let targets = [foreign, Uuid::new_v4(), ended, idle, old];

    let before = fixture.rows().await;
    for session_id in targets {
        let outcome = fixture.revoke(&actor, member.id, session_id).await;
        assert_eq!(outcome, Err(AccountRejection::SessionNotActive));
    }
    assert_eq!(fixture.rows().await, before);
    let admin = &fixture.admin;
    let row = revoke_row(admin, Some(member.id), None, Some("session_not_active"));
    let expected = vec![row; targets.len()];
    assert_eq!(revoke_audit_rows(&mut fixture.raw).await, expected);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn an_actor_that_lost_its_rights_or_session_changes_nothing() {
    use AccountRejection as R;
    let mut fixture = Fixture::new().await;
    let member = fixture.member().await;
    let (acting, _) = fixture.open(&fixture.admin).await;
    let (expiring, _) = fixture.open(&fixture.admin).await;
    let (kept, kept_id) = fixture.open(&member).await;
    let actor = fixture.session(&acting).await;
    let expired = fixture.session(&expiring).await;
    let unknown = Uuid::new_v4();
    let before: Vec<String> =
        sqlx::query_scalar("SELECT s::text FROM sso_sessions s WHERE account_id = $1 ORDER BY id")
            .bind(member.id)
            .fetch_all(&mut fixture.raw)
            .await
            .expect("member sessions");

    let outcome = fixture.revoke(&actor, unknown, kept_id).await;
    assert_eq!(outcome, Err(R::UnknownAccount));
    for (change, restore) in [
        (
            "UPDATE accounts SET is_administrator = false WHERE username = 'test-admin'",
            "UPDATE accounts SET is_administrator = true WHERE username = 'test-admin'",
        ),
        (
            "UPDATE accounts SET status = 'disabled' WHERE username = 'test-admin'",
            "UPDATE accounts SET status = 'active' WHERE username = 'test-admin'",
        ),
    ] {
        execute(&mut fixture.raw, change).await;
        let outcome = fixture.revoke(&actor, member.id, kept_id).await;
        assert_eq!(outcome, Err(R::ActorNotAdministrator));
        execute(&mut fixture.raw, restore).await;
    }
    fixture
        .age(&expiring, SESSION_IDLE_SECS, SESSION_IDLE_SECS)
        .await;
    let outcome = fixture.revoke(&expired, member.id, kept_id).await;
    assert_eq!(outcome, Err(R::ActorSessionEnded));
    assert!(fixture.end(&acting).await);
    for account_id in [member.id, unknown] {
        let outcome = fixture.revoke(&actor, account_id, kept_id).await;
        assert_eq!(outcome, Err(R::ActorSessionEnded));
    }

    let after: Vec<String> =
        sqlx::query_scalar("SELECT s::text FROM sso_sessions s WHERE account_id = $1 ORDER BY id")
            .bind(member.id)
            .fetch_all(&mut fixture.raw)
            .await
            .expect("member sessions");
    assert_eq!(after, before);
    let admin = &fixture.admin;
    let demoted = revoke_row(admin, None, None, Some("actor_not_administrator"));
    let ended = revoke_row(admin, Some(member.id), None, Some("session_ended"));
    let expected = [
        revoke_row(admin, None, None, Some("unknown_account")),
        demoted.clone(),
        demoted,
        ended.clone(),
        ended,
        revoke_row(admin, None, None, Some("session_ended")),
    ];
    assert_eq!(revoke_audit_rows(&mut fixture.raw).await, expected);
    assert!(fixture.live(&kept).await);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_failed_audit_insert_revokes_nothing() {
    let mut fixture = Fixture::new().await;
    let member = fixture.member().await;
    let (acting, _) = fixture.open(&fixture.admin).await;
    let (kept, kept_id) = fixture.open(&member).await;
    let actor = fixture.session(&acting).await;
    execute(
        &mut fixture.raw,
        "ALTER TABLE audit_events ADD CONSTRAINT no_revoke \
         CHECK (operation <> 'session_revoke') NOT VALID",
    )
    .await;
    let outcome = fixture
        .store
        .revoke_session(&actor, member.id, kept_id)
        .await;
    assert!(outcome.is_err());
    assert!(fixture.live(&kept).await);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn revoke_locks_the_account_before_the_session() {
    let mut fixture = Fixture::new().await;
    let member = fixture.member().await;
    let (acting, _) = fixture.open(&fixture.admin).await;
    let (_, target_id) = fixture.open(&member).await;
    let actor = fixture.session(&acting).await;
    let mut holder = fixture.database.raw().await;
    let mut tx = sqlx::Connection::begin(&mut holder).await.expect("begin");
    sqlx::query("SELECT id FROM accounts WHERE id = $1 FOR UPDATE")
        .bind(member.id)
        .execute(&mut *tx)
        .await
        .expect("lock account");
    let (store, member_id) = (fixture.store.clone(), member.id);
    let revoke =
        tokio::spawn(async move { store.revoke_session(&actor, member_id, target_id).await });
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!revoke.is_finished(), "waits for the account lock");
    // Deadlocks here if the revoke already holds the session row.
    sqlx::query("UPDATE sso_sessions SET ended_at = clock_timestamp() WHERE id = $1")
        .bind(target_id)
        .execute(&mut *tx)
        .await
        .expect("end");
    tx.commit().await.expect("commit");
    let outcome = revoke.await.expect("join");
    assert_eq!(outcome, Ok(Err(AccountRejection::SessionNotActive)));
    drop(holder);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn two_sessions_revoking_each_other_leave_one() {
    let mut fixture = Fixture::new().await;
    let (first, first_id) = fixture.open(&fixture.admin).await;
    let (second, second_id) = fixture.open(&fixture.admin).await;
    let actors = [
        fixture.session(&first).await,
        fixture.session(&second).await,
    ];
    let mut holder = fixture.database.raw().await;
    let mut tx = sqlx::Connection::begin(&mut holder).await.expect("begin");
    sqlx::query("SELECT id FROM accounts WHERE id = $1 FOR UPDATE")
        .bind(fixture.admin.id)
        .execute(&mut *tx)
        .await
        .expect("lock account");
    let account_id = fixture.admin.id;
    let calls = actors.into_iter().zip([second_id, first_id]);
    let [one, two] = <[_; 2]>::try_from(
        calls
            .map(|(actor, other)| {
                let store = fixture.store.clone();
                tokio::spawn(async move { store.revoke_session(&actor, account_id, other).await })
            })
            .collect::<Vec<_>>(),
    )
    .expect("two calls");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!one.is_finished() && !two.is_finished(), "both wait");
    tx.commit().await.expect("commit");
    let outcomes = [one, two];
    let mut results = Vec::new();
    for call in outcomes {
        results.push(call.await.expect("join").expect("revoke"));
    }
    results.sort_by_key(Result::is_err);
    assert_eq!(results, [Ok(()), Err(AccountRejection::ActorSessionEnded)]);
    assert_eq!(open_rows(&mut fixture.raw, account_id).await, 1);
    let rows = revoke_audit_rows(&mut fixture.raw).await;
    let admin = &fixture.admin;
    let won = rows[0].3.expect("revoked session");
    assert!([first_id, second_id].contains(&won));
    let expected = [
        revoke_row(admin, Some(admin.id), Some(won), None),
        revoke_row(admin, Some(admin.id), None, Some("session_ended")),
    ];
    assert_eq!(rows, expected);
    drop(holder);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn session_revoke_migration_keeps_sessions_and_audit_rows() {
    const ROWS: &str = "SELECT (to_jsonb(s) - 'client')::text FROM sso_sessions s \
         UNION ALL SELECT (to_jsonb(e) - 'session_id' - 'group_id' - 'application_id' \
         - 'theme_id')::text FROM audit_events e ORDER BY 1";
    let database = TestDatabase::create().await;
    let mut raw = database.raw().await;
    let migrator = sqlx::migrate!();
    migrator.run_to(6, &mut raw).await.expect("migrate to 6");
    execute(
        &mut raw,
        "WITH account AS (INSERT INTO accounts (username, status, activated_at) \
         VALUES ('test-member', 'active', now()) RETURNING id) \
         INSERT INTO sso_sessions (account_id, token_hash) \
         SELECT id, sha256('synthetic') FROM account; \
         INSERT INTO audit_events (operation, outcome, actor_kind) \
         VALUES ('passkey_remove', 'success', 'operator')",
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
    assert_eq!(before.len(), 2);
    assert_eq!(after, before);
    let account_id: Uuid = sqlx::query_scalar("SELECT id FROM accounts")
        .fetch_one(&mut raw)
        .await
        .expect("account");
    let sessions = store.account_sessions(account_id).await;
    let sessions = sessions.expect("list").expect("known account");
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].client, None);
    drop((store, raw));
    database.drop_database().await;
}

const APPLICATION: Uuid = Uuid::from_u128(0xa);
const BACK: &str = "https://client-one.test/bye";

/// (actor, application) of each `session_end`, oldest first.
type EndEvent = (Option<Uuid>, Option<Uuid>);

impl Fixture {
    async fn application(&mut self) {
        sqlx::query(
            "INSERT INTO applications (id, name, callbacks, secret_hash, sign_out_addresses) \
             VALUES ($1, 'test-wiki', '{https://client-one.test/cb}', sha256('synthetic'), \
             ARRAY[$2])",
        )
        .bind(APPLICATION)
        .bind(BACK)
        .execute(&mut self.raw)
        .await
        .expect("application");
    }

    /// What an ID token of this session would prove.
    async fn hint(&mut self, token: &[u8; 32]) -> IdTokenHint {
        let (session_id, account_id) =
            sqlx::query_as("SELECT id, account_id FROM sso_sessions WHERE token_hash = $1")
                .bind(token.as_slice())
                .fetch_one(&mut self.raw)
                .await
                .expect("session");
        IdTokenHint {
            application_id: APPLICATION,
            account_id,
            session_id,
        }
    }

    async fn whole_row(&mut self, token: &[u8; 32]) -> String {
        sqlx::query_scalar("SELECT s::text FROM sso_sessions s WHERE token_hash = $1")
            .bind(token.as_slice())
            .fetch_one(&mut self.raw)
            .await
            .expect("row")
    }

    async fn end_events(&mut self) -> Vec<EndEvent> {
        sqlx::query_as(
            "SELECT actor_account_id, application_id FROM audit_events \
             WHERE operation = 'session_end' ORDER BY id",
        )
        .fetch_all(&mut self.raw)
        .await
        .expect("events")
    }

    async fn sign_out(
        &self,
        token: Option<&[u8; 32]>,
        claim: &SignOutClaim,
        confirmed: bool,
    ) -> SignOutDecision {
        let decision = self.store.sign_out(token, claim, confirmed).await;
        decision.expect("sign out")
    }
}

fn claim(hint: Option<IdTokenHint>) -> SignOutClaim {
    SignOutClaim {
        application_id: Some(APPLICATION),
        hint,
        return_to: Some(BACK.to_owned()),
    }
}

fn signed_out(ended: bool, proven: bool) -> SignOutDecision {
    SignOutDecision::SignedOut {
        ended,
        proven,
        return_to: Some(SignOutAddress::parse(BACK).expect("address")),
    }
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn an_application_sign_out_asks_without_proof_and_reading_is_not_a_use() {
    let mut fixture = Fixture::new().await;
    fixture.application().await;
    let member = fixture.member().await;
    let token = fixture.sign_in(&fixture.admin).await;
    let other = fixture.sign_in(&fixture.admin).await;
    let theirs = fixture.sign_in(&member).await;
    let mine = fixture.hint(&token).await;
    let wrong_session = fixture.hint(&other).await;
    let wrong_account = IdTokenHint {
        account_id: member.id,
        ..mine
    };
    let another_person = fixture.hint(&theirs).await;
    fixture.age(&token, 600, 600).await;
    let before = fixture.whole_row(&token).await;

    let ask = SignOutDecision::Confirm {
        username: fixture.admin.username.clone(),
    };
    for hint in [
        None,
        Some(wrong_session),
        Some(wrong_account),
        Some(another_person),
    ] {
        let decision = fixture.sign_out(Some(&token), &claim(hint), false).await;
        assert_eq!(decision, ask);
    }
    let nothing = SignOutClaim::default();
    assert_eq!(fixture.sign_out(Some(&token), &nothing, false).await, ask);
    assert_eq!(fixture.whole_row(&token).await, before);
    assert_eq!(fixture.end_events().await, []);

    let proven = claim(Some(mine));
    let decision = fixture.sign_out(Some(&token), &proven, false).await;
    assert_eq!(decision, signed_out(true, true));
    assert!(!fixture.live(&token).await);
    assert!(fixture.live(&other).await);
    // The answer was lost and the same call comes again.
    let again = fixture.sign_out(Some(&token), &proven, false).await;
    assert_eq!(again, signed_out(false, true));
    let event = (Some(fixture.admin.id), Some(APPLICATION));
    assert_eq!(fixture.end_events().await, [event]);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn an_event_names_an_unproven_application_only_after_a_yes() {
    let mut fixture = Fixture::new().await;
    fixture.application().await;
    let admin = Some(fixture.admin.id);
    let other = fixture.sign_in(&fixture.admin).await;
    let other_hint = fixture.hint(&other).await;

    // Confirmed with a `client_id` alone, then with a token of another session.
    let token = fixture.sign_in(&fixture.admin).await;
    let decision = fixture.sign_out(Some(&token), &claim(None), true).await;
    assert_eq!(decision, signed_out(true, false));
    let token = fixture.sign_in(&fixture.admin).await;
    let decision = fixture
        .sign_out(Some(&token), &claim(Some(other_hint)), true)
        .await;
    assert_eq!(decision, signed_out(true, true));
    // An application that does not exist is named by neither.
    let token = fixture.sign_in(&fixture.admin).await;
    let unknown = SignOutClaim {
        application_id: Some(Uuid::from_u128(0xdead)),
        ..claim(None)
    };
    let decision = fixture.sign_out(Some(&token), &unknown, true).await;
    let nowhere = SignOutDecision::SignedOut {
        ended: true,
        proven: false,
        return_to: None,
    };
    assert_eq!(decision, nowhere);

    // Expired sessions end without asking.
    let idle = SESSION_IDLE_SECS;
    for (own, hint, named) in [
        (false, false, None),
        (false, true, None),
        (true, true, Some(APPLICATION)),
    ] {
        let token = fixture.sign_in(&fixture.admin).await;
        let hint = match (own, hint) {
            (true, _) => Some(fixture.hint(&token).await),
            (false, true) => Some(other_hint),
            (false, false) => None,
        };
        fixture.age(&token, idle, idle).await;
        let decision = fixture.sign_out(Some(&token), &claim(hint), false).await;
        assert_eq!(decision, signed_out(true, hint.is_some()));
        assert_eq!(fixture.end_events().await.last(), Some(&(admin, named)));
    }
    let events = fixture.end_events().await;
    let named = (admin, Some(APPLICATION));
    assert_eq!(events[..3], [named, named, (admin, None)]);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn without_a_live_session_nothing_is_asked() {
    let mut fixture = Fixture::new().await;
    fixture.application().await;
    let member = fixture.member().await;
    for token in [None, Some(new_token())] {
        let decision = fixture.sign_out(token.as_ref(), &claim(None), false).await;
        assert_eq!(decision, signed_out(false, false));
    }
    for asked in ["https://client-one.test/bye/", "https://client-one.test/by"] {
        let claim = SignOutClaim {
            return_to: Some(asked.to_owned()),
            ..claim(None)
        };
        let decision = fixture.sign_out(None, &claim, false).await;
        let nowhere = SignOutDecision::SignedOut {
            ended: false,
            proven: false,
            return_to: None,
        };
        assert_eq!(decision, nowhere);
    }
    // Disabling ends the sessions, so the row is left open by hand.
    let token = fixture.sign_in(&member).await;
    sqlx::query("UPDATE accounts SET status = 'disabled' WHERE id = $1")
        .bind(member.id)
        .execute(&mut fixture.raw)
        .await
        .expect("disable");
    let decision = fixture.sign_out(Some(&token), &claim(None), false).await;
    assert_eq!(decision, signed_out(true, false));
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_sign_out_waits_for_a_delete_of_its_application() {
    let mut fixture = Fixture::new().await;
    fixture.application().await;
    let token = fixture.sign_in(&fixture.admin).await;
    let proven = claim(Some(fixture.hint(&token).await));
    let mut deleter = fixture.database.raw().await;
    let mut tx = sqlx::Connection::begin(&mut deleter).await.expect("begin");
    sqlx::query("DELETE FROM applications WHERE id = $1")
        .bind(APPLICATION)
        .execute(&mut *tx)
        .await
        .expect("delete");
    let store = fixture.store.clone();
    let waiting = proven.clone();
    let sign_out = tokio::spawn(async move { store.sign_out(Some(&token), &waiting, false).await });
    wait_for_lock_wait(&mut fixture.raw).await;
    tx.commit().await.expect("commit");
    // The application is gone, so its token proves nothing.
    let ask = SignOutDecision::Confirm {
        username: fixture.admin.username.clone(),
    };
    assert_eq!(sign_out.await.expect("join"), Ok(ask));
    let decision = fixture.sign_out(Some(&token), &proven, true).await;
    let nowhere = SignOutDecision::SignedOut {
        ended: true,
        proven: false,
        return_to: None,
    };
    assert_eq!(decision, nowhere);
    assert_eq!(fixture.end_events().await, [(Some(fixture.admin.id), None)]);
    drop(deleter);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn without_a_live_session_the_application_is_not_locked() {
    let mut fixture = Fixture::new().await;
    fixture.application().await;
    let expired = fixture.sign_in(&fixture.admin).await;
    fixture
        .age(&expired, SESSION_IDLE_SECS, SESSION_IDLE_SECS)
        .await;
    let mut holder = fixture.database.raw().await;
    let mut tx = sqlx::Connection::begin(&mut holder).await.expect("begin");
    sqlx::query("SELECT id FROM applications WHERE id = $1 FOR UPDATE")
        .bind(APPLICATION)
        .execute(&mut *tx)
        .await
        .expect("lock application");
    let own = fixture.sign_in(&fixture.admin).await;
    let proven = claim(Some(fixture.hint(&own).await));
    fixture
        .age(&own, SESSION_IDLE_SECS, SESSION_IDLE_SECS)
        .await;
    for (token, claim) in [
        (None, claim(None)),
        (Some(new_token()), claim(None)),
        (Some(expired), claim(None)),
        (Some(own), proven),
    ] {
        let answer = fixture.sign_out(token.as_ref(), &claim, false);
        tokio::time::timeout(Duration::from_secs(2), answer)
            .await
            .expect("answers while the application is held");
    }
    tx.rollback().await.expect("rollback");
    drop(holder);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_sign_out_whose_event_fails_ends_nothing() {
    let mut fixture = Fixture::new().await;
    fixture.application().await;
    let token = fixture.sign_in(&fixture.admin).await;
    let proven = claim(Some(fixture.hint(&token).await));
    execute(
        &mut fixture.raw,
        "ALTER TABLE audit_events ADD CONSTRAINT no_session_end \
         CHECK (operation <> 'session_end') NOT VALID",
    )
    .await;
    let outcome = fixture.store.sign_out(Some(&token), &proven, false).await;
    assert!(outcome.is_err());
    assert!(fixture.live(&token).await);
    fixture.drop_database().await;
}
