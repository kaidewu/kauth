mod common;

use common::assertion::{Assertion, USER_PRESENT_AND_VERIFIED};
use common::attestation::register;
use common::http::{ORIGIN, RP_ID};
use common::{AccessAuditRow, TestDatabase, access_audit_rows, execute, wait_for_lock_wait};
use kauth::domain::{
    AccessDenial, ActiveSession, ApplicationName, AuditReason, AuthorizationDecision,
    AuthorizationRequest, BrowserToken, Callbacks, Email, ExchangeRejection, GroupName,
    IdentityGrant, PublicOrigin, RenewalRejection, Scopes, TokenPurpose, TokenRequest, Username,
    relying_party,
};
use kauth::storage::{DependencyError, ExchangeDecision, PostgresStore};
use sqlx::types::Json;
use sqlx::{Connection, PgConnection};
use uuid::Uuid;
use webauthn_rs::Webauthn;
use webauthn_rs::prelude::{AuthenticationResult, Passkey};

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
    /// The cookie hash of that session.
    cookie: [u8; 32],
}

/// The hash of a refresh token and the session it belongs to.
struct Refresh {
    hash: [u8; 32],
    session: Uuid,
    cookie: [u8; 32],
}

fn refresh_hash() -> [u8; 32] {
    hash(TokenPurpose::RefreshToken)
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
                .register_application(&acting, &name, &callbacks, &Default::default(), &secret)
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
        self.code_for(&session, self.application).await
    }

    async fn code_for(&self, session: &Session, application: Uuid) -> Code {
        let hash = hash(TokenPurpose::AuthorizationCode);
        let authorization = AuthorizationRequest {
            application_id: application,
            callback: CALLBACK.to_owned(),
            state: "test-state".to_owned(),
            nonce: Some("test-nonce".to_owned()),
            code_challenge: [9; 32],
            prompt_none: false,
            max_age: None,
            scopes: Scopes {
                profile: true,
                email: true,
                groups: true,
                offline_access: true,
            },
        };
        let decision = self
            .store
            .authorize(&session.token, &authorization, &hash)
            .await;
        assert_eq!(decision, Ok(AuthorizationDecision::Granted));
        Code {
            hash,
            session: session.id,
            cookie: session.token,
        }
    }

    async fn exchange(&self, code: &Code) -> Result<ExchangeDecision, DependencyError> {
        self.store
            .exchange_code(
                self.application,
                Some(&code.hash),
                &request(),
                &refresh_hash(),
            )
            .await
    }

    /// Exchanges the code and returns the refresh token that it gave.
    async fn refresh_of(&self, code: &Code, application: Uuid) -> Refresh {
        let hash = refresh_hash();
        let decision = self
            .store
            .exchange_code(application, Some(&code.hash), &request(), &hash)
            .await;
        assert!(
            matches!(decision, Ok(ExchangeDecision::Granted(_))),
            "{decision:?}"
        );
        Refresh {
            hash,
            session: code.session,
            cookie: code.cookie,
        }
    }

    async fn refresh(&mut self) -> Refresh {
        let code = self.code().await;
        self.refresh_of(&code, self.application).await
    }

    async fn renew(&self, token: &Refresh) -> Result<ExchangeDecision, DependencyError> {
        self.store
            .renew(self.application, Some(&token.hash), None)
            .await
    }

    async fn renewed(&self, token: &Refresh) -> IdentityGrant {
        match self.renew(token).await {
            Ok(ExchangeDecision::Granted(grant)) => grant,
            other => panic!("{other:?}"),
        }
    }

    /// Sets how long ago the person signed in and last used the session, in seconds.
    async fn age_session(&mut self, session: Uuid, signed_in: f64, used: f64) {
        sqlx::query(
            "UPDATE sso_sessions SET \
             authenticated_at = clock_timestamp() - make_interval(secs => $2), \
             last_used_at = clock_timestamp() - make_interval(secs => $3) WHERE id = $1",
        )
        .bind(session)
        .bind(signed_in)
        .bind(used)
        .execute(&mut self.raw)
        .await
        .expect("age session");
    }

    async fn last_used(&mut self, session: Uuid) -> String {
        sqlx::query_scalar("SELECT last_used_at::text FROM sso_sessions WHERE id = $1")
            .bind(session)
            .fetch_one(&mut self.raw)
            .await
            .expect("last use")
    }

    async fn tokens(&mut self) -> i64 {
        common::count(&mut self.raw, "refresh_tokens").await
    }

    async fn member_in_group(&mut self, inside: bool) {
        let (store, group) = (&self.store, self.group);
        let changed = if inside {
            store.add_group_member(&self.acting, group, MEMBER).await
        } else {
            store.remove_group_member(&self.acting, group, MEMBER).await
        };
        assert_eq!(changed, Ok(Ok(true)));
    }

    /// Allows a new group of MEMBER on `application`.
    async fn second_group(&mut self, application: Uuid) -> Uuid {
        let name = GroupName::parse("test-group-two").expect("synthetic group name");
        let group = self.store.create_group(&self.acting, &name).await;
        let group = group.expect("create").expect("accepted").id;
        let added = self.store.add_group_member(&self.acting, group, MEMBER);
        assert_eq!(added.await, Ok(Ok(true)));
        let added = self
            .store
            .add_application_group(&self.acting, application, group);
        assert_eq!(added.await, Ok(Ok(true)));
        group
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
            .exchange_code(client, hash.as_ref(), &request, &refresh_hash())
            .await;
        assert_eq!(decision, refused(account, reason));
        assert_eq!(fixture.tokens().await, 0);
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
    let printed = format!("{grant:?}");
    for secret in ["test-nonce", "test-member", "test-group"] {
        assert!(!printed.contains(secret), "{printed}");
    }

    let mark = fixture.mark().await;
    let used = refused(Some(MEMBER), ExchangeRejection::CodeUsed);
    assert_eq!(fixture.exchange(&code).await, used);
    let app = fixture.application;
    let expected = row("token_exchange", Some(MEMBER), app, Some("code_used"));
    assert_eq!(fixture.rows_since(mark).await, [expected]);

    // A used code does not revoke the refresh token that it gave.
    let code = fixture.code().await;
    let token = fixture.refresh_of(&code, app).await;
    assert_eq!(fixture.exchange(&code).await, used);
    fixture.renewed(&token).await;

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
        tokio::spawn(async move {
            store
                .exchange_code(app, Some(&hash), &request(), &refresh_hash())
                .await
        })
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
    assert_eq!(fixture.tokens().await, 1);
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
    assert_eq!(fixture.tokens().await, 0);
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
            .exchange_code(app, Some(&hash), &request(), &refresh_hash())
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

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_waiting_exchange_states_the_names_the_locks_decided() {
    let mut fixture = Fixture::new().await;
    let (store, acting) = (fixture.store.clone(), fixture.acting.clone());
    let (group, app) = (fixture.group, fixture.application);
    let name = GroupName::parse("test-group-two").expect("synthetic group name");
    let second = store.create_group(&acting, &name).await;
    let second = second.expect("create").expect("accepted").id;
    let added = store.add_group_member(&acting, second, MEMBER).await;
    assert_eq!(added, Ok(Ok(true)));
    let added = store.add_application_group(&acting, app, second).await;
    assert_eq!(added, Ok(Ok(true)));

    let code = fixture.code().await;
    let mut held = fixture.database.raw().await;
    let mut tx = held.begin().await.expect("begin");
    execute(
        &mut tx,
        "UPDATE accounts SET username = 'test-renamed', email = 'test-renamed@example.com' \
         WHERE username = 'test-member'",
    )
    .await;
    sqlx::query("DELETE FROM group_members WHERE group_id = $1")
        .bind(group)
        .execute(&mut *tx)
        .await
        .expect("remove");
    let hash = code.hash;
    let waiting = tokio::spawn(async move {
        store
            .exchange_code(app, Some(&hash), &request(), &refresh_hash())
            .await
    });
    common::wait_for_lock_wait(&mut fixture.raw).await;
    tx.commit().await.expect("commit");
    let Ok(ExchangeDecision::Granted(grant)) = waiting.await.expect("join") else {
        panic!("not granted");
    };
    assert_eq!(grant.account_id, MEMBER);
    assert_eq!(grant.session_id, code.session);
    assert_eq!(grant.username.as_str(), "test-renamed");
    let email = grant.email.as_ref().map(Email::as_str);
    assert_eq!(email, Some("test-renamed@example.com"));
    let groups: Vec<&str> = grant.groups.iter().map(GroupName::as_str).collect();
    assert_eq!(groups, ["test-group-two"]);
    drop(held);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_code_issued_before_scopes_counts_as_openid_only() {
    let database = TestDatabase::create().await;
    let mut raw = database.raw().await;
    let migrator = sqlx::migrate!();
    migrator.run_to(15, &mut raw).await.expect("migrate to 15");
    let application = Uuid::from_u128(3);
    let group = Uuid::from_u128(4);
    execute(
        &mut raw,
        "INSERT INTO accounts (id, username, status, is_administrator, activated_at) VALUES \
         ('00000000-0000-0000-0000-000000000002', 'test-member', 'active', false, now())",
    )
    .await;
    execute(
        &mut raw,
        "INSERT INTO groups (id, name) VALUES \
         ('00000000-0000-0000-0000-000000000004', 'test-group')",
    )
    .await;
    sqlx::query("INSERT INTO group_members (group_id, account_id) VALUES ($1, $2)")
        .bind(group)
        .bind(MEMBER)
        .execute(&mut raw)
        .await
        .expect("member");
    sqlx::query(
        "INSERT INTO applications (id, name, callbacks, secret_hash) \
         VALUES ($1, 'test-wiki', ARRAY[$2], $3)",
    )
    .bind(application)
    .bind(CALLBACK)
    .bind([7u8; 32].as_slice())
    .execute(&mut raw)
    .await
    .expect("application");
    sqlx::query("INSERT INTO application_groups (application_id, group_id) VALUES ($1, $2)")
        .bind(application)
        .bind(group)
        .execute(&mut raw)
        .await
        .expect("assignment");
    let session = open_session(&mut raw, MEMBER).await;
    let code = hash(TokenPurpose::AuthorizationCode);
    sqlx::query(
        "INSERT INTO authorization_codes (code_hash, account_id, application_id, session_id, \
         callback, code_challenge) VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(code.as_slice())
    .bind(MEMBER)
    .bind(application)
    .bind(session.id)
    .bind(CALLBACK)
    .bind([9u8; 32].as_slice())
    .execute(&mut raw)
    .await
    .expect("code");

    let store = database.store().await;
    store.migrate().await.expect("migrate");
    let decision = store
        .exchange_code(application, Some(&code), &request(), &refresh_hash())
        .await;
    let Ok(ExchangeDecision::Granted(grant)) = decision else {
        panic!("{decision:?}");
    };
    assert_eq!(grant.scopes.to_string(), "openid");
    assert_eq!(common::count(&mut raw, "refresh_tokens").await, 0);
    drop((store, raw));
    database.drop_database().await;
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
async fn a_reactivation_brings_back_no_code_or_token_from_before() {
    let mut fixture = Fixture::new().await;
    let code = fixture.code().await;
    let token = fixture.refresh().await;
    let before = fixture.renewed(&token).await;
    // Without a passkey the account would return as pending.
    execute(
        &mut fixture.raw,
        "INSERT INTO passkeys (account_id, credential_id, credential) \
         VALUES ('00000000-0000-0000-0000-000000000002', 'synthetic', '{}')",
    )
    .await;
    let disabled = fixture.store.disable_account(ADMIN, MEMBER).await;
    assert!(disabled.expect("disable").is_ok());
    let returned = fixture
        .store
        .reactivate_account(&fixture.acting, MEMBER)
        .await;
    assert!(returned.expect("reactivate").is_ok());

    let ended = refused(Some(MEMBER), ExchangeRejection::SessionEnded);
    assert_eq!(fixture.exchange(&code).await, ended);
    assert_eq!(fixture.renew(&token).await, no_renewal(ENDED));

    let code = fixture.code().await;
    let grant = fixture.granted(&code).await;
    assert_eq!(grant.groups, before.groups);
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
    assert_eq!(fixture.tokens().await, 0);
    execute(
        &mut fixture.raw,
        "ALTER TABLE audit_events DROP CONSTRAINT blocked",
    )
    .await;

    // A token that cannot be stored leaves the code unused too, and records no success.
    execute(
        &mut fixture.raw,
        "ALTER TABLE refresh_tokens ADD CONSTRAINT no_token CHECK (false) NOT VALID",
    )
    .await;
    assert_eq!(fixture.exchange(&code).await, Err(DependencyError::Other));
    assert!(fixture.unused(&code).await);
    assert!(fixture.rows_since(mark).await.is_empty());
    execute(
        &mut fixture.raw,
        "ALTER TABLE refresh_tokens DROP CONSTRAINT no_token",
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

const ENDED: AuditReason = AuditReason::Renewal(RenewalRejection::SessionEnded);
const NO_GROUP: AuditReason = AuditReason::Access(AccessDenial::NoAllowedGroup);
const NOT_ACTIVE: AuditReason = AuditReason::Access(AccessDenial::AccountNotActive);
const UNKNOWN: AuditReason = AuditReason::Renewal(RenewalRejection::UnknownToken);
const WIDE: &str = "openid profile email groups offline_access extra";

fn no_renewal(reason: AuditReason) -> Result<ExchangeDecision, DependencyError> {
    let account_id = (reason != UNKNOWN).then_some(MEMBER);
    Ok(ExchangeDecision::Refused { account_id, reason })
}

fn renewal_row(application: Uuid, reason: AuditReason) -> AccessAuditRow {
    let account = (reason != UNKNOWN).then_some(MEMBER);
    row("token_renewal", account, application, Some(reason.as_str()))
}

async fn seconds_of(raw: &mut PgConnection, column: &'static str, session: Uuid) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT floor(extract(epoch FROM {column}))::bigint FROM sso_sessions WHERE id = $1"
    )))
    .bind(session)
    .fetch_one(raw)
    .await
    .expect("session time")
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_renewal_states_the_current_person_and_leaves_no_event() {
    let mut fixture = Fixture::new().await;
    let second = fixture.second_group(fixture.application).await;
    execute(
        &mut fixture.raw,
        "UPDATE accounts SET email = 'test-member@example.com' WHERE username = 'test-member'",
    )
    .await;
    let token = fixture.refresh().await;
    // The clean-up deletes codes after a minute.
    execute(&mut fixture.raw, "DELETE FROM authorization_codes").await;
    fixture
        .age_session(token.session, 3.0 * 3600.0, 59.0 * 60.0)
        .await;
    let authenticated = seconds_of(&mut fixture.raw, "authenticated_at", token.session).await;
    let events = common::count(&mut fixture.raw, "audit_events").await;

    let grant = fixture.renewed(&token).await;
    let used = seconds_of(&mut fixture.raw, "last_used_at", token.session).await;
    assert_eq!(grant.account_id, MEMBER);
    assert_eq!(grant.session_id, token.session);
    assert_eq!(grant.nonce, None);
    assert_eq!(grant.auth_time, authenticated);
    assert_eq!(grant.issued_at, used);
    assert_eq!(grant.expires_at, used + 300);
    assert!(used - authenticated >= 3 * 3600 - 1);
    let unchanged = seconds_of(&mut fixture.raw, "authenticated_at", token.session).await;
    assert_eq!(unchanged, authenticated);
    assert_eq!(
        grant.scopes.to_string(),
        "openid profile email groups offline_access"
    );
    assert_eq!(grant.username.as_str(), "test-member");
    let email = grant.email.as_ref().map(Email::as_str);
    assert_eq!(email, Some("test-member@example.com"));
    let groups: Vec<&str> = grant.groups.iter().map(GroupName::as_str).collect();
    assert_eq!(groups, ["test-group", "test-group-two"]);
    let now = common::count(&mut fixture.raw, "audit_events").await;
    assert_eq!(now, events);
    // Idle for 59 minutes before the renewal, and usable for another hour after it.
    let idle: bool = sqlx::query_scalar(
        "SELECT clock_timestamp() - last_used_at < interval '5 seconds' \
         FROM sso_sessions WHERE id = $1",
    )
    .bind(token.session)
    .fetch_one(&mut fixture.raw)
    .await
    .expect("idle");
    assert!(idle);
    let session = fixture.store.use_session(&token.cookie).await;
    assert!(session.expect("use").is_some());

    execute(
        &mut fixture.raw,
        "UPDATE accounts SET username = 'test-renamed', email = NULL \
         WHERE username = 'test-member'",
    )
    .await;
    sqlx::query("DELETE FROM group_members WHERE group_id = $1")
        .bind(second)
        .execute(&mut fixture.raw)
        .await
        .expect("remove");
    let grant = fixture.renewed(&token).await;
    assert_eq!(grant.account_id, MEMBER);
    assert_eq!(grant.username.as_str(), "test-renamed");
    assert_eq!(grant.email, None);
    let groups: Vec<&str> = grant.groups.iter().map(GroupName::as_str).collect();
    assert_eq!(groups, ["test-group"]);
    fixture.drop_database().await;
}

/// Exactly one row, and the last use as it was.
async fn assert_refused(fixture: &mut Fixture, token: &Refresh, reason: AuditReason) {
    let before = fixture.last_used(token.session).await;
    let mark = fixture.mark().await;
    assert_eq!(fixture.renew(token).await, no_renewal(reason), "{reason:?}");
    let expected = renewal_row(fixture.application, reason);
    assert_eq!(fixture.rows_since(mark).await, [expected]);
    assert_eq!(fixture.last_used(token.session).await, before);
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn each_end_of_access_refuses_the_renewal_with_its_row() {
    let mut fixture = Fixture::new().await;
    let (store, acting) = (fixture.store.clone(), fixture.acting.clone());
    let (group, app) = (fixture.group, fixture.application);

    // Past the twelve hours by less than the ID token lives, and granted.
    let token = fixture.refresh().await;
    let (almost, over) = (12.0 * 3600.0 - 60.0, 12.0 * 3600.0 + 60.0);
    fixture.age_session(token.session, almost, 1.0).await;
    let grant = fixture.renewed(&token).await;
    assert_eq!(grant.expires_at - grant.issued_at, 300);
    for (signed_in, used) in [(61.0 * 60.0, 61.0 * 60.0), (over, 1.0)] {
        let token = fixture.refresh().await;
        fixture.age_session(token.session, signed_in, used).await;
        assert_refused(&mut fixture, &token, ENDED).await;
    }
    let cookie = fixture.store.use_session(&token.cookie).await;
    assert!(cookie.expect("use").is_some());
    fixture.age_session(token.session, over, 1.0).await;
    let cookie = fixture.store.use_session(&token.cookie).await;
    assert!(cookie.expect("use").is_none());

    let token = fixture.refresh().await;
    assert_eq!(store.end_session(&token.cookie).await, Ok(true));
    assert_refused(&mut fixture, &token, ENDED).await;

    let token = fixture.refresh().await;
    let revoked = store.revoke_session(&acting, MEMBER, token.session).await;
    assert_eq!(revoked, Ok(Ok(())));
    assert_refused(&mut fixture, &token, ENDED).await;
    // A new sign-in of the same person does not bring the old token back.
    let newer = fixture.refresh().await;
    fixture.renewed(&newer).await;
    assert_eq!(fixture.renew(&token).await, no_renewal(ENDED));

    let token = fixture.refresh().await;
    fixture.member_in_group(false).await;
    assert_refused(&mut fixture, &token, NO_GROUP).await;
    fixture.member_in_group(true).await;

    // A lost group wins over a wide scope, and an ended session over both.
    let token = fixture.refresh().await;
    fixture.member_in_group(false).await;
    let mark = fixture.mark().await;
    let decision = store.renew(app, Some(&token.hash), Some(WIDE)).await;
    assert_eq!(decision, no_renewal(NO_GROUP));
    assert_eq!(fixture.rows_since(mark).await, [renewal_row(app, NO_GROUP)]);
    assert_eq!(store.end_session(&token.cookie).await, Ok(true));
    let decision = store.renew(app, Some(&token.hash), Some(WIDE)).await;
    assert_eq!(decision, no_renewal(ENDED));
    fixture.member_in_group(true).await;

    let token = fixture.refresh().await;
    let removed = store.remove_application_group(&acting, app, group).await;
    assert_eq!(removed, Ok(Ok(true)));
    assert_refused(&mut fixture, &token, NO_GROUP).await;
    let added = store.add_application_group(&acting, app, group).await;
    assert_eq!(added, Ok(Ok(true)));

    // Nothing enables a disabled account again. Its sessions have ended too.
    let token = fixture.refresh().await;
    let other = fixture.refresh().await;
    let disabled = store.disable_account(ADMIN, MEMBER).await;
    assert!(disabled.expect("disable").is_ok());
    assert_refused(&mut fixture, &token, NOT_ACTIVE).await;
    assert_refused(&mut fixture, &other, NOT_ACTIVE).await;
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_known_token_is_recorded_once_for_each_reason() {
    let mut fixture = Fixture::new().await;
    let (store, app) = (fixture.store.clone(), fixture.application);
    let token = fixture.refresh().await;
    let mark = fixture.mark().await;
    let events = |rows: Vec<AccessAuditRow>| {
        rows.into_iter()
            .filter(|row| row.0 == "token_renewal")
            .collect::<Vec<_>>()
    };

    for _ in 0..2 {
        fixture.member_in_group(false).await;
        assert_eq!(fixture.renew(&token).await, no_renewal(NO_GROUP));
        assert_eq!(fixture.renew(&token).await, no_renewal(NO_GROUP));
        fixture.member_in_group(true).await;
        fixture.renewed(&token).await;
    }
    let lost = renewal_row(app, NO_GROUP);
    let recorded = events(fixture.rows_since(mark).await);
    assert_eq!(recorded, [lost.clone(), lost]);

    // Wide, normal, wide: one event, and the token still renews.
    let wide_reason = AuditReason::Renewal(RenewalRejection::ScopeNotGranted);
    let mark = fixture.mark().await;
    for _ in 0..2 {
        let before = fixture.last_used(token.session).await;
        let decision = store.renew(app, Some(&token.hash), Some(WIDE)).await;
        assert_eq!(decision, no_renewal(wide_reason));
        assert_eq!(fixture.last_used(token.session).await, before);
        fixture.renewed(&token).await;
    }
    let recorded = events(fixture.rows_since(mark).await);
    assert_eq!(recorded, [renewal_row(app, wide_reason)]);

    // A refusal whose event cannot be written changes nothing, and the next try records it.
    let mark = fixture.mark().await;
    fixture.member_in_group(false).await;
    execute(
        &mut fixture.raw,
        "ALTER TABLE audit_events ADD CONSTRAINT blocked \
         CHECK (operation <> 'token_renewal') NOT VALID",
    )
    .await;
    assert_eq!(fixture.renew(&token).await, Err(DependencyError::Other));
    execute(
        &mut fixture.raw,
        "ALTER TABLE audit_events DROP CONSTRAINT blocked",
    )
    .await;
    assert_eq!(fixture.renew(&token).await, no_renewal(NO_GROUP));
    let recorded = events(fixture.rows_since(mark).await);
    assert_eq!(recorded, [renewal_row(app, NO_GROUP)]);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn each_session_and_application_keeps_its_own_token() {
    let mut fixture = Fixture::new().await;
    let (store, acting) = (fixture.store.clone(), fixture.acting.clone());
    let (group, app, other) = (
        fixture.group,
        fixture.application,
        fixture.other_application,
    );
    fixture.second_group(other).await;

    // A second authorization of the same session replaces nothing.
    let session = open_session(&mut fixture.raw, MEMBER).await;
    let code = fixture.code_for(&session, app).await;
    let first = fixture.refresh_of(&code, app).await;
    let code = fixture.code_for(&session, app).await;
    let again = fixture.refresh_of(&code, app).await;
    let code = fixture.code_for(&session, other).await;
    let elsewhere = fixture.refresh_of(&code, other).await;
    assert_eq!(fixture.tokens().await, 3);
    fixture.renewed(&first).await;
    fixture.renewed(&again).await;

    let removed = store.remove_application_group(&acting, app, group).await;
    assert_eq!(removed, Ok(Ok(true)));
    assert_eq!(fixture.renew(&first).await, no_renewal(NO_GROUP));
    let decision = store.renew(other, Some(&elsewhere.hash), None).await;
    assert!(matches!(decision, Ok(ExchangeDecision::Granted(_))));
    let added = store.add_application_group(&acting, app, group).await;
    assert_eq!(added, Ok(Ok(true)));
    // Renewing one application keeps the session usable for the other.
    fixture
        .age_session(session.id, 2.0 * 3600.0, 59.0 * 60.0)
        .await;
    fixture.renewed(&first).await;
    let used: bool = sqlx::query_scalar(
        "SELECT clock_timestamp() - last_used_at < interval '5 seconds' \
         FROM sso_sessions WHERE id = $1",
    )
    .bind(session.id)
    .fetch_one(&mut fixture.raw)
    .await
    .expect("use");
    assert!(used);

    let second = fixture.refresh().await;
    let mark = fixture.mark().await;
    assert_eq!(store.end_session(&session.token).await, Ok(true));
    assert_eq!(fixture.renew(&first).await, no_renewal(ENDED));
    for _ in 0..2 {
        let decision = store.renew(other, Some(&elsewhere.hash), None).await;
        assert_eq!(decision, no_renewal(ENDED));
    }
    let rows: Vec<_> = fixture
        .rows_since(mark)
        .await
        .into_iter()
        .filter(|row| row.0 == "token_renewal")
        .collect();
    assert_eq!(rows, [renewal_row(app, ENDED), renewal_row(other, ENDED)]);
    let ended = fixture.last_used(session.id).await;
    let before = fixture.last_used(second.session).await;
    assert_eq!(fixture.renewed(&second).await.session_id, second.session);
    assert_ne!(fixture.last_used(second.session).await, before);
    assert_eq!(fixture.last_used(session.id).await, ended);
    fixture.drop_database().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn unknown_and_foreign_tokens_share_one_event_an_hour() {
    let mut fixture = Fixture::new().await;
    let (store, app, other) = (
        fixture.store.clone(),
        fixture.application,
        fixture.other_application,
    );
    let token = fixture.refresh().await;
    let mark = fixture.mark().await;

    // Two at once, held at the application row.
    let mut held = fixture.database.raw().await;
    let mut tx = held.begin().await.expect("begin");
    execute(&mut tx, "SELECT 1 FROM applications FOR UPDATE").await;
    let spawn = || {
        let (store, hash) = (fixture.store.clone(), refresh_hash());
        tokio::spawn(async move { store.renew(app, Some(&hash), None).await })
    };
    let (first, second) = (spawn(), spawn());
    wait_for_two_lock_waits(&mut fixture.raw).await;
    tx.commit().await.expect("commit");
    assert_eq!(first.await.expect("join"), no_renewal(UNKNOWN));
    assert_eq!(second.await.expect("join"), no_renewal(UNKNOWN));
    // Malformed, and unknown again.
    assert_eq!(store.renew(app, None, None).await, no_renewal(UNKNOWN));
    let decision = store.renew(app, Some(&refresh_hash()), Some(WIDE)).await;
    assert_eq!(decision, no_renewal(UNKNOWN));
    assert_eq!(fixture.rows_since(mark).await, [renewal_row(app, UNKNOWN)]);

    // A token of another application is unknown there, and its owner keeps it.
    let mark = fixture.mark().await;
    for _ in 0..2 {
        let decision = store.renew(other, Some(&token.hash), None).await;
        assert_eq!(decision, no_renewal(UNKNOWN));
    }
    assert_eq!(
        fixture.rows_since(mark).await,
        [renewal_row(other, UNKNOWN)]
    );
    let marker: Option<String> = sqlx::query_scalar("SELECT refused_reason FROM refresh_tokens")
        .fetch_one(&mut fixture.raw)
        .await
        .expect("marker");
    assert_eq!(marker, None);
    fixture.renewed(&token).await;

    for (minutes, added) in [(59, 0), (61, 1)] {
        sqlx::query(
            "UPDATE applications SET unknown_token_at = \
             clock_timestamp() - make_interval(mins => $2) WHERE id = $1",
        )
        .bind(app)
        .bind(minutes)
        .execute(&mut fixture.raw)
        .await
        .expect("age");
        let mark = fixture.mark().await;
        assert_eq!(store.renew(app, None, None).await, no_renewal(UNKNOWN));
        assert_eq!(fixture.rows_since(mark).await.len(), added, "{minutes}");
    }
    drop(held);
    fixture.drop_database().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_waiting_renewal_decides_after_the_locks() {
    let mut fixture = Fixture::new().await;
    let app = fixture.application;
    let token = fixture.refresh().await;
    let mut held = fixture.database.raw().await;
    let spawn = |store: PostgresStore| {
        let hash = token.hash;
        tokio::spawn(async move { store.renew(app, Some(&hash), None).await })
    };

    let lock_account = "SELECT 1 FROM accounts WHERE username = 'test-member' FOR UPDATE";
    let mut tx = held.begin().await.expect("begin");
    execute(&mut tx, lock_account).await;
    let (first, second) = (spawn(fixture.store.clone()), spawn(fixture.store.clone()));
    wait_for_two_lock_waits(&mut fixture.raw).await;
    tx.commit().await.expect("commit");
    for waiting in [first, second] {
        let decision = waiting.await.expect("join");
        assert!(matches!(decision, Ok(ExchangeDecision::Granted(_))));
    }

    // It waits for the account before it reads the session, or takes a lock on the application.
    let mut tx = held.begin().await.expect("begin");
    execute(&mut tx, lock_account).await;
    let waiting = spawn(fixture.store.clone());
    common::wait_for_lock_wait(&mut fixture.raw).await;
    execute(&mut tx, "SELECT 1 FROM applications FOR UPDATE").await;
    execute(
        &mut tx,
        "UPDATE sso_sessions SET ended_at = clock_timestamp()",
    )
    .await;
    tx.commit().await.expect("commit");
    assert_eq!(waiting.await.expect("join"), no_renewal(ENDED));

    // The session lapses between the first check and the recorded use.
    let token = fixture.refresh().await;
    let mut tx = held.begin().await.expect("begin");
    execute(&mut tx, "SELECT 1 FROM applications FOR UPDATE").await;
    let (store, hash) = (fixture.store.clone(), token.hash);
    let waiting = tokio::spawn(async move { store.renew(app, Some(&hash), None).await });
    common::wait_for_lock_wait(&mut fixture.raw).await;
    execute(
        &mut tx,
        "UPDATE sso_sessions SET last_used_at = clock_timestamp() - interval '61 minutes'",
    )
    .await;
    tx.commit().await.expect("commit");
    assert_eq!(waiting.await.expect("join"), no_renewal(ENDED));

    // The token goes while the renewal waits for the account.
    let token = fixture.refresh().await;
    let mut tx = held.begin().await.expect("begin");
    execute(&mut tx, lock_account).await;
    let (store, hash) = (fixture.store.clone(), token.hash);
    let waiting = tokio::spawn(async move { store.renew(app, Some(&hash), None).await });
    common::wait_for_lock_wait(&mut fixture.raw).await;
    execute(&mut tx, "DELETE FROM refresh_tokens").await;
    tx.commit().await.expect("commit");
    assert_eq!(waiting.await.expect("join"), no_renewal(UNKNOWN));
    drop(held);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn an_authorization_deletes_the_tokens_of_day_old_sessions() {
    let mut fixture = Fixture::new().await;
    let app = fixture.application;
    let old = fixture.refresh().await;
    let recent = fixture.refresh().await;
    let admins = open_session(&mut fixture.raw, ADMIN).await;
    sqlx::query(
        "INSERT INTO refresh_tokens (token_hash, account_id, application_id, session_id, scope) \
         VALUES ($1, $2, $3, $4, 'openid offline_access')",
    )
    .bind(refresh_hash().as_slice())
    .bind(ADMIN)
    .bind(app)
    .bind(admins.id)
    .execute(&mut fixture.raw)
    .await
    .expect("token of another account");
    let day = 24.0 * 3600.0 + 60.0;
    for (session, age) in [
        (old.session, day),
        (recent.session, 13.0 * 3600.0),
        (admins.id, day),
    ] {
        fixture.age_session(session, age, age).await;
    }

    fixture.code().await;
    let left: Vec<Uuid> = sqlx::query_scalar("SELECT session_id FROM refresh_tokens")
        .fetch_all(&mut fixture.raw)
        .await
        .expect("tokens");
    assert_eq!(left.len(), 2);
    assert!(left.contains(&recent.session) && left.contains(&admins.id));
    assert_refused(&mut fixture, &recent, ENDED).await;
    assert_eq!(fixture.renew(&old).await, no_renewal(UNKNOWN));
    fixture.drop_database().await;
}

/// A verified assertion of MEMBER by one of its stored passkeys.
async fn assertion(
    store: &PostgresStore,
    webauthn: &Webauthn,
    credential_id: &[u8],
) -> AuthenticationResult {
    let stored = store.passkey_credentials(MEMBER).await.expect("read");
    let passkeys: Vec<Passkey> = stored.into_iter().map(|(_, passkey)| passkey).collect();
    let (options, state) = webauthn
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
        counter: 0,
        credential_id,
    }
    .build();
    webauthn
        .finish_passkey_authentication(&credential, &state)
        .expect("finish")
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn passkey_removal_a_new_sign_in_and_recovery_end_the_renewal() {
    const A: &[u8] = b"synthetic-credential-a";
    const B: &[u8] = b"synthetic-credential-b";
    let mut fixture = Fixture::new().await;
    let store = fixture.store.clone();
    let origin = PublicOrigin::parse(ORIGIN).expect("origin");
    let webauthn = relying_party(&origin).expect("relying party");
    let mut ids = Vec::new();
    for credential_id in [A, B] {
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO passkeys (account_id, credential_id, credential) \
             VALUES ($1, $2, $3) RETURNING id",
        )
        .bind(MEMBER)
        .bind(credential_id)
        .bind(Json(register(&webauthn, MEMBER, credential_id)))
        .fetch_one(&mut fixture.raw)
        .await
        .expect("passkey");
        ids.push(id);
    }

    // Removing a passkey ends the other sessions.
    let token = fixture.refresh().await;
    let result = assertion(&store, &webauthn, A).await;
    let cookie = hash(TokenPurpose::Session);
    let current = store.complete_sign_in(MEMBER, &result, &cookie, None, None);
    let current = current.await.expect("sign in").expect("signed in");
    let result = assertion(&store, &webauthn, A).await;
    let removed = store.remove_passkey(&current, ids[1], &result).await;
    assert!(matches!(removed, Ok(Ok(()))), "{removed:?}");
    assert_refused(&mut fixture, &token, ENDED).await;

    // A sign-in in the same browser ends the session that it replaces.
    let token = fixture.refresh().await;
    let result = assertion(&store, &webauthn, A).await;
    let cookie = hash(TokenPurpose::Session);
    let replaced = Some(&token.cookie);
    let signed_in = store.complete_sign_in(MEMBER, &result, &cookie, replaced, None);
    assert!(signed_in.await.expect("sign in").is_ok());
    assert_refused(&mut fixture, &token, ENDED).await;

    let token = fixture.refresh().await;
    let unrenewed = fixture.refresh().await;
    let recovered = store.recover_account(&fixture.acting, MEMBER).await;
    let (_, code) = recovered.expect("recover").expect("accepted");
    assert_refused(&mut fixture, &token, NOT_ACTIVE).await;
    let username = Username::parse("test-member").expect("username");
    let verified = store.verify_code(&username, &code).await;
    let verified = verified.expect("verify").expect("accepted");
    let passkey = register(&webauthn, MEMBER, B);
    let enrolled = store.complete_enrollment(MEMBER, verified.code_id, &passkey);
    assert_eq!(enrolled.await, Ok(Ok(())));
    assert_refused(&mut fixture, &token, ENDED).await;
    // Also without a renewal while the account was pending.
    assert_refused(&mut fixture, &unrenewed, ENDED).await;
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_removed_callback_and_a_renewed_secret_keep_codes_and_refresh_tokens() {
    let mut fixture = Fixture::new().await;
    let token = fixture.refresh().await;
    let code = fixture.code().await;
    let name = ApplicationName::parse("test-wiki").expect("synthetic application name");
    let other = Callbacks::parse(&["https://app-one.kauth.test/new"]).expect("callbacks");
    let edited = fixture
        .store
        .edit_application(
            &fixture.acting,
            fixture.application,
            &name,
            &other,
            &Default::default(),
        )
        .await;
    assert!(edited.expect("edit").is_ok());
    let renewed = fixture
        .store
        .renew_application_secret(&fixture.acting, fixture.application, &[9; 32])
        .await;
    assert!(renewed.expect("renew").is_ok());
    assert_eq!(fixture.tokens().await, 1);
    fixture.renewed(&token).await;
    // The code is compared with its own callback, not with the list of the application.
    fixture.granted(&code).await;
    fixture.drop_database().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn an_edit_and_a_secret_renewal_wait_for_an_exchange() {
    let mut fixture = Fixture::new().await;
    for edit in [true, false] {
        let code = fixture.code().await;
        let mut held = fixture.database.raw().await;
        let mut tx = held.begin().await.expect("begin");
        // Only the exchange writes here, after it has locked the application.
        execute(&mut tx, "LOCK TABLE refresh_tokens IN SHARE MODE").await;
        let (store, app, hash) = (fixture.store.clone(), fixture.application, code.hash);
        let exchange = tokio::spawn(async move {
            store
                .exchange_code(app, Some(&hash), &request(), &refresh_hash())
                .await
        });
        wait_for_lock_wait(&mut fixture.raw).await;
        let (store, acting) = (fixture.store.clone(), fixture.acting.clone());
        let change = tokio::spawn(async move {
            if edit {
                let name = ApplicationName::parse("test-docs").expect("application name");
                let callbacks = Callbacks::parse(&[CALLBACK]).expect("callbacks");
                let sign_out = Default::default();
                let edited = store.edit_application(&acting, app, &name, &callbacks, &sign_out);
                edited.await.map(|edited| edited.map(drop))
            } else {
                let renewed = store.renew_application_secret(&acting, app, &[9; 32]);
                renewed.await.map(|renewed| renewed.map(drop))
            }
        });
        wait_for_two_lock_waits(&mut fixture.raw).await;
        tx.commit().await.expect("commit");
        let decision = exchange.await.expect("join");
        assert!(
            matches!(decision, Ok(ExchangeDecision::Granted(_))),
            "edit: {edit}: {decision:?}"
        );
        assert_eq!(change.await.expect("join"), Ok(Ok(())), "edit: {edit}");
    }
    fixture.drop_database().await;
}

fn gone(account_id: Option<Uuid>) -> Result<ExchangeDecision, DependencyError> {
    Ok(ExchangeDecision::Refused {
        account_id,
        reason: AuditReason::Access(AccessDenial::UnknownApplication),
    })
}

/// What a delete of the application does, for a transaction that the test holds open.
async fn raw_delete(conn: &mut PgConnection, application: Uuid) {
    for statement in [
        "DELETE FROM application_groups WHERE application_id = $1",
        "DELETE FROM authorization_codes WHERE application_id = $1",
        "DELETE FROM refresh_tokens WHERE application_id = $1",
        "DELETE FROM applications WHERE id = $1",
    ] {
        sqlx::query(statement)
            .bind(application)
            .execute(&mut *conn)
            .await
            .expect("raw delete");
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_request_that_meets_a_delete_in_progress_finds_no_application() {
    for case in [
        "code",
        "unknown code",
        "ended code",
        "token",
        "ended token",
        "unknown token",
    ] {
        let mut fixture = Fixture::new().await;
        let app = fixture.application;
        let token = fixture.refresh().await;
        let code = fixture.code().await;
        if case.starts_with("ended") {
            for session in [code.session, token.session] {
                sqlx::query("UPDATE sso_sessions SET ended_at = clock_timestamp() WHERE id = $1")
                    .bind(session)
                    .execute(&mut fixture.raw)
                    .await
                    .expect("end");
            }
        }
        let mark = fixture.mark().await;
        let mut holder = fixture.database.raw().await;
        let mut held = holder.begin().await.expect("begin");
        raw_delete(&mut held, app).await;
        let store = fixture.store.clone();
        let (code_hash, token_hash) = (code.hash, token.hash);
        let call = tokio::spawn(async move {
            let unknown = hash(TokenPurpose::AuthorizationCode);
            let code_hash = match case {
                "unknown code" => unknown,
                _ => code_hash,
            };
            let token_hash = match case {
                "unknown token" => unknown,
                _ => token_hash,
            };
            if case.ends_with("code") {
                store
                    .exchange_code(app, Some(&code_hash), &request(), &refresh_hash())
                    .await
            } else {
                store.renew(app, Some(&token_hash), None).await
            }
        });
        wait_for_lock_wait(&mut fixture.raw).await;
        held.commit().await.expect("commit");
        let account = (!case.starts_with("unknown")).then_some(MEMBER);
        assert_eq!(call.await.expect("join"), gone(account), "{case}");
        assert_eq!(fixture.rows_since(mark).await, [], "{case}");
        drop(holder);
        fixture.drop_database().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_deleted_application_is_unknown_to_a_renewal() {
    let mut fixture = Fixture::new().await;
    let app = fixture.application;
    let token = fixture.refresh().await;
    // Only the token is gone: as today.
    execute(&mut fixture.raw, "DELETE FROM refresh_tokens").await;
    assert_eq!(fixture.renew(&token).await, no_renewal(UNKNOWN));
    // The hourly mark of `app` is now spent; that of the other application is free.
    for application in [app, fixture.other_application] {
        let deleted = fixture
            .store
            .delete_application(&fixture.acting, application)
            .await;
        assert_eq!(deleted, Ok(Ok(())));
        let mark = fixture.mark().await;
        let renewed = fixture
            .store
            .renew(application, Some(&token.hash), None)
            .await;
        assert_eq!(renewed, gone(None));
        assert_eq!(fixture.rows_since(mark).await, []);
    }
    fixture.drop_database().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_sign_in_skips_the_old_rows_that_a_delete_holds() {
    let mut fixture = Fixture::new().await;
    let (app, other) = (fixture.application, fixture.other_application);
    let added = fixture
        .store
        .add_application_group(&fixture.acting, other, fixture.group)
        .await;
    assert_eq!(added, Ok(Ok(true)));
    let token = fixture.refresh().await;
    let code = fixture.code().await;
    fixture.age(&code, 120.0).await;
    for (lock, row) in [
        (
            "SELECT 1 FROM authorization_codes WHERE code_hash = $1 FOR UPDATE",
            code.hash,
        ),
        (
            "SELECT 1 FROM refresh_tokens WHERE token_hash = $1 FOR UPDATE",
            token.hash,
        ),
    ] {
        if row == token.hash {
            fixture.age_session(token.session, 172_800.0, 0.0).await;
        }
        let session = open_session(&mut fixture.raw, MEMBER).await;
        let mut holder = fixture.database.raw().await;
        let mut held = holder.begin().await.expect("begin");
        let locked = sqlx::query(lock).bind(row.as_slice()).execute(&mut *held);
        assert_eq!(locked.await.expect("lock").rows_affected(), 1);
        let signed_in = fixture.code_for(&session, other);
        tokio::time::timeout(std::time::Duration::from_secs(5), signed_in)
            .await
            .expect("the sign-in must not wait");
        held.rollback().await.expect("release");
    }
    let left: i64 =
        sqlx::query_scalar("SELECT count(*) FROM authorization_codes WHERE application_id = $1")
            .bind(app)
            .fetch_one(&mut fixture.raw)
            .await
            .expect("codes");
    assert_eq!(
        left, 1,
        "the consumed code; the old one went once it was free"
    );
    fixture.drop_database().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_delete_waits_for_a_code_and_a_token_that_are_being_stored() {
    let mut fixture = Fixture::new().await;
    let app = fixture.application;
    let session = open_session(&mut fixture.raw, MEMBER).await;
    let mut holder = fixture.database.raw().await;
    let mut held = holder.begin().await.expect("begin");
    sqlx::query("SELECT 1 FROM applications WHERE id = $1 FOR SHARE")
        .bind(app)
        .execute(&mut *held)
        .await
        .expect("share");
    sqlx::query(
        "INSERT INTO refresh_tokens (token_hash, account_id, application_id, session_id, scope) \
         VALUES ($1, $2, $3, $4, 'openid offline_access')",
    )
    .bind(refresh_hash().as_slice())
    .bind(MEMBER)
    .bind(app)
    .bind(session.id)
    .execute(&mut *held)
    .await
    .expect("token");
    sqlx::query(
        "INSERT INTO authorization_codes (code_hash, account_id, application_id, session_id, \
         callback, code_challenge, scope) \
         VALUES ($1, $2, $3, $4, 'https://test.invalid/cb', sha256('x'), 'openid')",
    )
    .bind(hash(TokenPurpose::AuthorizationCode).as_slice())
    .bind(MEMBER)
    .bind(app)
    .bind(session.id)
    .execute(&mut *held)
    .await
    .expect("code");
    let (store, acting) = (fixture.store.clone(), fixture.acting.clone());
    let delete = tokio::spawn(async move { store.delete_application(&acting, app).await });
    wait_for_lock_wait(&mut fixture.raw).await;
    held.commit().await.expect("commit");
    assert_eq!(delete.await.expect("join"), Ok(Ok(())));
    assert_eq!(fixture.tokens().await, 0);
    let codes = common::count(&mut fixture.raw, "authorization_codes").await;
    assert_eq!(codes, 0);
    drop(holder);
    fixture.drop_database().await;
}

/// Thirty expired codes and thirty tokens of a day-old session of MEMBER, inserted in mixed order.
async fn old_rows(raw: &mut PgConnection, application: Uuid, session: Uuid) {
    for statement in [
        "INSERT INTO authorization_codes (code_hash, account_id, application_id, session_id, \
         callback, code_challenge, scope, decided_at) \
         SELECT sha256(gen_random_uuid()::text::bytea), $1, $2, $3, 'https://test.invalid/cb', \
         sha256('x'), 'openid', clock_timestamp() - interval '1 hour' FROM generate_series(1, 30)",
        "INSERT INTO refresh_tokens (token_hash, account_id, application_id, session_id, scope) \
         SELECT sha256(gen_random_uuid()::text::bytea), $1, $2, $3, 'openid offline_access' \
         FROM generate_series(1, 30)",
    ] {
        sqlx::query(statement)
            .bind(MEMBER)
            .bind(application)
            .bind(session)
            .execute(&mut *raw)
            .await
            .expect("old rows");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_delete_against_exchanges_renewals_and_sign_ins_never_fails_as_a_dependency() {
    let mut fixture = Fixture::new().await;
    let other = fixture.other_application;
    let added = fixture
        .store
        .add_application_group(&fixture.acting, other, fixture.group)
        .await;
    assert_eq!(added, Ok(Ok(true)));
    for round in 0..20 {
        let name = ApplicationName::parse(&format!("test-round-{round}")).expect("name");
        let callbacks = Callbacks::parse(&[CALLBACK]).expect("callbacks");
        let registered = fixture
            .store
            .register_application(
                &fixture.acting,
                &name,
                &callbacks,
                &Default::default(),
                &[7; 32],
            )
            .await;
        let app = registered.expect("register").expect("accepted").id;
        let added = fixture
            .store
            .add_application_group(&fixture.acting, app, fixture.group)
            .await;
        assert_eq!(added, Ok(Ok(true)));
        let session = open_session(&mut fixture.raw, MEMBER).await;
        let code = fixture.code_for(&session, app).await;
        let spare = fixture.code_for(&session, app).await;
        let token = fixture.refresh_of(&spare, app).await;
        let old = open_session(&mut fixture.raw, MEMBER).await;
        fixture.age_session(old.id, 172_800.0, 0.0).await;
        old_rows(&mut fixture.raw, app, old.id).await;

        let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(4));
        let (store, acting, start) = (
            fixture.store.clone(),
            fixture.acting.clone(),
            barrier.clone(),
        );
        let delete = tokio::spawn(async move {
            start.wait().await;
            store.delete_application(&acting, app).await
        });
        let (store, start) = (fixture.store.clone(), barrier.clone());
        let exchange = tokio::spawn(async move {
            start.wait().await;
            store
                .exchange_code(app, Some(&code.hash), &request(), &refresh_hash())
                .await
        });
        let (store, start) = (fixture.store.clone(), barrier.clone());
        let renewal = tokio::spawn(async move {
            start.wait().await;
            store.renew(app, Some(&token.hash), None).await
        });
        let signed_in = async {
            barrier.wait().await;
            fixture.code_for(&session, other).await;
        };
        signed_in.await;
        assert_eq!(delete.await.expect("join"), Ok(Ok(())), "round {round}");
        for outcome in [exchange.await, renewal.await] {
            let outcome = outcome.expect("join");
            assert!(
                matches!(outcome, Ok(ExchangeDecision::Granted(_)))
                    || outcome == gone(Some(MEMBER))
                    || outcome == gone(None),
                "round {round}: {outcome:?}"
            );
        }
        let left: i64 = sqlx::query_scalar(
            "SELECT (SELECT count(*) FROM authorization_codes WHERE application_id = $1) \
             + (SELECT count(*) FROM refresh_tokens WHERE application_id = $1)",
        )
        .bind(app)
        .fetch_one(&mut fixture.raw)
        .await
        .expect("rows");
        assert_eq!(left, 0, "round {round}");
        let last: String = sqlx::query_scalar(
            "SELECT operation FROM audit_events WHERE application_id = $1 \
             ORDER BY id DESC LIMIT 1",
        )
        .bind(app)
        .fetch_one(&mut fixture.raw)
        .await
        .expect("last event");
        assert_eq!(last, "application_delete", "round {round}");
    }
    fixture.drop_database().await;
}

/// The token events of the application and its delete, oldest first.
async fn ends_of(raw: &mut PgConnection, application: Uuid) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT operation FROM audit_events WHERE application_id = $1 \
         AND operation IN ('token_exchange', 'token_renewal', 'application_delete') ORDER BY id",
    )
    .bind(application)
    .fetch_all(raw)
    .await
    .expect("events")
}

/// Fails unless some transaction holds a lock on the application row.
async fn assert_held(raw: &mut PgConnection, application: Uuid) {
    let free = sqlx::query("SELECT 1 FROM applications WHERE id = $1 FOR UPDATE NOWAIT")
        .bind(application)
        .execute(raw)
        .await;
    assert!(free.is_err(), "nothing holds the application");
}

/// Holds back every new security event until `COMMIT`.
async fn hold_events(mut conn: PgConnection) -> PgConnection {
    execute(&mut conn, "BEGIN").await;
    execute(&mut conn, "LOCK TABLE audit_events IN SHARE MODE").await;
    conn
}

/// The delete starts while the refusal of a used-up exchange is about to be written. With the code of
/// the administrator, the same account refuses and deletes.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_delete_waits_for_a_refused_exchange_and_never_deadlocks_with_it() {
    for owner in [ADMIN, MEMBER] {
        let mut fixture = Fixture::new().await;
        let app = fixture.application;
        if owner == ADMIN {
            let added = fixture
                .store
                .add_group_member(&fixture.acting, fixture.group, ADMIN)
                .await;
            assert_eq!(added, Ok(Ok(true)));
        }
        let session = open_session(&mut fixture.raw, owner).await;
        let code = fixture.code_for(&session, app).await;
        let wrong = TokenRequest {
            challenge: [0; 32],
            ..request()
        };
        // Stops the exchange in its first transaction, so that the lock on the events queues
        // behind it and is granted by its rollback, ahead of the refusal.
        let mut codes = fixture.database.raw().await;
        let mut codes_held = codes.begin().await.expect("begin");
        execute(
            &mut codes_held,
            "LOCK TABLE authorization_codes IN EXCLUSIVE MODE",
        )
        .await;
        let store = fixture.store.clone();
        let exchange = tokio::spawn(async move {
            store
                .exchange_code(app, Some(&code.hash), &wrong, &refresh_hash())
                .await
        });
        wait_for_lock_wait(&mut fixture.raw).await;
        let events = tokio::spawn(hold_events(fixture.database.raw().await));
        wait_for_two_lock_waits(&mut fixture.raw).await;
        codes_held.rollback().await.expect("release codes");
        let mut events = events.await.expect("join");
        wait_for_lock_wait(&mut fixture.raw).await;
        assert_held(&mut fixture.raw, app).await;

        let (store, acting) = (fixture.store.clone(), fixture.acting.clone());
        let delete = tokio::spawn(async move { store.delete_application(&acting, app).await });
        wait_for_two_lock_waits(&mut fixture.raw).await;
        execute(&mut events, "COMMIT").await;
        let expected = refused(Some(owner), ExchangeRejection::VerifierMismatch);
        assert_eq!(exchange.await.expect("join"), expected, "{owner}");
        assert_eq!(delete.await.expect("join"), Ok(Ok(())), "{owner}");
        let ends = ends_of(&mut fixture.raw, app).await;
        assert_eq!(ends, ["token_exchange", "application_delete"]);
        drop((codes, events));
        fixture.drop_database().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_delete_waits_for_a_refused_renewal() {
    let mut fixture = Fixture::new().await;
    let app = fixture.application;
    let token = fixture.refresh().await;
    sqlx::query("UPDATE sso_sessions SET ended_at = clock_timestamp() WHERE id = $1")
        .bind(token.session)
        .execute(&mut fixture.raw)
        .await
        .expect("end");
    let mut events = hold_events(fixture.database.raw().await).await;
    let store = fixture.store.clone();
    let renewal = tokio::spawn(async move { store.renew(app, Some(&token.hash), None).await });
    wait_for_lock_wait(&mut fixture.raw).await;
    assert_held(&mut fixture.raw, app).await;
    let (store, acting) = (fixture.store.clone(), fixture.acting.clone());
    let delete = tokio::spawn(async move { store.delete_application(&acting, app).await });
    wait_for_two_lock_waits(&mut fixture.raw).await;
    execute(&mut events, "COMMIT").await;
    assert_eq!(renewal.await.expect("join"), no_renewal(ENDED));
    assert_eq!(delete.await.expect("join"), Ok(Ok(())));
    // The first is the exchange that gave the token.
    let ends = ends_of(&mut fixture.raw, app).await;
    assert_eq!(
        ends,
        ["token_exchange", "token_renewal", "application_delete"]
    );
    drop(events);
    fixture.drop_database().await;
}
