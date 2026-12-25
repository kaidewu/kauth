mod common;

use common::service::Service;
use common::{TestDatabase, application_audit_rows};
use kauth::domain::{BrowserToken, TokenPurpose};
use uuid::Uuid;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires fixtures, built web assets, Google Chrome, openssl and pnpm"]
async fn chrome_registers_applications_that_survive_a_restart() {
    let database = TestDatabase::create().await;
    let mut service = Service::new(&database);
    let created = service.start().await && service.playwright("e2e/applications.e2e.ts");

    let mut restarted = false;
    let mut saved = Vec::new();
    if created {
        service.stop();
        let json = std::fs::read_to_string(service.dir.join("applications.json")).expect("saved");
        let json: serde_json::Value = serde_json::from_str(&json).expect("saved json");
        saved = ["wiki", "photos"]
            .map(|key| {
                let field = |name: &str| json[key][name].as_str().expect("saved field");
                let id = Uuid::parse_str(field("id")).expect("saved id");
                let secret = BrowserToken::parse(field("secret")).expect("saved secret");
                (id, secret.hash(TokenPurpose::ClientSecret).to_vec())
            })
            .into();
        restarted = service.start().await && service.playwright("e2e/applications-restart.e2e.ts");
    }

    let mut raw = database.raw().await;
    let hashes: Vec<(Uuid, Vec<u8>)> = sqlx::query_as("SELECT id, secret_hash FROM applications")
        .fetch_all(&mut raw)
        .await
        .expect("applications");
    let admin: Option<Uuid> = sqlx::query_scalar("SELECT id FROM accounts")
        .fetch_optional(&mut raw)
        .await
        .expect("administrator");
    let audit = application_audit_rows(&mut raw).await;
    drop((raw, service));
    database.drop_database().await;

    assert!(created, "applications browser test failed");
    assert!(restarted, "restart browser test failed");
    assert_eq!(hashes.len(), 2);
    for row in &saved {
        assert!(hashes.contains(row), "no row holds the hash for {}", row.0);
    }
    let success = |id: Uuid| {
        (
            "application_register".to_owned(),
            "success".to_owned(),
            "account".to_owned(),
            admin,
            None,
            Some(id),
            None,
        )
    };
    assert_eq!(audit, [success(saved[0].0), success(saved[1].0)]);
}
