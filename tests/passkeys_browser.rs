mod common;

use common::service::Service;
use common::{TestDatabase, passkey_audit_rows};
use uuid::Uuid;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires fixtures, built web assets, Google Chrome, openssl and pnpm"]
async fn chrome_replaces_a_passkey_and_the_removed_one_no_longer_signs_in() {
    let database = TestDatabase::create().await;
    let mut service = Service::new(&database);
    let replaced = service.start().await && service.playwright("e2e/passkeys.e2e.ts");

    let mut raw = database.raw().await;
    let member: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM accounts WHERE username = 'test-member'")
            .fetch_optional(&mut raw)
            .await
            .expect("member");
    let passkeys: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM passkeys WHERE account_id = $1")
        .bind(member)
        .fetch_all(&mut raw)
        .await
        .expect("passkeys");
    let audit = passkey_audit_rows(&mut raw).await;
    drop((raw, service));
    database.drop_database().await;

    assert!(replaced, "passkeys browser test failed");
    assert_eq!(passkeys.len(), 1);
    let added = Some(passkeys[0]);
    let removed = audit.get(1).and_then(|row| row.4);
    assert!(removed.is_some() && removed != added);
    let row = |operation: &str, passkey: Option<Uuid>| {
        (
            operation.to_owned(),
            "success".to_owned(),
            member,
            member,
            passkey,
            None,
        )
    };
    assert_eq!(
        audit,
        [row("passkey_add", added), row("passkey_remove", removed)]
    );
}
