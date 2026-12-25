mod common;

use common::service::Service;
use common::{TestDatabase, access_audit_rows, session_audit_rows};
use uuid::Uuid;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires fixtures, built web assets, Google Chrome, openssl, pnpm and node"]
async fn chrome_shares_one_sign_in_between_two_clients_and_ends_each_at_its_deadline() {
    let database = TestDatabase::create().await;
    let mut service = Service::new(&database);
    let passed = service.start().await && service.playwright("e2e/two-clients.e2e.ts");

    let saved = std::fs::read_to_string(service.dir.join("two-clients.json")).ok();
    let mut raw = database.raw().await;
    let access = access_audit_rows(&mut raw).await;
    let sessions = session_audit_rows(&mut raw).await;
    drop((raw, service));
    database.drop_database().await;

    assert!(passed, "two clients browser test failed");
    let saved: serde_json::Value =
        serde_json::from_str(&saved.expect("saved ids")).expect("ids json");
    let id = |key: &str| {
        saved[key]
            .as_str()
            .and_then(|id| Uuid::parse_str(id).ok())
            .expect("saved id")
    };
    let member = id("memberId");

    let member_sign_ins = sessions
        .iter()
        .filter(|row| row.0 == "sign_in" && row.1 == "success" && row.3 == Some(member))
        .count();
    assert_eq!(member_sign_ins, 1, "one passkey verification");

    let denied: Vec<_> = access
        .into_iter()
        .filter(|row| row.7.as_deref() == Some("no_allowed_group"))
        .map(|row| (row.3, row.5))
        .collect();
    let by = |key: &str| (Some(member), Some(id(key)));
    assert_eq!(denied, [by("clientOne"), by("clientTwo")]);
}
