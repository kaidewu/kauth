mod common;

use common::service::Service;
use common::{TestDatabase, account_audit_rows};
use uuid::Uuid;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires fixtures, built web assets, Google Chrome, openssl and pnpm"]
async fn chrome_creates_a_member_who_enrolls_without_console_access() {
    let database = TestDatabase::create().await;
    let mut service = Service::new(&database);
    let passed = service.start().await && service.playwright("e2e/accounts.e2e.ts");

    let mut raw = database.raw().await;
    let accounts: Vec<(Uuid, String, String, bool)> = sqlx::query_as(
        "SELECT id, username, status, is_administrator FROM accounts ORDER BY username",
    )
    .fetch_all(&mut raw)
    .await
    .expect("accounts");
    // The bootstrap rows have the operator as actor.
    let audit: Vec<_> = account_audit_rows(&mut raw)
        .await
        .into_iter()
        .filter(|row| row.2 == "account")
        .collect();
    drop((raw, service));
    database.drop_database().await;

    assert!(passed, "accounts browser test failed");
    let [(admin, _, _, true), (member, member_name, status, false)] = accounts.as_slice() else {
        panic!("expected an administrator and a member: {accounts:?}");
    };
    assert_eq!(
        (member_name.as_str(), status.as_str()),
        ("test-member", "active")
    );
    let row = |operation: &str| {
        (
            operation.to_owned(),
            "success".to_owned(),
            "account".to_owned(),
            Some(*admin),
            Some(*member),
            None,
        )
    };
    assert_eq!(
        audit,
        [
            row("account_create"),
            row("enrollment_code_issue"),
            row("enrollment_code_issue"),
        ]
    );
}
