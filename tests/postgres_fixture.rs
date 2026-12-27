mod common;

use std::path::PathBuf;

use common::TestDatabase;
use kauth::domain::SecretUrl;
use kauth::storage::{DependencyError, PostgresStore};
use url::Url;
use uuid::Uuid;

const UNTRUSTED_CA: &str = "-----BEGIN CERTIFICATE-----
MIIBgzCCASqgAwIBAgIUS7c2zKQ5Fut6lQyNbEz68t3Trg4wCgYIKoZIzj0EAwIw
JzElMCMGA1UEAwwca2F1dGggc3ludGhldGljIHVudHJ1c3RlZCBjYTAgFw0yNjEy
MjEwODM4NTVaGA8yMTI2MTEyNzA4Mzg1NVowJzElMCMGA1UEAwwca2F1dGggc3lu
dGhldGljIHVudHJ1c3RlZCBjYTBZMBMGByqGSM49AgEGCCqGSM49AwEHA0IABPnT
KcTkfFXSKikyVZATx0ic++5glykE1hBXsflCRmcZWYRRrkGSeSo2kcoBL2/1E9CB
hJnXKs08t8RuFtE+DmCjMjAwMB0GA1UdDgQWBBQjKZTMRp0VNmTVAJWKuhuBb1Xz
fTAPBgNVHRMBAf8EBTADAQH/MAoGCCqGSM49BAMCA0cAMEQCICk6KMT6JjN4kKz+
i/4riso4zNCDOFCNtMfaxQDWoNJFAiAtDzdnjbaAAcOLFk23Q5SKhGcoZxZeVimJ
x4c6cj1jEw==
-----END CERTIFICATE-----
";

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn fresh_database_migrates_once() {
    let database = TestDatabase::create().await;
    let store = database.store().await;
    store.ping().await.expect("ping");
    store.migrate().await.expect("migrate");
    assert_eq!(store.applied_migrations().await.expect("count"), 24);
    store.instance_id().await.expect("instance row");
    let mut raw = database.raw().await;
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM kauth_instance")
        .fetch_one(&mut raw)
        .await
        .expect("rows");
    assert_eq!(rows, 1);
    drop(raw);
    drop(store);
    database.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn restart_keeps_instance_id_and_applies_nothing() {
    let database = TestDatabase::create().await;
    let first = database.store().await;
    first.migrate().await.expect("migrate");
    let instance_id = first.instance_id().await.expect("instance id");
    drop(first);

    let second = database.store().await;
    second.migrate().await.expect("second migrate");
    assert_eq!(
        second.instance_id().await.expect("instance id"),
        instance_id
    );
    assert_eq!(second.applied_migrations().await.expect("count"), 24);
    drop(second);
    database.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn tampered_checksum_fails_migration() {
    let database = TestDatabase::create().await;
    let store = database.store().await;
    store.migrate().await.expect("migrate");
    let mut raw = database.raw().await;
    sqlx::query("UPDATE _sqlx_migrations SET checksum = '\\x00'::bytea WHERE version = 1")
        .execute(&mut raw)
        .await
        .expect("tamper");
    drop(raw);
    let result = store.migrate().await;
    assert!(
        matches!(result, Err(DependencyError::Migration { .. })),
        "{result:?}"
    );
    drop(store);
    database.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn untrusted_ca_is_rejected_as_tls() {
    let database = TestDatabase::create().await;
    let path = std::env::temp_dir().join(format!("kauth-untrusted-ca-{}.pem", Uuid::new_v4()));
    std::fs::write(&path, UNTRUSTED_CA).expect("write ca");
    let result = PostgresStore::connect(&database.url(), Some(&path)).await;
    let _ = std::fs::remove_file(&path);
    assert_eq!(result.err(), Some(DependencyError::Tls));
    database.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn wrong_hostname_is_rejected_as_tls() {
    let database = TestDatabase::create().await;
    let mut url = Url::parse(database.url().expose()).expect("url");
    url.set_host(Some("127.0.0.1")).expect("host");
    let url = SecretUrl::postgres(url.as_str()).expect("url");
    let ca = std::env::var_os("KAUTH_DEPENDENCY_CA_FILE").map(PathBuf::from);
    let result = PostgresStore::connect(&url, ca.as_deref()).await;
    assert_eq!(result.err(), Some(DependencyError::Tls));
    database.drop_database().await;
}
