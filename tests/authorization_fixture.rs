mod common;

use common::{AccessAuditRow, TestDatabase, access_audit_rows, count, execute, wait_for_lock_wait};
use kauth::domain::{
    AccessDenial, ActiveSession, ApplicationName, AuthorizationDecision, AuthorizationRequest,
    BrowserToken, Callbacks, GroupName, SESSION_ABSOLUTE_SECS, SESSION_IDLE_SECS, Scopes,
    TokenPurpose,
};
use kauth::storage::{DependencyError, PostgresStore};
use sqlx::{Connection, PgConnection};
use uuid::Uuid;

const ADMIN: Uuid = Uuid::from_u128(1);
const MEMBER: Uuid = Uuid::from_u128(2);
const OTHER: Uuid = Uuid::from_u128(3);
const CALLBACK: &str = "https://app-one.kauth.test/cb?tenant=one";

const GRANTED: Result<AuthorizationDecision, DependencyError> = Ok(AuthorizationDecision::Granted);
const SIGN_IN: Result<AuthorizationDecision, DependencyError> =
    Ok(AuthorizationDecision::SignInRequired);

fn denied(
    account_id: Uuid,
    denial: AccessDenial,
) -> Result<AuthorizationDecision, DependencyError> {
    Ok(AuthorizationDecision::Denied { account_id, denial })
}

struct Session {
    token: [u8; 32],
    id: Uuid,
}

struct Fixture {
    database: TestDatabase,
    store: PostgresStore,
    raw: PgConnection,
    acting: ActiveSession,
    group: Uuid,
    application: Uuid,
}

fn hash(purpose: TokenPurpose) -> [u8; 32] {
    BrowserToken::generate().expect("token").hash(purpose)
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
    /// MEMBER and OTHER are members of the one group allowed on the one application.
    async fn new() -> Self {
        let database = TestDatabase::create().await;
        let store = database.store().await;
        store.migrate().await.expect("migrate");
        let mut raw = database.raw().await;
        execute(
            &mut raw,
            "INSERT INTO accounts (id, username, status, is_administrator, activated_at) VALUES \
             ('00000000-0000-0000-0000-000000000001', 'test-admin', 'active', true, now()), \
             ('00000000-0000-0000-0000-000000000002', 'test-member', 'active', false, now()), \
             ('00000000-0000-0000-0000-000000000003', 'test-other', 'active', false, now())",
        )
        .await;
        let admin = open_session(&mut raw, ADMIN).await;
        let acting = store.use_session(&admin.token).await.expect("use");
        let acting = acting.expect("live session");
        let name = GroupName::parse("test-group").expect("synthetic group name");
        let group = store.create_group(&acting, &name).await;
        let group = group.expect("create").expect("accepted").id;
        for member in [MEMBER, OTHER] {
            let added = store.add_group_member(&acting, group, member).await;
            assert_eq!(added, Ok(Ok(true)));
        }
        let name = ApplicationName::parse("test-wiki").expect("synthetic application name");
        let callbacks = Callbacks::parse(&[CALLBACK]).expect("synthetic callbacks");
        let registered = store
            .register_application(&acting, &name, &callbacks, &Default::default(), &[7; 32])
            .await;
        let application = registered.expect("register").expect("accepted").id;
        let added = store
            .add_application_group(&acting, application, group)
            .await;
        assert_eq!(added, Ok(Ok(true)));
        Self {
            database,
            store,
            raw,
            acting,
            group,
            application,
        }
    }

    async fn session(&mut self, account: Uuid) -> Session {
        open_session(&mut self.raw, account).await
    }

    fn request(&self) -> AuthorizationRequest {
        AuthorizationRequest {
            application_id: self.application,
            callback: CALLBACK.to_owned(),
            state: "test-state".to_owned(),
            nonce: Some("test-nonce".to_owned()),
            code_challenge: [9; 32],
            prompt_none: false,
            max_age: None,
            scopes: Scopes {
                profile: false,
                email: false,
                groups: true,
                offline_access: false,
            },
        }
    }

    async fn authorize(&self, session: &Session) -> Result<AuthorizationDecision, DependencyError> {
        self.store
            .authorize(
                &session.token,
                &self.request(),
                &hash(TokenPurpose::AuthorizationCode),
            )
            .await
    }

    async fn codes(&mut self) -> i64 {
        count(&mut self.raw, "authorization_codes").await
    }

    async fn drop_database(self) {
        drop((self.store, self.raw));
        self.database.drop_database().await;
    }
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

/// Only the decisions, without the setup's assignment row.
async fn decisions(raw: &mut PgConnection) -> Vec<AccessAuditRow> {
    let mut rows = access_audit_rows(raw).await;
    rows.retain(|row| row.0 == "application_access");
    rows
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_granted_request_stores_exactly_what_the_exchange_needs() {
    let mut fixture = Fixture::new().await;
    let session = fixture.session(MEMBER).await;
    execute(
        &mut fixture.raw,
        "UPDATE sso_sessions SET authenticated_at = clock_timestamp() - interval '3 hours', \
         last_used_at = clock_timestamp() - interval '5 minutes'",
    )
    .await;
    let code = BrowserToken::generate().expect("token");
    let code_hash = code.hash(TokenPurpose::AuthorizationCode);
    let callbacks = fixture
        .store
        .application_entry(fixture.application)
        .await
        .expect("callbacks")
        .expect("known")
        .callbacks;
    assert_eq!(callbacks.iter().collect::<Vec<_>>(), [CALLBACK]);
    let unknown = fixture.store.application_entry(Uuid::new_v4()).await;
    assert_eq!(unknown, Ok(None));

    let mut request = fixture.request();
    request.max_age = Some(4 * 60 * 60);
    let decision = fixture
        .store
        .authorize(&session.token, &request, &code_hash)
        .await;
    assert_eq!(decision, GRANTED);

    let exact: bool = sqlx::query_scalar(
        "SELECT code_hash = $1 AND account_id = $2 AND application_id = $3 AND session_id = $4 \
         AND callback = $5 AND code_challenge = $6 AND nonce = 'test-nonce' \
         AND consumed_at IS NULL AND scope = 'openid groups' \
         AND clock_timestamp() - decided_at < interval '1 minute' FROM authorization_codes",
    )
    .bind(code_hash.as_slice())
    .bind(MEMBER)
    .bind(fixture.application)
    .bind(session.id)
    .bind(CALLBACK)
    .bind([9u8; 32].as_slice())
    .fetch_one(&mut fixture.raw)
    .await
    .expect("code row");
    assert!(exact);
    let row: String = sqlx::query_scalar("SELECT to_jsonb(c)::text FROM authorization_codes c")
        .fetch_one(&mut fixture.raw)
        .await
        .expect("row");
    assert!(!row.contains(&code.expose()));
    let used: bool = sqlx::query_scalar(
        "SELECT clock_timestamp() - last_used_at < interval '1 minute' \
         FROM sso_sessions WHERE id = $1",
    )
    .bind(session.id)
    .fetch_one(&mut fixture.raw)
    .await
    .expect("session");
    assert!(used);
    let rows = decisions(&mut fixture.raw).await;
    assert_eq!(rows, [access(MEMBER, fixture.application, None)]);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_session_that_cannot_be_used_asks_for_sign_in_without_a_decision() {
    let mut fixture = Fixture::new().await;
    let unknown = Session {
        token: hash(TokenPurpose::Session),
        id: Uuid::new_v4(),
    };
    assert_eq!(fixture.authorize(&unknown).await, SIGN_IN);
    for (lapse, seconds) in [
        (
            "UPDATE sso_sessions SET ended_at = clock_timestamp() \
             WHERE id = $1 AND $2::float8 = 0",
            0,
        ),
        (
            "UPDATE sso_sessions SET \
             last_used_at = clock_timestamp() - make_interval(secs => $2) WHERE id = $1",
            SESSION_IDLE_SECS,
        ),
        (
            "UPDATE sso_sessions SET \
             authenticated_at = clock_timestamp() - make_interval(secs => $2) WHERE id = $1",
            SESSION_ABSOLUTE_SECS,
        ),
    ] {
        let session = fixture.session(MEMBER).await;
        sqlx::query(lapse)
            .bind(session.id)
            .bind(f64::from(seconds))
            .execute(&mut fixture.raw)
            .await
            .expect("lapse");
        assert_eq!(fixture.authorize(&session).await, SIGN_IN, "{lapse}");
    }

    let session = fixture.session(MEMBER).await;
    execute(
        &mut fixture.raw,
        "UPDATE sso_sessions SET \
         authenticated_at = clock_timestamp() - interval '10.5 seconds'",
    )
    .await;
    let mut request = fixture.request();
    request.max_age = Some(10);
    let code = hash(TokenPurpose::AuthorizationCode);
    let decision = fixture
        .store
        .authorize(&session.token, &request, &code)
        .await;
    assert_eq!(decision, SIGN_IN);
    assert_eq!(fixture.codes().await, 0);
    assert!(decisions(&mut fixture.raw).await.is_empty());

    request.max_age = Some(60);
    let decision = fixture
        .store
        .authorize(&session.token, &request, &code)
        .await;
    assert_eq!(decision, GRANTED);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn losing_the_last_group_or_the_account_denies_without_a_code() {
    let mut fixture = Fixture::new().await;
    let session = fixture.session(MEMBER).await;
    let other = fixture.session(OTHER).await;
    let (acting, application) = (fixture.acting.clone(), fixture.application);
    let (store, group) = (fixture.store.clone(), fixture.group);

    execute(
        &mut fixture.raw,
        "UPDATE sso_sessions SET last_used_at = clock_timestamp() - interval '5 minutes'",
    )
    .await;
    let removed = store.remove_group_member(&acting, group, MEMBER).await;
    assert_eq!(removed, Ok(Ok(true)));
    let no_group = || denied(MEMBER, AccessDenial::NoAllowedGroup);
    assert_eq!(fixture.authorize(&session).await, no_group());
    let unused: bool = sqlx::query_scalar(
        "SELECT clock_timestamp() - last_used_at > interval '4 minutes' \
         FROM sso_sessions WHERE id = $1",
    )
    .bind(session.id)
    .fetch_one(&mut fixture.raw)
    .await
    .expect("session");
    assert!(unused, "a denial is not a use");
    let added = store.add_group_member(&acting, group, MEMBER).await;
    assert_eq!(added, Ok(Ok(true)));
    let removed = store
        .remove_application_group(&acting, application, group)
        .await;
    assert_eq!(removed, Ok(Ok(true)));
    assert_eq!(fixture.authorize(&session).await, no_group());
    let added = store
        .add_application_group(&acting, application, group)
        .await;
    assert_eq!(added, Ok(Ok(true)));

    // Both stay members, so the status alone denies. Their sessions are ended by these calls.
    let disabled = store.disable_account(ADMIN, MEMBER).await;
    assert!(disabled.expect("disable").is_ok());
    let not_active = |account| denied(account, AccessDenial::AccountNotActive);
    assert_eq!(fixture.authorize(&session).await, not_active(MEMBER));
    let recovered = store.recover_account(&acting, OTHER).await;
    assert!(recovered.expect("recover").is_ok());
    assert_eq!(fixture.authorize(&other).await, not_active(OTHER));

    // Past its absolute age a cookie leads to no decision, so it adds no row.
    sqlx::query(
        "UPDATE sso_sessions SET \
         authenticated_at = clock_timestamp() - make_interval(secs => $1) WHERE id IN ($2, $3)",
    )
    .bind(f64::from(SESSION_ABSOLUTE_SECS))
    .bind(session.id)
    .bind(other.id)
    .execute(&mut fixture.raw)
    .await
    .expect("age");
    assert_eq!(fixture.authorize(&session).await, SIGN_IN);
    assert_eq!(fixture.authorize(&other).await, SIGN_IN);

    assert_eq!(fixture.codes().await, 0);
    let expected = [
        access(MEMBER, application, Some("no_allowed_group")),
        access(MEMBER, application, Some("no_allowed_group")),
        access(MEMBER, application, Some("not_active")),
        access(OTHER, application, Some("not_active")),
    ];
    assert_eq!(decisions(&mut fixture.raw).await, expected);
    fixture.drop_database().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_request_waits_for_the_account_lock_and_sees_the_ended_session() {
    let mut fixture = Fixture::new().await;
    let session = fixture.session(MEMBER).await;
    let mut held = fixture.database.raw().await;
    let mut tx = held.begin().await.expect("begin");
    execute(
        &mut tx,
        "SELECT 1 FROM accounts WHERE username = 'test-member' FOR UPDATE",
    )
    .await;
    sqlx::query("UPDATE sso_sessions SET ended_at = clock_timestamp() WHERE id = $1")
        .bind(session.id)
        .execute(&mut *tx)
        .await
        .expect("end");

    let (store, request) = (fixture.store.clone(), fixture.request());
    let code = hash(TokenPurpose::AuthorizationCode);
    let waiting =
        tokio::spawn(async move { store.authorize(&session.token, &request, &code).await });
    wait_for_lock_wait(&mut fixture.raw).await;
    tx.commit().await.expect("commit");
    assert_eq!(waiting.await.expect("join"), SIGN_IN);
    assert_eq!(fixture.codes().await, 0);
    drop(held);
    fixture.drop_database().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_request_that_meets_a_delete_in_progress_finds_no_application() {
    for disabled in [false, true] {
        let mut fixture = Fixture::new().await;
        let session = fixture.session(MEMBER).await;
        if disabled {
            let changed = fixture.store.disable_account(ADMIN, MEMBER).await;
            assert!(changed.expect("disable").is_ok());
        }
        let mut held = fixture.database.raw().await;
        let mut tx = held.begin().await.expect("begin");
        for statement in [
            "DELETE FROM application_groups WHERE application_id = $1",
            "DELETE FROM applications WHERE id = $1",
        ] {
            sqlx::query(statement)
                .bind(fixture.application)
                .execute(&mut *tx)
                .await
                .expect("raw delete");
        }
        let (store, request) = (fixture.store.clone(), fixture.request());
        let code = hash(TokenPurpose::AuthorizationCode);
        let waiting =
            tokio::spawn(async move { store.authorize(&session.token, &request, &code).await });
        wait_for_lock_wait(&mut fixture.raw).await;
        tx.commit().await.expect("commit");
        let expected = denied(MEMBER, AccessDenial::UnknownApplication);
        assert_eq!(waiting.await.expect("join"), expected, "{disabled}");
        assert_eq!(fixture.codes().await, 0);
        assert_eq!(decisions(&mut fixture.raw).await, []);
        drop(held);
        fixture.drop_database().await;
    }
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_failed_insert_leaves_neither_row_and_only_own_expired_codes_go() {
    let mut fixture = Fixture::new().await;
    let session = fixture.session(MEMBER).await;
    let other = fixture.session(OTHER).await;
    for (block, unblock) in [
        (
            "ALTER TABLE audit_events ADD CONSTRAINT blocked \
             CHECK (operation <> 'application_access') NOT VALID",
            "ALTER TABLE audit_events DROP CONSTRAINT blocked",
        ),
        (
            "ALTER TABLE authorization_codes ADD CONSTRAINT blocked CHECK (false) NOT VALID",
            "ALTER TABLE authorization_codes DROP CONSTRAINT blocked",
        ),
    ] {
        execute(&mut fixture.raw, block).await;
        let decision = fixture.authorize(&session).await;
        assert_eq!(decision, Err(DependencyError::Other), "{block}");
        assert_eq!(fixture.codes().await, 0);
        assert!(decisions(&mut fixture.raw).await.is_empty());
        execute(&mut fixture.raw, unblock).await;
    }

    for session in [&session, &session, &other] {
        assert_eq!(fixture.authorize(session).await, GRANTED);
    }
    execute(
        &mut fixture.raw,
        "UPDATE authorization_codes SET decided_at = clock_timestamp() - interval '61 seconds'",
    )
    .await;
    assert_eq!(fixture.authorize(&session).await, GRANTED);
    assert_eq!(fixture.authorize(&session).await, GRANTED);
    let owners: Vec<Uuid> =
        sqlx::query_scalar("SELECT account_id FROM authorization_codes ORDER BY account_id")
            .fetch_all(&mut fixture.raw)
            .await
            .expect("codes");
    // The two expired codes of MEMBER went; the fresh ones and the other account's stay.
    assert_eq!(owners, [MEMBER, MEMBER, OTHER]);
    fixture.drop_database().await;
}
