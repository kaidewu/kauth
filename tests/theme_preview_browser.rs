mod common;

use common::TestDatabase;
use common::service::Service;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires fixtures, built web assets, Google Chrome, openssl and pnpm"]
async fn chrome_previews_a_theme_and_keeps_it_away_from_the_console() {
    let database = TestDatabase::create().await;
    let mut service = Service::new(&database);
    let passed = service.start().await && service.playwright("e2e/theme-preview.e2e.ts");

    drop(service);
    database.drop_database().await;

    assert!(passed, "e2e/theme-preview.e2e.ts failed");
}
