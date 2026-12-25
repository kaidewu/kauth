mod common;

use std::time::{SystemTime, UNIX_EPOCH};

use common::TestDatabase;
use common::service::Service;
use common::signing_key::{rsa_pem, signing_key_pem};
use kauth::domain::SigningKey;

/// Signed once: every later run verifies this same token.
fn write_token(service: &Service) {
    let key = SigningKey::from_pem(signing_key_pem()).expect("test key");
    let expires = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_secs()
        + 3600;
    let claims =
        format!(r#"{{"iss":"https://auth.kauth.test","aud":"test-client","exp":{expires}}}"#);
    let token = key.sign(claims.as_bytes()).expect("sign");
    std::fs::write(service.dir.join("token"), token).expect("token file");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires fixtures, built web assets, openssl and pnpm"]
async fn a_standard_library_verifies_a_token_before_and_after_a_restart() {
    let database = TestDatabase::create().await;
    let mut service = Service::new(&database);
    write_token(&service);
    let verified = service.start().await && service.playwright("e2e/oidc-discovery.e2e.ts");

    let mut restarted = false;
    if verified {
        service.stop();
        restarted = service.start().await && service.playwright("e2e/oidc-discovery.e2e.ts");
    }

    let other = rsa_pem(2048);
    let mut replaced = false;
    if restarted {
        service.stop();
        std::fs::write(service.dir.join("signing-key"), &other).expect("signing key file");
        replaced = service.start().await && service.playwright("e2e/oidc-key-replaced.e2e.ts");
    }

    let log = std::fs::read_to_string(service.log_file()).expect("service log");
    drop(service);
    database.drop_database().await;

    assert!(verified, "discovery test failed");
    assert!(restarted, "discovery test failed after the restart");
    assert!(replaced, "replaced key test failed");
    // Positive control: an empty log would pass the leak scan.
    assert_eq!(log.matches("database_ready").count(), 3);
    for (index, pem) in [signing_key_pem(), &other].into_iter().enumerate() {
        let leaked = pem
            .lines()
            .filter(|line| !line.starts_with("-----"))
            .any(|line| log.contains(line));
        assert!(!leaked, "key {index} found in the service log");
    }
}
