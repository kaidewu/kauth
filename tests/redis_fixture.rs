use std::path::PathBuf;
use std::time::{Duration, Instant};

use kauth::domain::SecretUrl;
use kauth::schemas::HealthStatus;
use kauth::services::HealthService;
use kauth::storage::{
    Dependencies, DependencyError, EphemeralStore, PostgresStore, SharedDependencies,
};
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

fn redis_url() -> SecretUrl {
    let raw = std::env::var("KAUTH_TEST_REDIS_URL").expect("KAUTH_TEST_REDIS_URL must be set");
    SecretUrl::redis(&raw).expect("fixture url must be rediss without #insecure")
}

fn ca_file() -> Option<PathBuf> {
    std::env::var_os("KAUTH_DEPENDENCY_CA_FILE").map(PathBuf::from)
}

async fn store() -> EphemeralStore {
    EphemeralStore::connect(&redis_url(), ca_file().as_deref())
        .await
        .expect("verified connection to fixture")
}

fn unique_key() -> String {
    format!("kauth:test:{}", Uuid::new_v4())
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_REDIS_URL"]
async fn put_new_with_ttl_sets_value_and_expiry() {
    let store = store().await;
    let key = unique_key();
    let created = store
        .put_new_with_ttl(&key, "v1", Duration::from_millis(500))
        .await
        .expect("put");
    assert!(created);
    assert_eq!(store.get(&key).await.expect("get").as_deref(), Some("v1"));
    let ttl = store.ttl_millis(&key).await.expect("pttl");
    assert!((1..=500).contains(&ttl), "{ttl}");
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_REDIS_URL"]
async fn second_put_does_not_overwrite() {
    let store = store().await;
    let key = unique_key();
    let ttl = Duration::from_secs(5);
    assert!(
        store
            .put_new_with_ttl(&key, "first", ttl)
            .await
            .expect("put")
    );
    assert!(
        !store
            .put_new_with_ttl(&key, "second", ttl)
            .await
            .expect("put")
    );
    assert_eq!(
        store.get(&key).await.expect("get").as_deref(),
        Some("first")
    );
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_REDIS_URL"]
async fn key_expires_within_deadline() {
    let store = store().await;
    let key = unique_key();
    store
        .put_new_with_ttl(&key, "v", Duration::from_millis(500))
        .await
        .expect("put");
    let deadline = Instant::now() + Duration::from_secs(3);
    while store.get(&key).await.expect("get").is_some() {
        assert!(Instant::now() < deadline, "key did not expire");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_REDIS_URL"]
async fn take_returns_a_value_once() {
    let store = store().await;
    let key = unique_key();
    let ttl = Duration::from_secs(5);
    assert!(store.put_new_with_ttl(&key, "v", ttl).await.expect("put"));
    let (first, second) = tokio::join!(store.take(&key), store.take(&key));
    let mut taken = [first.expect("take"), second.expect("take")];
    taken.sort();
    assert_eq!(taken, [None, Some("v".to_owned())]);
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_REDIS_URL"]
async fn self_check_and_ping_succeed() {
    let store = store().await;
    store.ping().await.expect("ping");
    store.self_check().await.expect("self check");
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_REDIS_URL"]
async fn untrusted_ca_is_rejected_as_tls() {
    let path = std::env::temp_dir().join(format!("kauth-untrusted-ca-{}.pem", Uuid::new_v4()));
    std::fs::write(&path, UNTRUSTED_CA).expect("write ca");
    let result = EphemeralStore::connect(&redis_url(), Some(&path)).await;
    let _ = std::fs::remove_file(&path);
    assert_eq!(result.err(), Some(DependencyError::Tls));
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_REDIS_URL and KAUTH_TEST_DATABASE_ADMIN_URL"]
async fn readiness_reports_ok_with_real_dependencies() {
    let admin = std::env::var("KAUTH_TEST_DATABASE_ADMIN_URL")
        .expect("KAUTH_TEST_DATABASE_ADMIN_URL must be set");
    let database_url = SecretUrl::postgres(&admin).expect("admin url");
    let postgres = PostgresStore::connect(&database_url, ca_file().as_deref())
        .await
        .expect("postgres");
    let slot = SharedDependencies::default();
    let service = HealthService::new(slot.clone());
    assert_eq!(service.ready().await, HealthStatus::Unavailable);
    let _ = slot.set(Dependencies {
        postgres,
        redis: store().await,
    });
    assert_eq!(service.ready().await, HealthStatus::Ok);
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_REDIS_URL"]
async fn wrong_hostname_is_rejected_as_tls() {
    let mut url = url::Url::parse(redis_url().expose()).expect("url");
    url.set_host(Some("127.0.0.1")).expect("host");
    let url = SecretUrl::redis(url.as_str()).expect("url");
    let result = EphemeralStore::connect(&url, ca_file().as_deref()).await;
    assert_eq!(result.err(), Some(DependencyError::Tls));
}
