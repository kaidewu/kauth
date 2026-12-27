mod common;

use common::service::Service;
use common::{TestDatabase, application_audit_rows};
use uuid::Uuid;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires fixtures, built web assets, Google Chrome, openssl and pnpm"]
async fn chrome_edits_applications_and_renews_their_secret() {
    let database = TestDatabase::create().await;
    let mut service = Service::new(&database);
    let passed = service.start().await && service.playwright("e2e/application-edit.e2e.ts");
    let saved = std::fs::read_to_string(service.dir.join("application-edit.json")).ok();

    let mut raw = database.raw().await;
    let audit = application_audit_rows(&mut raw).await;
    drop((raw, service));
    database.drop_database().await;

    assert!(passed, "application edit browser test failed");
    let saved: serde_json::Value =
        serde_json::from_str(&saved.expect("saved ids")).expect("ids json");
    let id = |key: &str| {
        saved[key]
            .as_str()
            .and_then(|id| Uuid::parse_str(id).ok())
            .expect("saved id")
    };
    let admin = id("adminId");
    let (wiki, photos) = (id("wikiId"), id("photosId"));

    let row = |operation: &str, application: Uuid, reason: Option<&str>| {
        let outcome = if reason.is_some() {
            "denied"
        } else {
            "success"
        };
        (
            operation.to_owned(),
            outcome.to_owned(),
            "account".to_owned(),
            Some(admin),
            None,
            Some(application),
            reason.map(str::to_owned),
        )
    };
    // The unchanged save writes nothing. A renewal whose answer is lost or dropped still happened.
    assert_eq!(
        audit,
        [
            row("application_register", wiki, None),
            row("application_register", photos, None),
            row("application_edit", wiki, None),
            row("application_edit", wiki, Some("application_name_taken")),
            row("application_secret_renew", wiki, None),
            row("application_secret_renew", wiki, None),
            row("application_secret_renew", wiki, None),
            row("application_edit", photos, None),
        ]
    );
}
