mod common;

use std::time::Duration;

use common::assertion::{Assertion, USER_PRESENT_AND_VERIFIED};
use common::attestation::register;
use common::http::{ORIGIN, RP_ID};
use common::{
    PasskeyAuditRow, TestDatabase, count, execute, passkey_audit_rows, session_audit_rows,
};
use kauth::domain::{
    ActiveSession, AuditOperation, BrowserToken, PasskeyRejection, PublicOrigin,
    SESSION_ABSOLUTE_SECS, SESSION_IDLE_SECS, SignInRejection, TokenPurpose, Username,
    relying_party,
};
use kauth::storage::{BootstrapOutcome, DependencyError, PostgresStore};
use sqlx::types::Json;
use sqlx::{Connection, PgConnection};
use uuid::Uuid;
use webauthn_rs::Webauthn;
use webauthn_rs::prelude::{AuthenticationResult, Passkey};

const ADMIN_KEY: &[u8] = b"synthetic-credential-admin";
const A: &[u8] = b"synthetic-credential-a";
const B: &[u8] = b"synthetic-credential-b";
const C: &[u8] = b"synthetic-credential-c";

const REMOVED: PasskeyRejection = PasskeyRejection::Verification(SignInRejection::PasskeyRemoved);
const NOT_ACTIVE: PasskeyRejection = PasskeyRejection::Verification(SignInRejection::NotActive);

/// An administrator with one passkey and a member with passkey A.
struct Fixture {
    database: TestDatabase,
    store: PostgresStore,
    raw: PgConnection,
    webauthn: Webauthn,
    admin: Uuid,
    member: Uuid,
    a: Uuid,
}

impl Fixture {
    async fn new() -> Self {
        let database = TestDatabase::create().await;
        let store = database.store().await;
        store.migrate().await.expect("migrate");
        let mut raw = database.raw().await;
        let origin = PublicOrigin::parse(ORIGIN).expect("origin");
        let webauthn = relying_party(&origin).expect("relying party");
        let username = Username::parse("test-admin").expect("username");
        let outcome = store.bootstrap_administrator(&username).await;
        let BootstrapOutcome::Created(issued) = outcome.expect("bootstrap") else {
            panic!("expected a new administrator");
        };
        let admin = issued.account_id;
        let verified = store
            .verify_code(&username, &issued.code)
            .await
            .expect("verify")
            .expect("accepted");
        let passkey = register(&webauthn, admin, ADMIN_KEY);
        store
            .complete_enrollment(admin, verified.code_id, &passkey)
            .await
            .expect("complete")
            .expect("enrolled");
        let member: Uuid = sqlx::query_scalar(
            "INSERT INTO accounts (username, status, activated_at) \
             VALUES ('test-member', 'active', now()) RETURNING id",
        )
        .fetch_one(&mut raw)
        .await
        .expect("member");
        let mut fixture = Self {
            database,
            store,
            raw,
            webauthn,
            admin,
            member,
            a: Uuid::nil(),
        };
        fixture.a = fixture.insert_passkey(A).await;
        fixture
    }

    async fn drop_database(self) {
        drop((self.store, self.raw));
        self.database.drop_database().await;
    }

    /// Seeds a member passkey without going through the storage methods.
    async fn insert_passkey(&mut self, credential_id: &[u8]) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO passkeys (account_id, credential_id, credential) \
             VALUES ($1, $2, $3) RETURNING id",
        )
        .bind(self.member)
        .bind(credential_id)
        .bind(Json(self.passkey(credential_id)))
        .fetch_one(&mut self.raw)
        .await
        .expect("passkey")
    }

    fn passkey(&self, credential_id: &[u8]) -> Passkey {
        register(&self.webauthn, self.member, credential_id)
    }

    /// A verified assertion by one of the account's stored passkeys.
    async fn assertion(
        &self,
        account: Uuid,
        credential_id: &[u8],
        counter: u32,
    ) -> AuthenticationResult {
        let stored = self.store.passkey_credentials(account).await.expect("read");
        let passkeys: Vec<Passkey> = stored.into_iter().map(|(_, passkey)| passkey).collect();
        let (options, state) = self
            .webauthn
            .start_passkey_authentication(&passkeys)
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
            credential_id,
        }
        .build();
        self.webauthn
            .finish_passkey_authentication(&credential, &state)
            .expect("finish")
    }

    async fn sign_in(&self, account: Uuid, credential_id: &[u8]) -> (ActiveSession, [u8; 32]) {
        let token = BrowserToken::generate()
            .expect("token")
            .hash(TokenPurpose::Session);
        let result = self.assertion(account, credential_id, 0).await;
        let session = self
            .store
            .complete_sign_in(account, &result, &token, None, None)
            .await
            .expect("complete sign-in")
            .expect("signed in");
        (session, token)
    }

    async fn live(&self, token: &[u8; 32]) -> bool {
        self.store.use_session(token).await.expect("use").is_some()
    }

    /// (id, stored counter, last use) of every member passkey, and the open sessions.
    async fn state(&mut self) -> (Vec<(Uuid, i64, Option<String>)>, i64) {
        let passkeys = sqlx::query_as(
            "SELECT id, (credential->'cred'->>'counter')::bigint, last_used_at::text \
             FROM passkeys WHERE account_id = $1 ORDER BY created_at, id",
        )
        .bind(self.member)
        .fetch_all(&mut self.raw)
        .await
        .expect("passkeys");
        let open = sqlx::query_scalar("SELECT count(*) FROM sso_sessions WHERE ended_at IS NULL")
            .fetch_one(&mut self.raw)
            .await
            .expect("sessions");
        (passkeys, open)
    }

    async fn passkey_ids(&mut self) -> Vec<Uuid> {
        self.state().await.0.into_iter().map(|row| row.0).collect()
    }

    fn row(
        &self,
        operation: &str,
        passkey_id: Option<Uuid>,
        rejection: Option<PasskeyRejection>,
    ) -> PasskeyAuditRow {
        let outcome = if rejection.is_some() {
            "denied"
        } else {
            "success"
        };
        (
            operation.to_owned(),
            outcome.to_owned(),
            Some(self.member),
            Some(self.member),
            passkey_id,
            rejection.map(|rejection| rejection.as_str().to_owned()),
        )
    }
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn adds_and_removes_and_ends_the_other_sessions() {
    let mut fixture = Fixture::new().await;
    let member = fixture.member;
    let (current, token) = fixture.sign_in(member, A).await;
    let (_, other) = fixture.sign_in(member, A).await;
    let (_, stranger) = fixture.sign_in(fixture.admin, ADMIN_KEY).await;

    let result = fixture.assertion(member, A, 0).await;
    let verified = fixture.store.accept_verification(&current, &result).await;
    let verified = verified.expect("verify").expect("accepted");
    assert_eq!(verified, fixture.a);
    let new = fixture.passkey(C);
    let added = fixture.store.add_passkey(&current, verified, &new).await;
    let added = added.expect("add").expect("accepted");
    assert_eq!(added.last_used_at, None);
    assert_eq!(added.created_at.len(), "2026-01-01T00:00:00.000000Z".len());

    let listed = fixture.store.passkeys(member).await.expect("list");
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].id, fixture.a);
    assert!(listed[0].last_used_at.is_some());
    assert_eq!(listed[1], added);
    let credentials = fixture.store.passkey_credentials(member).await;
    let credentials = credentials.expect("credentials");
    let ids: Vec<Uuid> = credentials.iter().map(|(id, _)| *id).collect();
    assert_eq!(ids, [fixture.a, added.id]);

    for taken in [C, ADMIN_KEY] {
        let passkey = fixture.passkey(taken);
        let outcome = fixture
            .store
            .add_passkey(&current, verified, &passkey)
            .await;
        assert_eq!(outcome, Ok(Err(PasskeyRejection::CredentialInUse)));
    }

    let result = fixture.assertion(member, C, 0).await;
    let removed = fixture.store.remove_passkey(&current, fixture.a, &result);
    assert_eq!(removed.await, Ok(Ok(())));
    assert_eq!(fixture.passkey_ids().await, [added.id]);
    assert!(fixture.live(&token).await);
    assert!(!fixture.live(&other).await);
    assert!(fixture.live(&stranger).await);

    let in_use = Some(PasskeyRejection::CredentialInUse);
    let expected = [
        fixture.row("passkey_add", Some(added.id), None),
        fixture.row("passkey_add", None, in_use),
        fixture.row("passkey_add", None, in_use),
        fixture.row("passkey_remove", Some(fixture.a), None),
    ];
    assert_eq!(passkey_audit_rows(&mut fixture.raw).await, expected);
    let ended = session_audit_rows(&mut fixture.raw).await;
    assert!(ended.iter().all(|row| row.0 == "sign_in"));
    assert_no_material(&mut fixture).await;
    fixture.drop_database().await;
}

async fn assert_no_material(fixture: &mut Fixture) {
    let audit: Vec<String> = sqlx::query_scalar("SELECT e::text FROM audit_events e")
        .fetch_all(&mut fixture.raw)
        .await
        .expect("audit");
    let audit = audit.join("\n");
    let secrets: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT encode(credential_id, 'hex'), credential->'cred'->>'cred_id', \
         credential->'cred'->'cred'->'key'->'EC_EC2'->>'x' FROM passkeys",
    )
    .fetch_all(&mut fixture.raw)
    .await
    .expect("material");
    for (credential_id, encoded, key) in &secrets {
        for secret in [credential_id, encoded, key, "test-member", "test-admin"] {
            assert!(!audit.contains(secret), "{secret}");
        }
    }
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn refused_removals_change_nothing() {
    let mut fixture = Fixture::new().await;
    let member = fixture.member;
    let (session, _) = fixture.sign_in(member, A).await;
    let (_, other) = fixture.sign_in(member, A).await;
    let foreign: Uuid = sqlx::query_scalar("SELECT id FROM passkeys WHERE account_id = $1")
        .bind(fixture.admin)
        .fetch_one(&mut fixture.raw)
        .await
        .expect("foreign");
    let by_a = fixture.assertion(member, A, 0).await;

    for target in [foreign, Uuid::new_v4()] {
        let outcome = fixture.store.remove_passkey(&session, target, &by_a).await;
        assert_eq!(outcome, Ok(Err(PasskeyRejection::UnknownPasskey)));
    }
    let outcome = fixture
        .store
        .remove_passkey(&session, fixture.a, &by_a)
        .await;
    assert_eq!(outcome, Ok(Err(PasskeyRejection::LastPasskey)));

    let b = fixture.insert_passkey(B).await;
    assert_removed(fixture.store.remove_passkey(&session, b, &by_a).await);
    let b = fixture.insert_passkey(B).await;
    let by_b = fixture.assertion(member, B, 0).await;
    let outcome = fixture.store.remove_passkey(&session, b, &by_b).await;
    assert_eq!(outcome, Ok(Err(PasskeyRejection::VerifiedByTarget)));
    let c = fixture.insert_passkey(C).await;
    execute(
        &mut fixture.raw,
        "DELETE FROM passkeys WHERE credential_id = 'synthetic-credential-b'",
    )
    .await;
    let outcome = fixture.store.remove_passkey(&session, c, &by_b).await;
    assert_eq!(outcome, Ok(Err(REMOVED)));
    let recorded = fixture.store.record_passkey_denial(
        &session,
        AuditOperation::PasskeyRemove,
        Some(c),
        PasskeyRejection::PurposeMismatch,
    );
    recorded.await.expect("record");

    assert_eq!(fixture.passkey_ids().await, [fixture.a, c]);
    assert_eq!(count(&mut fixture.raw, "passkeys").await, 3);
    assert!(!fixture.live(&other).await, "ended by the one removal");
    let a = fixture.a;
    let rows = passkey_audit_rows(&mut fixture.raw).await;
    let denied = |id, reason| fixture.row("passkey_remove", id, Some(reason));
    assert_eq!(rows.len(), 7);
    assert_eq!(rows[0], denied(None, PasskeyRejection::UnknownPasskey));
    assert_eq!(rows[1], denied(None, PasskeyRejection::UnknownPasskey));
    assert_eq!(rows[2], denied(Some(a), PasskeyRejection::LastPasskey));
    assert_eq!(rows[4], denied(Some(b), PasskeyRejection::VerifiedByTarget));
    assert_eq!(rows[5], denied(Some(c), REMOVED));
    assert_eq!(rows[6], denied(Some(c), PasskeyRejection::PurposeMismatch));
    fixture.drop_database().await;
}

fn assert_removed(outcome: Result<Result<(), PasskeyRejection>, DependencyError>) {
    assert_eq!(outcome, Ok(Ok(())));
}

/// Every writing method against the member's current state.
async fn assert_all_refused(
    fixture: &mut Fixture,
    session: &ActiveSession,
    result: &AuthenticationResult,
    expected: PasskeyRejection,
) {
    let before = fixture.passkey_ids().await;
    let store = &fixture.store;
    let outcome = store.accept_verification(session, result).await;
    assert_eq!(outcome, Ok(Err(expected)));
    let new = fixture.passkey(C);
    let outcome = store.add_passkey(session, fixture.a, &new).await;
    assert_eq!(outcome, Ok(Err(expected)));
    let target = before[1];
    let outcome = store.remove_passkey(session, target, result).await;
    assert_eq!(outcome, Ok(Err(expected)));
    let outcome = store.remove_passkey(session, Uuid::new_v4(), result).await;
    assert_eq!(outcome, Ok(Err(expected)));
    assert_eq!(fixture.passkey_ids().await, before);
    let rows = passkey_audit_rows(&mut fixture.raw).await;
    let last = &rows[rows.len() - 4..];
    assert_eq!(last[0], fixture.row("passkey_add", None, Some(expected)));
    assert_eq!(last[1], fixture.row("passkey_add", None, Some(expected)));
    let denied = |id| fixture.row("passkey_remove", id, Some(expected));
    assert_eq!(last[2], denied(Some(target)));
    assert_eq!(last[3], denied(None));
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_dead_session_or_account_refuses_every_change() {
    let mut fixture = Fixture::new().await;
    let member = fixture.member;
    fixture.insert_passkey(B).await;
    let (session, _) = fixture.sign_in(member, A).await;
    let result = fixture.assertion(member, A, 0).await;
    let (idle, absolute) = (SESSION_IDLE_SECS, SESSION_ABSOLUTE_SECS);
    let dead = [
        "ended_at = clock_timestamp()".to_owned(),
        format!("last_used_at = clock_timestamp() - make_interval(secs => {idle})"),
        format!("authenticated_at = clock_timestamp() - make_interval(secs => {absolute})"),
    ];
    for change in dead {
        let sql = format!("UPDATE sso_sessions SET {change}");
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&mut fixture.raw)
            .await
            .expect("age");
        let ended = PasskeyRejection::SessionEnded;
        assert_all_refused(&mut fixture, &session, &result, ended).await;
        execute(
            &mut fixture.raw,
            "UPDATE sso_sessions SET ended_at = NULL, \
             authenticated_at = clock_timestamp(), last_used_at = clock_timestamp()",
        )
        .await;
    }
    execute(&mut fixture.raw, "UPDATE accounts SET status = 'disabled'").await;
    assert_all_refused(&mut fixture, &session, &result, NOT_ACTIVE).await;
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn an_addition_needs_its_confirming_passkey_to_remain() {
    let mut fixture = Fixture::new().await;
    let member = fixture.member;
    let b = fixture.insert_passkey(B).await;
    let (session, _) = fixture.sign_in(member, A).await;
    let by_b = fixture.assertion(member, B, 0).await;
    let by_a = fixture.assertion(member, A, 0).await;
    let verified = fixture.store.accept_verification(&session, &by_b).await;
    assert_eq!(verified, Ok(Ok(b)));
    assert_removed(fixture.store.remove_passkey(&session, b, &by_a).await);

    let new = fixture.passkey(C);
    let outcome = fixture.store.add_passkey(&session, b, &new).await;
    assert_eq!(outcome, Ok(Err(REMOVED)));
    assert_eq!(fixture.passkey_ids().await, [fixture.a]);
    let rows = passkey_audit_rows(&mut fixture.raw).await;
    let expected = fixture.row("passkey_add", None, Some(REMOVED));
    assert_eq!(rows.last(), Some(&expected));
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn the_verification_counter_is_stored() {
    let mut fixture = Fixture::new().await;
    let member = fixture.member;
    let (session, _) = fixture.sign_in(member, A).await;
    let result = fixture.assertion(member, A, 5).await;
    let outcome = fixture.store.accept_verification(&session, &result).await;
    assert_eq!(outcome, Ok(Ok(fixture.a)));
    assert_eq!(fixture.state().await.0[0].1, 5);

    let regressed = PasskeyRejection::Verification(SignInRejection::CounterRegressed);
    let outcome = fixture.store.accept_verification(&session, &result).await;
    assert_eq!(outcome, Ok(Err(regressed)));
    let rows = passkey_audit_rows(&mut fixture.raw).await;
    let expected = [fixture.row("passkey_add", None, Some(regressed))];
    assert_eq!(rows, expected, "a success writes no row");
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_failed_audit_insert_changes_nothing() {
    let mut fixture = Fixture::new().await;
    let member = fixture.member;
    let b = fixture.insert_passkey(B).await;
    let (session, _) = fixture.sign_in(member, A).await;
    fixture.sign_in(member, A).await;
    let by_a = fixture.assertion(member, A, 9).await;
    let before = fixture.state().await;
    execute(
        &mut fixture.raw,
        "ALTER TABLE audit_events ADD CONSTRAINT no_passkey \
         CHECK (operation NOT IN ('passkey_add', 'passkey_remove')) NOT VALID",
    )
    .await;

    let new = fixture.passkey(C);
    let added = fixture.store.add_passkey(&session, fixture.a, &new).await;
    assert!(added.is_err());
    let removed = fixture.store.remove_passkey(&session, b, &by_a).await;
    assert!(removed.is_err());
    assert_eq!(fixture.state().await, before);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn passkey_migration_keeps_existing_rows() {
    const ROWS: &str = "SELECT (to_jsonb(p) - 'last_used_at')::text FROM passkeys p \
         UNION ALL SELECT (to_jsonb(s) - 'client')::text FROM sso_sessions s \
         UNION ALL SELECT (to_jsonb(e) - 'passkey_id' - 'session_id' - 'group_id' \
         - 'application_id' - 'theme_id')::text FROM audit_events e ORDER BY 1";
    let database = TestDatabase::create().await;
    let mut raw = database.raw().await;
    let migrator = sqlx::migrate!();
    migrator.run_to(5, &mut raw).await.expect("migrate to 5");
    execute(
        &mut raw,
        "WITH account AS (INSERT INTO accounts (username, status, activated_at) \
         VALUES ('test-member', 'active', now()) RETURNING id), \
         passkey AS (INSERT INTO passkeys (account_id, credential_id, credential) \
         SELECT id, 'synthetic', '{}' FROM account) \
         INSERT INTO sso_sessions (account_id, token_hash) \
         SELECT id, sha256('synthetic') FROM account; \
         INSERT INTO audit_events (operation, outcome, actor_kind) \
         VALUES ('account_disable', 'success', 'operator')",
    )
    .await;
    let before: Vec<String> = sqlx::query_scalar(ROWS)
        .fetch_all(&mut raw)
        .await
        .expect("rows");
    database.store().await.migrate().await.expect("migrate");
    let after: Vec<String> = sqlx::query_scalar(ROWS)
        .fetch_all(&mut raw)
        .await
        .expect("rows");
    assert_eq!(before.len(), 3);
    assert_eq!(after, before);
    let filled: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(last_used_at) FROM passkeys) \
         + (SELECT count(passkey_id) FROM audit_events)",
    )
    .fetch_one(&mut raw)
    .await
    .expect("new columns");
    assert_eq!(filled, 0);
    execute(
        &mut raw,
        "INSERT INTO audit_events (operation, outcome, actor_kind) VALUES \
         ('passkey_add', 'success', 'operator'), ('passkey_remove', 'success', 'operator')",
    )
    .await;
    let bogus = sqlx::raw_sql(
        "INSERT INTO audit_events (operation, outcome, actor_kind) \
         VALUES ('passkey_rename', 'success', 'operator')",
    );
    assert!(bogus.execute(&mut raw).await.is_err());
    drop(raw);
    database.drop_database().await;
}

async fn blocked(probe: &mut PgConnection, calls: i64) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let waiting: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity \
                 WHERE datname = current_database() AND wait_event_type = 'Lock'",
            )
            .fetch_one(&mut *probe)
            .await
            .expect("activity");
            if waiting >= calls {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the calls wait for the account lock");
}

/// Starts `first`, then `second`, while the account row is held, so that they run in that order.
async fn race<T: Send + 'static, U: Send + 'static>(
    fixture: &Fixture,
    first: impl Future<Output = T> + Send + 'static,
    second: impl Future<Output = U> + Send + 'static,
) -> (T, U) {
    let mut holder = fixture.database.raw().await;
    let mut held = holder.begin().await.expect("begin");
    sqlx::query("SELECT id FROM accounts WHERE id = $1 FOR UPDATE")
        .bind(fixture.member)
        .execute(&mut *held)
        .await
        .expect("hold the account");
    let mut probe = fixture.database.raw().await;
    let first = tokio::spawn(first);
    blocked(&mut probe, 1).await;
    let second = tokio::spawn(second);
    blocked(&mut probe, 2).await;
    held.commit().await.expect("release");
    (first.await.expect("join"), second.await.expect("join"))
}

fn removal(
    fixture: &Fixture,
    session: &ActiveSession,
    target: Uuid,
    result: AuthenticationResult,
) -> impl Future<Output = Result<Result<(), PasskeyRejection>, DependencyError>> + Send + 'static {
    let (store, session) = (fixture.store.clone(), session.clone());
    async move { store.remove_passkey(&session, target, &result).await }
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn two_opposite_removals_leave_one_passkey() {
    let mut fixture = Fixture::new().await;
    let member = fixture.member;
    let b = fixture.insert_passkey(B).await;
    let (session, _) = fixture.sign_in(member, A).await;
    let by_a = fixture.assertion(member, A, 0).await;
    let by_b = fixture.assertion(member, B, 0).await;

    let remove_b = removal(&fixture, &session, b, by_a);
    let remove_a = removal(&fixture, &session, fixture.a, by_b);
    let (first, second) = race(&fixture, remove_b, remove_a).await;
    assert_eq!(first, Ok(Ok(())));
    assert_eq!(second, Ok(Err(PasskeyRejection::LastPasskey)));
    assert_eq!(fixture.passkey_ids().await, [fixture.a]);
    fixture.drop_database().await;
}

async fn assert_disabled(fixture: &mut Fixture, passkeys: usize) {
    let status: String = sqlx::query_scalar("SELECT status FROM accounts WHERE id = $1")
        .bind(fixture.member)
        .fetch_one(&mut fixture.raw)
        .await
        .expect("status");
    assert_eq!(status, "disabled");
    assert_eq!(fixture.passkey_ids().await.len(), passkeys);
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn an_addition_racing_a_disable() {
    for disable_first in [true, false] {
        let mut fixture = Fixture::new().await;
        let (admin, member, a) = (fixture.admin, fixture.member, fixture.a);
        let (session, _) = fixture.sign_in(member, A).await;
        let new = fixture.passkey(C);
        let store = fixture.store.clone();
        let add = async move { store.add_passkey(&session, a, &new).await };
        let store = fixture.store.clone();
        let disable = async move { store.disable_account(admin, member).await };

        let (added, disabled) = if disable_first {
            let (disabled, added) = race(&fixture, disable, add).await;
            (added, disabled)
        } else {
            race(&fixture, add, disable).await
        };
        assert!(matches!(disabled, Ok(Ok(_))), "{disabled:?}");
        if disable_first {
            assert_eq!(added, Ok(Err(NOT_ACTIVE)));
        } else {
            assert!(matches!(added, Ok(Ok(_))), "{added:?}");
        }
        assert_disabled(&mut fixture, if disable_first { 1 } else { 2 }).await;
        fixture.drop_database().await;
    }
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_removal_racing_a_disable() {
    for disable_first in [true, false] {
        let mut fixture = Fixture::new().await;
        let (admin, member) = (fixture.admin, fixture.member);
        let b = fixture.insert_passkey(B).await;
        let (session, _) = fixture.sign_in(member, A).await;
        let by_a = fixture.assertion(member, A, 0).await;
        let remove = removal(&fixture, &session, b, by_a);
        let store = fixture.store.clone();
        let disable = async move { store.disable_account(admin, member).await };

        let (removed, disabled) = if disable_first {
            let (disabled, removed) = race(&fixture, disable, remove).await;
            (removed, disabled)
        } else {
            race(&fixture, remove, disable).await
        };
        assert!(matches!(disabled, Ok(Ok(_))), "{disabled:?}");
        let expected = if disable_first {
            Err(NOT_ACTIVE)
        } else {
            Ok(())
        };
        assert_eq!(removed, Ok(expected));
        assert_disabled(&mut fixture, if disable_first { 2 } else { 1 }).await;
        fixture.drop_database().await;
    }
}
