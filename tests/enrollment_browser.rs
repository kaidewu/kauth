mod common;

use common::service::Service;
use common::{TestDatabase, audit_rows, count};

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires fixtures, built web assets, Google Chrome, openssl and pnpm"]
async fn chrome_enrolls_the_administrator_with_user_verification() {
    let database = TestDatabase::create().await;
    let mut service = Service::new(&database);
    let passed = service.start().await && service.playwright("e2e/enrollment.e2e.ts");

    let mut raw = database.raw().await;
    let passkeys = count(&mut raw, "passkeys").await;
    let audit: Vec<_> = audit_rows(&mut raw)
        .await
        .into_iter()
        .filter(|row| row.0 == "enrollment_complete")
        .map(|row| (row.1, row.4))
        .collect();
    drop((raw, service));
    database.drop_database().await;

    assert!(passed, "browser test failed");
    assert_eq!(passkeys, 1);
    assert_eq!(
        audit,
        [
            ("denied".to_owned(), Some("passkey_invalid".to_owned())),
            ("success".to_owned(), None),
        ]
    );
}
