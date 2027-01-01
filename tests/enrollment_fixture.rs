mod common;

use std::time::Duration;

use common::{TestDatabase, audit_row, audit_rows, execute};
use kauth::domain::{EnrollmentCode, EnrollmentPurpose, EnrollmentRejection, Username};
use kauth::storage::{BootstrapOutcome, IssuedCode, PostgresStore, VerifiedCode};
use sqlx::PgConnection;

struct Fixture {
    database: TestDatabase,
    store: PostgresStore,
    raw: PgConnection,
    issued: IssuedCode,
}

impl Fixture {
    async fn bootstrapped() -> Self {
        let database = TestDatabase::create().await;
        let store = database.store().await;
        store.migrate().await.expect("migrate");
        let raw = database.raw().await;
        let username = Username::parse("test-admin").expect("username");
        let outcome = store.bootstrap_administrator(&username).await;
        let BootstrapOutcome::Created(issued) = outcome.expect("bootstrap") else {
            panic!("expected a new administrator");
        };
        Self {
            database,
            store,
            raw,
            issued,
        }
    }

    async fn verify(&self, code: &EnrollmentCode) -> Result<VerifiedCode, EnrollmentRejection> {
        self.store
            .verify_code(&self.issued.username, code)
            .await
            .expect("verify")
    }

    async fn attempts(&mut self) -> i16 {
        sqlx::query_scalar("SELECT denied_attempts FROM enrollment_codes WHERE account_id = $1")
            .bind(self.issued.account_id)
            .fetch_one(&mut self.raw)
            .await
            .expect("attempts")
    }

    async fn verify_audits(&mut self) -> Vec<common::AuditRow> {
        let mut rows = audit_rows(&mut self.raw).await;
        rows.retain(|row| row.0 == "enrollment_code_verify");
        rows
    }

    async fn drop_database(self) {
        drop((self.store, self.raw));
        self.database.drop_database().await;
    }
}

fn wrong_code(right: &EnrollmentCode) -> EnrollmentCode {
    let first = if right.expose().starts_with('0') {
        "1"
    } else {
        "0"
    };
    EnrollmentCode::parse(&format!("{first}{}", &right.expose()[1..])).expect("code")
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn accepted_code_consumes_nothing_and_is_audited() {
    let mut fixture = Fixture::bootstrapped().await;
    for _ in 0..2 {
        let verified = fixture
            .verify(&fixture.issued.code)
            .await
            .expect("accepted");
        assert_eq!(verified.account_id, fixture.issued.account_id);
        assert!(verified.remaining <= Duration::from_secs(600));
        assert!(verified.remaining > Duration::from_secs(590));
    }
    assert_eq!(fixture.attempts().await, 0);
    let success = audit_row(
        "enrollment_code_verify",
        "success",
        "unauthenticated",
        Some(fixture.issued.account_id),
        None,
    );
    assert_eq!(fixture.verify_audits().await, vec![success; 2]);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn age_is_measured_by_the_database_clock() {
    let mut fixture = Fixture::bootstrapped().await;
    execute(
        &mut fixture.raw,
        "UPDATE enrollment_codes SET issued_at = clock_timestamp() - interval '590 seconds'",
    )
    .await;
    let verified = fixture
        .verify(&fixture.issued.code)
        .await
        .expect("accepted");
    assert!(verified.remaining <= Duration::from_secs(10));
    execute(
        &mut fixture.raw,
        "UPDATE enrollment_codes SET issued_at = clock_timestamp() - interval '600 seconds'",
    )
    .await;
    let expired = fixture.verify(&fixture.issued.code).await;
    assert_eq!(expired, Err(EnrollmentRejection::Expired));
    assert_eq!(fixture.attempts().await, 1);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn code_is_bound_to_account_and_purpose() {
    let mut fixture = Fixture::bootstrapped().await;
    execute(
        &mut fixture.raw,
        "INSERT INTO accounts (username, status) VALUES ('test-other', 'pending'); \
         INSERT INTO enrollment_codes (account_id, code_id, purpose, code_hash) \
         SELECT a.id, gen_random_uuid(), c.purpose, c.code_hash \
         FROM accounts a, enrollment_codes c WHERE a.username = 'test-other'",
    )
    .await;
    let other = Username::parse("test-other").expect("username");
    let copied = fixture
        .store
        .verify_code(&other, &fixture.issued.code)
        .await;
    assert_eq!(copied.expect("verify"), Err(EnrollmentRejection::WrongCode));

    // The account now expects a recovery code.
    execute(&mut fixture.raw, "UPDATE accounts SET activated_at = now()").await;
    let mismatch = fixture.verify(&fixture.issued.code).await;
    assert_eq!(mismatch, Err(EnrollmentRejection::PurposeMismatch));

    sqlx::query("UPDATE enrollment_codes SET purpose = $1")
        .bind(EnrollmentPurpose::Recovery.as_str())
        .execute(&mut fixture.raw)
        .await
        .expect("purpose");
    let relabelled = fixture.verify(&fixture.issued.code).await;
    assert_eq!(relabelled, Err(EnrollmentRejection::WrongCode));
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn denials_stop_being_audited_and_never_block_the_code() {
    let mut fixture = Fixture::bootstrapped().await;
    let wrong = wrong_code(&fixture.issued.code);
    for attempt in 1..=8 {
        let denied = fixture.verify(&wrong).await;
        assert_eq!(denied, Err(EnrollmentRejection::WrongCode));
        assert_eq!(fixture.attempts().await, attempt.min(5));
    }
    let accepted = fixture.verify(&fixture.issued.code).await;
    assert!(accepted.is_ok(), "{accepted:?}");
    let row = |outcome, reason| {
        audit_row(
            "enrollment_code_verify",
            outcome,
            "unauthenticated",
            Some(fixture.issued.account_id),
            reason,
        )
    };
    let mut expected = vec![row("denied", Some("wrong_code")); 5];
    expected.push(row("success", None));
    assert_eq!(fixture.verify_audits().await, expected);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn unknown_account_and_missing_code_leave_no_trace() {
    let mut fixture = Fixture::bootstrapped().await;
    let unknown = Username::parse("test-nobody").expect("username");
    let result = fixture.store.verify_code(&unknown, &fixture.issued.code);
    assert_eq!(
        result.await.expect("verify"),
        Err(EnrollmentRejection::UnknownAccount)
    );
    execute(&mut fixture.raw, "DELETE FROM enrollment_codes").await;
    let missing = fixture.verify(&fixture.issued.code).await;
    assert_eq!(missing, Err(EnrollmentRejection::NoCode));
    assert!(fixture.verify_audits().await.is_empty());
    fixture.drop_database().await;
}
