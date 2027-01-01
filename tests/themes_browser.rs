mod common;

use common::TestDatabase;
use common::service::Service;

async fn run(file: &str) {
    let database = TestDatabase::create().await;
    let mut service = Service::new(&database);
    let passed = service.start().await && service.playwright(file);

    drop(service);
    database.drop_database().await;

    assert!(passed, "{file} failed");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires fixtures, built web assets, Google Chrome, openssl and pnpm"]
async fn chrome_signs_in_through_a_built_in_theme() {
    run("e2e/themes.e2e.ts").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires fixtures, built web assets, Google Chrome, openssl and pnpm"]
async fn chrome_shows_the_built_in_themes() {
    run("e2e/theme-looks.e2e.ts").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires fixtures, built web assets, Google Chrome, openssl and pnpm"]
async fn chrome_keeps_a_hostile_scene_harmless() {
    run("e2e/theme-scene.e2e.ts").await;
}
