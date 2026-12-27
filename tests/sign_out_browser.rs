mod common;

use common::TestDatabase;
use common::service::Service;
use uuid::Uuid;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires fixtures, built web assets, Google Chrome, openssl and pnpm"]
async fn chrome_signs_out_of_kauth_from_an_application_on_another_site() {
    let database = TestDatabase::create().await;
    let mut service = Service::new(&database);
    let passed = service.start().await && service.playwright("e2e/sign-out.e2e.ts");

    let saved = std::fs::read_to_string(service.dir.join("sign-out.json")).ok();
    let mut raw = database.raw().await;
    let ended: Vec<(String, Option<Uuid>, Option<Uuid>)> = sqlx::query_as(
        "SELECT outcome, actor_account_id, application_id FROM audit_events \
         WHERE operation = 'session_end' ORDER BY id",
    )
    .fetch_all(&mut raw)
    .await
    .expect("audit rows");
    drop((raw, service));
    database.drop_database().await;

    assert!(passed, "sign-out browser test failed");
    let saved: serde_json::Value =
        serde_json::from_str(&saved.expect("saved ids")).expect("ids json");
    let id = |key: &str| {
        saved[key]
            .as_str()
            .and_then(|id| Uuid::parse_str(id).ok())
            .expect("saved id")
    };
    let row = (
        "success".to_owned(),
        Some(id("memberId")),
        Some(id("clientId")),
    );
    assert_eq!(ended, vec![row; 5]);
}
