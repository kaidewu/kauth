mod common;

use common::service::Service;
use common::{TestDatabase, application_audit_rows};
use uuid::Uuid;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires fixtures, built web assets, Google Chrome, openssl and pnpm"]
async fn chrome_deletes_applications_and_keeps_their_last_name() {
    let database = TestDatabase::create().await;
    let mut service = Service::new(&database);
    let passed = service.start().await && service.playwright("e2e/application-delete.e2e.ts");
    let saved = std::fs::read_to_string(service.dir.join("application-delete.json")).ok();

    let mut raw = database.raw().await;
    let audit = application_audit_rows(&mut raw).await;
    let applications: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM applications ORDER BY name")
        .fetch_all(&mut raw)
        .await
        .expect("applications");
    let kept: Vec<(Uuid, String)> =
        sqlx::query_as("SELECT id, name FROM deleted_names ORDER BY name")
            .fetch_all(&mut raw)
            .await
            .expect("kept names");
    drop((raw, service));
    database.drop_database().await;

    assert!(passed, "application delete browser test failed");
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
    let (reused, long) = (id("reusedId"), id("longId"));

    // By name: the 64 letter one, then the one that reused a freed name.
    assert_eq!(applications, [long, reused]);
    assert_eq!(
        kept,
        [
            (wiki, "test-notes".to_owned()),
            (photos, "test-photos".to_owned()),
        ]
    );

    let row = |operation: &str, application: Uuid| {
        (
            operation.to_owned(),
            "success".to_owned(),
            "account".to_owned(),
            Some(admin),
            None,
            Some(application),
            None,
        )
    };
    assert_eq!(
        audit,
        [
            row("application_register", wiki),
            row("application_edit", wiki),
            row("application_delete", wiki),
            row("application_register", photos),
            row("application_delete", photos),
            row("application_register", reused),
            row("application_register", long),
        ]
    );
}
