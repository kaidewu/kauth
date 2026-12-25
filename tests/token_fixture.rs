mod common;

use common::{AccessAuditRow, TestDatabase, access_audit_rows, execute};
use kauth::domain::{
    AccessDenial, ActiveSession, ApplicationName, AuditReason, AuthorizationDecision,
    AuthorizationRequest, BrowserToken, Callbacks, ExchangeRejection, GroupName, IdentityGrant,
    TokenPurpose, TokenRequest,
};
use kauth::storage::{DependencyError, ExchangeDecision, PostgresStore};
use sqlx::{Connection, PgConnection};
use uuid::Uuid;

const ADMIN: Uuid = Uuid::from_u128(1);
const MEMBER: Uuid = Uuid::from_u128(2);
const CALLBACK: &str = "https://app-one.kauth.test/cb";

struct Session {
    token: [u8; 32],
    id: Uuid,
}

/// An authorized code of MEMBER and the session behind it.
struct Code {
    hash: [u8; 32],
    session: Uuid,
}

struct Fixture {
    database: TestDatabase,
    store: PostgresStore,
    raw: PgConnection,
    acting: ActiveSession,
    group: Uuid,
    application: Uuid,
    other_application: Uuid,
}

fn hash(purpose: TokenPurpose) -> [u8; 32] {
    BrowserToken::generate().expect("token").hash(purpose)
}

fn request() -> TokenRequest {
    TokenRequest {
        code: None,
        callback: CALLBACK.to_owned(),
        challenge: [9; 32],
    }
}

async fn open_session(raw: &mut PgConnection, account: Uuid) -> Session {
    let token = hash(TokenPurpose::Session);
    let id = sqlx::query_scalar(
        "INSERT INTO sso_sessions (account_id, token_hash) VALUES ($1, $2) RETURNING id",
    )
    .bind(account)
    .bind(token.as_slice())
    .fetch_one(raw)
    .await
    .expect("session");
    Session { token, id }
}

impl Fixture {
    /// MEMBER is in the one group allowed on the first of two applications.
    async fn new() -> Self {
        let database = TestDatabase::create().await;
        let store = database.store().await;
        store.migrate().await.expect("migrate");
        let mut raw = database.raw().await;
        execute(
            &mut raw,
            "INSERT INTO accounts (id, username, status, is_administrator, activated_at) VALUES \
             ('00000000-0000-0000-0000-000000000001', 'test-admin', 'active', true, now()), \
             ('00000000-0000-0000-0000-000000000002', 'test-member', 'active', false, now())",
        )
        .await;
        let admin = open_session(&mut raw, ADMIN).await;
        let acting = store.use_session(&admin.token).await.expect("use");
        let acting = acting.expect("live session");
        let name = GroupName::parse("test-group").expect("synthetic group name");
        let group = store.create_group(&acting, &name).await;
        let group = group.expect("create").expect("accepted").id;
        let added = store.add_group_member(&acting, group, MEMBER).await;
        assert_eq!(added, Ok(Ok(true)));
        let callbacks = Callbacks::parse(&[CALLBACK]).expect("synthetic callbacks");
        let mut applications = Vec::new();
        for (name, secret) in [("test-wiki", [7; 32]), ("test-notes", [8; 32])] {
            let name = ApplicationName::parse(name).expect("synthetic application name");
            let registered = store
                .register_application(&acting, &name, &callbacks, &secret)
                .await;
            applications.push(registered.expect("register").expect("accepted").id);
        }
        let added = store
            .add_application_group(&acting, applications[0], group)
            .await;
        assert_eq!(added, Ok(Ok(true)));
        Self {
            database,
            store,
            raw,
            acting,
            group,
            application: applications[0],
            other_application: applications[1],
        }
    }

    async fn code(&mut self) -> Code {
        let session = open_session(&mut self.raw, MEMBER).await;
        let hash = hash(TokenPurpose::AuthorizationCode);
        let authorization = AuthorizationRequest {
            application_id: self.application,
            callback: CALLBACK.to_owned(),
            state: "test-state".to_owned(),
            nonce: Some("test-nonce".to_owned()),
            code_challenge: [9; 32],
            prompt_none: false,
            max_age: None,
        };
        let decision = self
            .store
            .authorize(&session.token, &authorization, &hash)
            .await;
        assert_eq!(decision, Ok(AuthorizationDecision::Granted));
        Code {
            hash,
            session: session.id,
        }
    }

    async fn exchange(&self, code: &Code) -> Result<ExchangeDecision, DependencyError> {
        self.store
            .exchange_code(self.application, Some(&code.hash), &request())
            .await
    }

    async fn granted(&self, code: &Code) -> IdentityGrant {
        match self.exchange(code).await {
            Ok(ExchangeDecision::Granted(grant)) => grant,
            other => panic!("{other:?}"),
        }
    }

    /// The audit rows written after the first `mark`.
    async fn rows_since(&mut self, mark: usize) -> Vec<AccessAuditRow> {
        access_audit_rows(&mut self.raw).await.split_off(mark)
    }

    async fn mark(&mut self) -> usize {
        access_audit_rows(&mut self.raw).await.len()
    }

    async fn unused(&mut self, code: &Code) -> bool {
        sqlx::query_scalar(
            "SELECT consumed_at IS NULL FROM authorization_codes WHERE code_hash = $1",
        )
        .bind(code.hash.as_slice())
        .fetch_one(&mut self.raw)
        .await
        .expect("code")
    }

    /// Moves the decision `seconds` into the past.
    async fn age(&mut self, code: &Code, seconds: f64) {
        sqlx::query(
            "UPDATE authorization_codes SET decided_at = \
             clock_timestamp() - make_interval(secs => $2) WHERE code_hash = $1",
        )
        .bind(code.hash.as_slice())
        .bind(seconds)
        .execute(&mut self.raw)
        .await
        .expect("age");
    }

    async fn drop_database(self) {
        drop((self.store, self.raw));
        self.database.drop_database().await;
    }
}

fn row(
    operation: &str,
    account: Option<Uuid>,
    application: Uuid,
    reason: Option<&str>,
) -> AccessAuditRow {
    let outcome = if reason.is_some() {
        "denied"
    } else {
        "success"
    };
    let actor = if account.is_some() {
        "account"
    } else {
        "unauthenticated"
    };
    (
        operation.to_owned(),
        outcome.to_owned(),
        actor.to_owned(),
        account,
        account,
        Some(application),
        None,
        reason.map(str::to_owned),
    )
}

fn refused(
    account_id: Option<Uuid>,
    reason: ExchangeRejection,
) -> Result<ExchangeDecision, DependencyError> {
    Ok(ExchangeDecision::Refused {
        account_id,
        reason: AuditReason::Exchange(reason),
    })
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_refused_exchange_is_audited_and_leaves_the_code_usable() {
    use ExchangeRejection as R;

    let mut fixture = Fixture::new().await;
    let code = fixture.code().await;
    let (app, other) = (fixture.application, fixture.other_application);
    let unknown = hash(TokenPurpose::AuthorizationCode);
    let mut callback = request();
    callback.callback = format!("{CALLBACK}/other");
    let mut verifier = request();
    verifier.challenge = [1; 32];
    let cases = [
        (app, Some(unknown), request(), None, R::UnknownCode),
        (app, None, request(), None, R::UnknownCode),
        (other, Some(code.hash), request(), None, R::UnknownCode),
        (
            app,
            Some(code.hash),
            callback,
            Some(MEMBER),
            R::CallbackMismatch,
        ),
        (
            app,
            Some(code.hash),
            verifier,
            Some(MEMBER),
            R::VerifierMismatch,
        ),
    ];
    for (client, hash, request, account, reason) in cases {
        let mark = fixture.mark().await;
        let decision = fixture
            .store
            .exchange_code(client, hash.as_ref(), &request)
            .await;
        assert_eq!(decision, refused(account, reason));
        let expected = row("token_exchange", account, client, Some(reason.as_str()));
        assert_eq!(fixture.rows_since(mark).await, [expected], "{reason:?}");
        assert!(fixture.unused(&code).await);
    }
    let mark = fixture.mark().await;
    assert_eq!(fixture.granted(&code).await.account_id, MEMBER);
    assert_eq!(
        fixture.rows_since(mark).await,
        [
            row("application_access", Some(MEMBER), app, None),
            row("token_exchange", Some(MEMBER), app, None),
        ]
    );

    assert_eq!(
        fixture.store.authenticate_application(app, &[7; 32]).await,
        Ok(true)
    );
    for (client, secret) in [(app, [8; 32]), (other, [7; 32]), (Uuid::nil(), [7; 32])] {
        let known = fixture
            .store
            .authenticate_application(client, &secret)
            .await;
        assert_eq!(known, Ok(false));
    }
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_code_works_once_for_sixty_seconds_and_states_database_times() {
    let mut fixture = Fixture::new().await;
    let code = fixture.code().await;
    // Fractions above .5, so that rounding instead of flooring shows.
    execute(
        &mut fixture.raw,
        "UPDATE authorization_codes SET \
         decided_at = date_trunc('second', clock_timestamp()) - interval '29.3 seconds'",
    )
    .await;
    execute(
        &mut fixture.raw,
        "UPDATE sso_sessions SET \
         authenticated_at = date_trunc('second', clock_timestamp()) - interval '3599.3 seconds'",
    )
    .await;
    let (decided, authenticated, before): (i64, i64, i64) = sqlx::query_as(
        "SELECT floor(extract(epoch FROM c.decided_at))::bigint, \
         floor(extract(epoch FROM s.authenticated_at))::bigint, \
         floor(extract(epoch FROM clock_timestamp()))::bigint \
         FROM authorization_codes c JOIN sso_sessions s ON s.id = c.session_id",
    )
    .fetch_one(&mut fixture.raw)
    .await
    .expect("times");
    let grant = fixture.granted(&code).await;
    assert_eq!(grant.expires_at, decided + 300);
    assert_eq!(grant.auth_time, authenticated);
    assert!((before..=before + 5).contains(&grant.issued_at));
    assert_eq!(grant.nonce.as_deref(), Some("test-nonce"));
    assert!(!format!("{grant:?}").contains("test-nonce"));

    let mark = fixture.mark().await;
    let used = refused(Some(MEMBER), ExchangeRejection::CodeUsed);
    assert_eq!(fixture.exchange(&code).await, used);
    let app = fixture.application;
    let expected = row("token_exchange", Some(MEMBER), app, Some("code_used"));
    assert_eq!(fixture.rows_since(mark).await, [expected]);

    let code = fixture.code().await;
    fixture.age(&code, 60.0).await;
    let expired = refused(Some(MEMBER), ExchangeRejection::CodeExpired);
    assert_eq!(fixture.exchange(&code).await, expired);
    fixture.age(&code, 50.0).await;
    fixture.granted(&code).await;
    fixture.drop_database().await;
}

/// `wait_for_lock_wait` returns at the first waiter.
async fn wait_for_two_lock_waits(probe: &mut PgConnection) {
    let poll = async {
        loop {
            let waiting: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity \
                 WHERE datname = current_database() AND wait_event_type = 'Lock'",
            )
            .fetch_one(&mut *probe)
            .await
            .expect("activity");
            if waiting >= 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(5), poll)
        .await
        .expect("two lock waits");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn concurrent_exchanges_succeed_once() {
    let mut fixture = Fixture::new().await;
    let code = fixture.code().await;
    let mark = fixture.mark().await;
    let mut held = fixture.database.raw().await;
    let mut tx = held.begin().await.expect("begin");
    execute(
        &mut tx,
        "SELECT 1 FROM accounts WHERE username = 'test-member' FOR UPDATE",
    )
    .await;
    let spawn = || {
        let (store, app, hash) = (fixture.store.clone(), fixture.application, code.hash);
        tokio::spawn(async move { store.exchange_code(app, Some(&hash), &request()).await })
    };
    let (first, second) = (spawn(), spawn());
    wait_for_two_lock_waits(&mut fixture.raw).await;
    tx.commit().await.expect("commit");
    let mut decisions = [first.await.expect("join"), second.await.expect("join")];
    decisions.sort_by_key(|decision| !matches!(decision, Ok(ExchangeDecision::Granted(_))));
    assert!(matches!(decisions[0], Ok(ExchangeDecision::Granted(_))));
    assert_eq!(
        decisions[1],
        refused(Some(MEMBER), ExchangeRejection::CodeUsed)
    );
    let app = fixture.application;
    assert_eq!(
        fixture.rows_since(mark).await,
        [
            row("application_access", Some(MEMBER), app, None),
            row("token_exchange", Some(MEMBER), app, None),
            row("token_exchange", Some(MEMBER), app, Some("code_used")),
        ]
    );
    drop(held);
    fixture.drop_database().await;
}

/// Both rows of a denial, and a code left as it was.
async fn assert_denied(fixture: &mut Fixture, code: &Code, mark: usize, denial: AccessDenial) {
    let app = fixture.application;
    let reason = Some(denial.as_str());
    assert_eq!(
        fixture.rows_since(mark).await,
        [
            row("application_access", Some(MEMBER), app, reason),
            row("token_exchange", Some(MEMBER), app, reason),
        ]
    );
    assert!(fixture.unused(code).await);
}

fn denial(denial: AccessDenial) -> Result<ExchangeDecision, DependencyError> {
    Ok(ExchangeDecision::Refused {
        account_id: Some(MEMBER),
        reason: AuditReason::Access(denial),
    })
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn access_lost_after_the_authorization_denies_the_exchange() {
    let mut fixture = Fixture::new().await;
    let (store, acting) = (fixture.store.clone(), fixture.acting.clone());
    let (group, app) = (fixture.group, fixture.application);
    let no_group = AccessDenial::NoAllowedGroup;

    let code = fixture.code().await;
    let removed = store.remove_group_member(&acting, group, MEMBER).await;
    assert_eq!(removed, Ok(Ok(true)));
    let mark = fixture.mark().await;
    assert_eq!(fixture.exchange(&code).await, denial(no_group));
    assert_denied(&mut fixture, &code, mark, no_group).await;
    let added = store.add_group_member(&acting, group, MEMBER).await;
    assert_eq!(added, Ok(Ok(true)));

    let code = fixture.code().await;
    let removed = store.remove_application_group(&acting, app, group).await;
    assert_eq!(removed, Ok(Ok(true)));
    let mark = fixture.mark().await;
    assert_eq!(fixture.exchange(&code).await, denial(no_group));
    assert_denied(&mut fixture, &code, mark, no_group).await;
    let added = store.add_application_group(&acting, app, group).await;
    assert_eq!(added, Ok(Ok(true)));

    // The removal commits while the exchange waits for the account.
    let code = fixture.code().await;
    let mark = fixture.mark().await;
    let mut held = fixture.database.raw().await;
    let mut tx = held.begin().await.expect("begin");
    execute(
        &mut tx,
        "SELECT 1 FROM accounts WHERE username = 'test-member' FOR UPDATE",
    )
    .await;
    execute(&mut tx, "DELETE FROM group_members").await;
    let (waiting_store, hash) = (store.clone(), code.hash);
    let waiting = tokio::spawn(async move {
        waiting_store
            .exchange_code(app, Some(&hash), &request())
            .await
    });
    common::wait_for_lock_wait(&mut fixture.raw).await;
    tx.commit().await.expect("commit");
    assert_eq!(waiting.await.expect("join"), denial(no_group));
    assert_denied(&mut fixture, &code, mark, no_group).await;
    let added = store.add_group_member(&acting, group, MEMBER).await;
    assert_eq!(added, Ok(Ok(true)));

    let code = fixture.code().await;
    let disabled = store.disable_account(ADMIN, MEMBER).await;
    assert!(disabled.expect("disable").is_ok());
    let mark = fixture.mark().await;
    let not_active = AccessDenial::AccountNotActive;
    assert_eq!(fixture.exchange(&code).await, denial(not_active));
    assert_denied(&mut fixture, &code, mark, not_active).await;
    drop(held);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn an_ended_session_refuses_the_exchange() {
    let mut fixture = Fixture::new().await;
    let app = fixture.application;
    for lapse in [
        // Sign-out and revocation both set `ended_at`.
        "UPDATE sso_sessions SET ended_at = clock_timestamp() WHERE id = $1",
        "UPDATE sso_sessions SET authenticated_at = clock_timestamp() - interval '400 days' \
         WHERE id = $1",
        "UPDATE sso_sessions SET last_used_at = clock_timestamp() - interval '400 days' \
         WHERE id = $1",
    ] {
        let code = fixture.code().await;
        sqlx::query(lapse)
            .bind(code.session)
            .execute(&mut fixture.raw)
            .await
            .expect("lapse");
        let mark = fixture.mark().await;
        let ended = refused(Some(MEMBER), ExchangeRejection::SessionEnded);
        assert_eq!(fixture.exchange(&code).await, ended, "{lapse}");
        let expected = row("token_exchange", Some(MEMBER), app, Some("session_ended"));
        assert_eq!(fixture.rows_since(mark).await, [expected]);
        assert!(fixture.unused(&code).await);
    }
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_failed_audit_insert_leaves_the_code_unused() {
    let mut fixture = Fixture::new().await;
    let code = fixture.code().await;
    let mark = fixture.mark().await;
    execute(
        &mut fixture.raw,
        "ALTER TABLE audit_events ADD CONSTRAINT blocked \
         CHECK (operation <> 'token_exchange') NOT VALID",
    )
    .await;
    assert_eq!(fixture.exchange(&code).await, Err(DependencyError::Other));
    assert!(fixture.unused(&code).await);
    assert!(fixture.rows_since(mark).await.is_empty());
    execute(
        &mut fixture.raw,
        "ALTER TABLE audit_events DROP CONSTRAINT blocked",
    )
    .await;
    fixture.granted(&code).await;
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn the_token_migration_keeps_existing_audit_rows() {
    let database = TestDatabase::create().await;
    let mut raw = database.raw().await;
    let migrator = sqlx::migrate!();
    migrator.run_to(12, &mut raw).await.expect("migrate to 12");
    execute(
        &mut raw,
        "INSERT INTO audit_events (operation, outcome, actor_kind) \
         VALUES ('application_access', 'success', 'unauthenticated')",
    )
    .await;
    let store = database.store().await;
    store.migrate().await.expect("migrate");
    execute(
        &mut raw,
        "INSERT INTO audit_events (operation, outcome, actor_kind) \
         VALUES ('token_exchange', 'success', 'unauthenticated')",
    )
    .await;
    assert_eq!(common::count(&mut raw, "audit_events").await, 2);
    drop((store, raw));
    database.drop_database().await;
}
