mod common;

use common::service::Service;
use common::{TestDatabase, access_audit_rows, session_audit_rows};
use uuid::Uuid;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires fixtures, built web assets, Google Chrome, openssl and pnpm"]
async fn chrome_authorizes_a_client_on_another_site_and_records_each_decision() {
    let database = TestDatabase::create().await;
    let mut service = Service::new(&database);
    let passed = service.start().await && service.playwright("e2e/authorize.e2e.ts");

    let saved = std::fs::read_to_string(service.dir.join("authorize.json")).ok();
    let mut raw = database.raw().await;
    let access = access_audit_rows(&mut raw).await;
    let sessions = session_audit_rows(&mut raw).await;
    drop((raw, service));
    database.drop_database().await;

    assert!(passed, "authorize browser test failed");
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
        .filter(|row| row.0 == "application_access")
        .collect();
    let decision = |reason: Option<&str>| {
        (
            "application_access".to_owned(),
            reason.map_or("success", |_| "denied").to_owned(),
            "account".to_owned(),
            Some(member),
            Some(member),
            Some(application),
            None,
            reason.map(str::to_owned),
        )
    };
    let no_group = Some("no_allowed_group");
    assert_eq!(
        decisions,
        [
            decision(None),
            decision(None),
            // The denial page, then its link back to the application.
            decision(no_group),
            decision(no_group),
            decision(None),
            decision(Some("not_active")),
        ]
    );
    let member_sign_ins = sessions
        .iter()
        .filter(|row| row.0 == "sign_in" && row.1 == "success" && row.3 == Some(member))
        .count();
    assert_eq!(member_sign_ins, 1);
}
