mod common;

use common::TestDatabase;
use common::service::Service;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires fixtures, built web assets, Google Chrome, openssl and pnpm"]
async fn chrome_reviews_security_events_that_a_member_cannot_read() {
    let database = TestDatabase::create().await;
    let mut service = Service::new(&database);
    let passed = service.start().await && service.playwright("e2e/audit.e2e.ts");

    drop(service);
    database.drop_database().await;

    assert!(passed, "audit browser test failed");
}
