mod common;

use common::service::Service;
use common::{TestDatabase, access_audit_rows};
use uuid::Uuid;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires fixtures, built web assets, Google Chrome, openssl, pnpm and node"]
async fn chrome_signs_in_to_the_example_client_and_keeps_the_identity_across_a_rename() {
    let database = TestDatabase::create().await;
    let mut service = Service::new(&database);
    let passed = service.start().await && service.playwright("e2e/web-client.e2e.ts");

    let saved = std::fs::read_to_string(service.dir.join("web-client.json")).ok();
    let mut raw = database.raw().await;
    let access = access_audit_rows(&mut raw).await;
    drop((raw, service));
    database.drop_database().await;

    assert!(passed, "web client browser test failed");
    let saved: serde_json::Value =
        serde_json::from_str(&saved.expect("saved ids")).expect("ids json");
    let id = |key: &str| {
        saved[key]
            .as_str()
            .and_then(|id| Uuid::parse_str(id).ok())
            .expect("saved id")
    };
    let (member, application) = (id("memberId"), id("clientId"));

    let decisions: Vec<_> = access
        .into_iter()
        .filter(|row| row.0 == "application_access" || row.0 == "token_exchange")
        .collect();
    let success = |operation: &str| {
        (
            operation.to_owned(),
            "success".to_owned(),
            "account".to_owned(),
            Some(member),
            Some(member),
            Some(application),
            None,
            None,
        )
    };
    // Each sign-in: the authorization, then the exchange, which decides access again.
    let sign_in = ["application_access", "application_access", "token_exchange"];
    let expected: Vec<_> = sign_in.iter().chain(&sign_in).map(|o| success(o)).collect();
    assert_eq!(decisions, expected);
}
