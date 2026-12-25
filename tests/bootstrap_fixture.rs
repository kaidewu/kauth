mod common;

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::Arc;

use common::signing_key::signing_key_pem;
use common::{TestDatabase, audit_row, audit_rows, count, execute};
use kauth::domain::{EnrollmentCode, EnrollmentRejection, Username};
use kauth::storage::{
    BootstrapOutcome, DependencyError, InitialAdministratorOutcome, PostgresStore, ReissueOutcome,
};
use sqlx::PgConnection;
use tokio::sync::Barrier;
use uuid::Uuid;

const UNREACHABLE_REDIS: &str = "rediss://127.0.0.1:1\n";

fn name(raw: &str) -> Username {
    Username::parse(raw).expect("synthetic username")
}

async fn migrated() -> (TestDatabase, PostgresStore, PgConnection) {
    let database = TestDatabase::create().await;
    let store = database.store().await;
    store.migrate().await.expect("migrate");
    let raw = database.raw().await;
    (database, store, raw)
}

fn run_cli(database: &TestDatabase, args: &[&str], stdin: impl AsRef<[u8]>) -> Output {
    let dir = std::env::temp_dir().join(format!("kauth-cli-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("scratch");
    std::fs::write(dir.join("db"), database.url().expose()).expect("db file");
    std::fs::write(dir.join("redis"), UNREACHABLE_REDIS).expect("redis file");
    std::fs::write(dir.join("signing-key"), signing_key_pem()).expect("signing key file");
    let mut command = Command::new(env!("CARGO_BIN_EXE_kauth"));
    command
        .args(args)
        .env_clear()
        .env("KAUTH_PUBLIC_URL", "https://auth.example.com")
        .env("KAUTH_DATABASE_URL_FILE", dir.join("db"))
        .env("KAUTH_REDIS_URL_FILE", dir.join("redis"))
        .env("KAUTH_SIGNING_KEY_FILE", dir.join("signing-key"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(ca) = std::env::var_os("KAUTH_DEPENDENCY_CA_FILE") {
        command.env("KAUTH_DATABASE_CA_FILE", PathBuf::from(ca));
    }
    let mut child = command.spawn().expect("spawn");
    let mut input = child.stdin.take().expect("stdin");
    let _ = input.write_all(stdin.as_ref());
    drop(input);
    let output = child.wait_with_output().expect("output");
    let _ = std::fs::remove_dir_all(dir);
    output
}

fn printed_code(output: &Output) -> EnrollmentCode {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let line = stdout
        .lines()
        .find_map(|l| l.strip_prefix("code: "))
        .expect("code line");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains(line), "code on stderr");
    assert!(!stderr.contains(&line.replace('-', "")), "code on stderr");
    EnrollmentCode::parse(line).expect("code")
}

fn assert_refused(output: &Output, reason: &str) {
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("bootstrap_refused"), "{stderr}");
    assert!(stderr.contains(reason), "{stderr}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn concurrent_bootstraps_create_one_administrator() {
    let (database, store, mut raw) = migrated().await;
    let barrier = Arc::new(Barrier::new(8));
    let mut tasks = Vec::new();
    for i in 0..8 {
        let store = database.store().await;
        store.ping().await.expect("warm up");
        let barrier = barrier.clone();
        tasks.push(tokio::spawn(async move {
            barrier.wait().await;
            store
                .bootstrap_administrator(&name(&format!("test-admin-{i}")))
                .await
        }));
    }
    let (mut created, mut refused) = (Vec::new(), 0);
    for task in tasks {
        match task.await.expect("join").expect("bootstrap") {
            BootstrapOutcome::Created(issued) => created.push(issued.account_id),
            BootstrapOutcome::AlreadyInitialized => refused += 1,
        }
    }
    assert_eq!((created.len(), refused), (1, 7));
    assert_eq!(count(&mut raw, "accounts").await, 1);
    assert_eq!(count(&mut raw, "enrollment_codes").await, 1);

    let target = Some(created[0]);
    let success = |operation| audit_row(operation, "success", "operator", target, None);
    let mut expected = vec![
        success("administrator_bootstrap"),
        success("enrollment_code_issue"),
    ];
    expected.extend(std::iter::repeat_n(
        audit_row(
            "administrator_bootstrap",
            "denied",
            "operator",
            target,
            Some("already_initialized"),
        ),
        7,
    ));
    assert_eq!(audit_rows(&mut raw).await, expected);
    drop((store, raw));
    database.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn cli_bootstraps_once_without_redis() {
    let database = TestDatabase::create().await;
    let unmigrated = run_cli(&database, &["bootstrap-admin"], "test-admin\n");
    assert_eq!(unmigrated.status.code(), Some(1), "{unmigrated:?}");
    assert!(unmigrated.stdout.is_empty());

    let store = database.store().await;
    store.migrate().await.expect("migrate");
    for input in [&b"no spaces\n"[..], b"\xff\xfe\n"] {
        let invalid = run_cli(&database, &["bootstrap-admin"], input);
        assert_eq!(invalid.status.code(), Some(2), "{invalid:?}");
        assert!(invalid.stdout.is_empty());
    }

    let first = run_cli(&database, &["bootstrap-admin"], "  Test-Admin \n");
    assert_eq!(first.status.code(), Some(0), "{first:?}");
    let stdout = String::from_utf8_lossy(&first.stdout);
    assert!(stdout.contains("username: test-admin\n"), "{stdout}");
    assert!(stdout.contains("expires in 600 seconds\n"), "{stdout}");
    assert!(stdout.contains("https://auth.example.com/enroll\n"));
    let code = printed_code(&first);
    let verified = store.verify_code(&name("test-admin"), &code).await;
    assert!(verified.expect("verify").is_ok());

    database.store().await.migrate().await.expect("re-migrate");
    let second = run_cli(&database, &["bootstrap-admin"], "test-other\n");
    assert_refused(&second, "already_initialized");
    let mut raw = database.raw().await;
    assert_eq!(count(&mut raw, "accounts").await, 1);
    drop((store, raw));
    database.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn reissue_works_only_while_pending() {
    let (database, store, mut raw) = migrated().await;
    let early = run_cli(&database, &["reissue-admin-code"], "");
    assert_refused(&early, "not_initialized");
    assert_eq!(count(&mut raw, "accounts").await, 0);

    let first = run_cli(&database, &["bootstrap-admin"], "test-admin\n");
    let old = printed_code(&first);
    let again = run_cli(&database, &["reissue-admin-code"], "");
    assert_eq!(again.status.code(), Some(0), "{again:?}");
    let new = printed_code(&again);
    let username = name("test-admin");
    let stale = store.verify_code(&username, &old).await.expect("verify");
    assert_eq!(stale, Err(EnrollmentRejection::WrongCode));
    let fresh = store.verify_code(&username, &new).await.expect("verify");
    assert!(fresh.is_ok());
    assert_eq!(count(&mut raw, "enrollment_codes").await, 1);

    // Recovery state: pending again but activated before.
    execute(&mut raw, "UPDATE accounts SET activated_at = now()").await;
    let outcome = store.reissue_administrator_code().await.expect("reissue");
    let ReissueOutcome::Issued(recovery) = outcome else {
        panic!("a pending account in recovery gets a new code");
    };
    let purpose: String = sqlx::query_scalar("SELECT purpose FROM enrollment_codes")
        .fetch_one(&mut raw)
        .await
        .expect("purpose");
    assert_eq!(purpose, "recovery");
    let superseded = store.verify_code(&username, &new).await.expect("verify");
    assert_eq!(superseded, Err(EnrollmentRejection::WrongCode));
    let current = store.verify_code(&username, &recovery.code).await;
    assert!(current.expect("verify").is_ok());
    execute(&mut raw, "UPDATE accounts SET status = 'active'").await;
    let active = run_cli(&database, &["reissue-admin-code"], "");
    assert_refused(&active, "not_pending");

    let rows = audit_rows(&mut raw).await;
    assert_eq!(rows[0].4.as_deref(), Some("not_initialized"));
    assert_eq!(rows[0].3, None);
    let last = rows.last().expect("rows");
    assert_eq!(
        (last.0.as_str(), last.1.as_str(), last.4.as_deref()),
        ("enrollment_code_issue", "denied", Some("not_pending"))
    );
    drop((store, raw));
    database.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn recover_admin_works_without_redis_and_never_reopens_bootstrap() {
    let (database, store, mut raw) = migrated().await;
    let early = run_cli(&database, &["recover-admin"], "");
    assert_refused(&early, "not_initialized");
    assert_eq!(count(&mut raw, "accounts").await, 0);

    let first = run_cli(&database, &["bootstrap-admin"], "test-admin\n");
    assert_eq!(first.status.code(), Some(0), "{first:?}");
    let activate = "UPDATE accounts SET status = 'active', activated_at = now()";
    execute(&mut raw, activate).await;
    let marker = "SELECT b::text FROM administrator_bootstrap b";
    let before: String = sqlx::query_scalar(marker)
        .fetch_one(&mut raw)
        .await
        .expect("marker");

    let recovered = run_cli(&database, &["recover-admin"], "");
    assert_eq!(recovered.status.code(), Some(0), "{recovered:?}");
    let stdout = String::from_utf8_lossy(&recovered.stdout);
    assert_eq!(stdout.lines().count(), 4, "{stdout}");
    assert!(stdout.starts_with("username: test-admin\n"), "{stdout}");
    assert!(stdout.contains("expires in 600 seconds\n"), "{stdout}");
    assert!(stdout.ends_with("enroll at: https://auth.example.com/enroll\n"));
    let stderr = String::from_utf8_lossy(&recovered.stderr);
    assert!(stderr.contains("administrator_recovered"), "{stderr}");
    let code = printed_code(&recovered);
    let verified = store.verify_code(&name("test-admin"), &code).await;
    assert!(verified.expect("verify").is_ok());

    assert_refused(&run_cli(&database, &["recover-admin"], ""), "not_active");
    let pending = run_cli(&database, &["bootstrap-admin"], "test-other\n");
    assert_refused(&pending, "already_initialized");
    execute(&mut raw, activate).await;
    let enrolled = run_cli(&database, &["bootstrap-admin"], "test-other\n");
    assert_refused(&enrolled, "already_initialized");

    let after: String = sqlx::query_scalar(marker)
        .fetch_one(&mut raw)
        .await
        .expect("marker");
    assert_eq!(after, before);
    assert_eq!(count(&mut raw, "accounts").await, 1);
    drop((store, raw));
    database.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn failed_audit_insert_rolls_back_the_bootstrap() {
    let (database, store, mut raw) = migrated().await;
    execute(
        &mut raw,
        "ALTER TABLE audit_events ADD CHECK (operation <> 'enrollment_code_issue')",
    )
    .await;
    let result = store.bootstrap_administrator(&name("test-admin")).await;
    assert_eq!(result.err(), Some(DependencyError::Other));
    for table in ["accounts", "enrollment_codes", "audit_events"] {
        assert_eq!(count(&mut raw, table).await, 0, "{table}");
    }
    let marker: Option<Uuid> = sqlx::query_scalar("SELECT account_id FROM administrator_bootstrap")
        .fetch_one(&mut raw)
        .await
        .expect("marker");
    assert_eq!(marker, None);
    drop((store, raw));
    database.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn missing_marker_row_fails_closed() {
    let (database, store, mut raw) = migrated().await;
    execute(&mut raw, "DELETE FROM administrator_bootstrap").await;
    let result = store.bootstrap_administrator(&name("test-admin")).await;
    assert_eq!(result.err(), Some(DependencyError::Other));
    assert_eq!(count(&mut raw, "accounts").await, 0);
    drop((store, raw));
    database.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn a_disabled_administrator_refuses_both_commands() {
    let (database, store, mut raw) = migrated().await;
    let first = run_cli(&database, &["bootstrap-admin"], "test-admin\n");
    assert_eq!(first.status.code(), Some(0), "{first:?}");
    // Never activated, so only the status refuses the reissue.
    execute(&mut raw, "UPDATE accounts SET status = 'disabled'").await;
    let state = "SELECT concat(a::text, c::text) FROM accounts a, enrollment_codes c";
    let before: String = sqlx::query_scalar(state)
        .fetch_one(&mut raw)
        .await
        .expect("state");

    let reissued = run_cli(&database, &["reissue-admin-code"], "");
    assert_refused(&reissued, "not_pending");
    let bootstrapped = run_cli(&database, &["bootstrap-admin"], "test-other\n");
    assert_refused(&bootstrapped, "already_initialized");

    let after: String = sqlx::query_scalar(state)
        .fetch_one(&mut raw)
        .await
        .expect("state");
    assert_eq!(after, before);
    assert_eq!(count(&mut raw, "accounts").await, 1);
    drop((store, raw));
    database.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn initial_administrator_is_created_once_and_renewed_until_activated() {
    use InitialAdministratorOutcome as Outcome;
    let (database, store, mut raw) = migrated().await;
    let username = name("test-admin");
    let code = EnrollmentCode::parse("0123-4567-89AB-CDEF").expect("code");
    let prepare = async || {
        store
            .prepare_initial_administrator(&username, &code)
            .await
            .expect("prepare")
    };

    assert_eq!(prepare().await, Outcome::Created);
    execute(
        &mut raw,
        "UPDATE enrollment_codes SET issued_at = clock_timestamp() - interval '23 hours'",
    )
    .await;
    let late = store.verify_code(&username, &code).await.expect("verify");
    assert!(late.is_ok(), "{late:?}");
    execute(
        &mut raw,
        "UPDATE enrollment_codes SET issued_at = clock_timestamp() - interval '24 hours'",
    )
    .await;
    let expired = store.verify_code(&username, &code).await.expect("verify");
    assert_eq!(expired, Err(EnrollmentRejection::Expired));

    execute(&mut raw, "UPDATE enrollment_codes SET denied_attempts = 5").await;
    assert_eq!(prepare().await, Outcome::Renewed);
    let renewed = store.verify_code(&username, &code).await.expect("verify");
    assert!(renewed.is_ok(), "{renewed:?}");
    let second = run_cli(&database, &["bootstrap-admin"], "test-other\n");
    assert_refused(&second, "already_initialized");

    // A code from the command line goes back to ten minutes.
    let reissued = printed_code(&run_cli(&database, &["reissue-admin-code"], ""));
    execute(
        &mut raw,
        "UPDATE enrollment_codes SET issued_at = clock_timestamp() - interval '1 hours'",
    )
    .await;
    let expired = store
        .verify_code(&username, &reissued)
        .await
        .expect("verify");
    assert_eq!(expired, Err(EnrollmentRejection::Expired));

    let events = count(&mut raw, "audit_events").await;
    for state in [
        "UPDATE accounts SET status = 'active', activated_at = now()",
        "UPDATE accounts SET status = 'pending'",
        "UPDATE accounts SET status = 'disabled', activated_at = NULL",
    ] {
        execute(&mut raw, state).await;
        assert_eq!(prepare().await, Outcome::Ignored, "{state}");
    }
    let old = store.verify_code(&username, &code).await.expect("verify");
    assert_eq!(old, Err(EnrollmentRejection::WrongCode));
    assert_eq!(count(&mut raw, "accounts").await, 1);
    assert_eq!(count(&mut raw, "audit_events").await, events + 1);
    drop((store, raw));
    database.drop_database().await;
}
