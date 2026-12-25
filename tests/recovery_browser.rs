mod common;

use common::service::Service;
use common::{TestDatabase, account_audit_rows};
use uuid::Uuid;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires fixtures, built web assets, Google Chrome, openssl and pnpm"]
async fn chrome_recovers_a_member_and_the_administrator_through_fresh_enrollment() {
    let database = TestDatabase::create().await;
    let mut service = Service::new(&database);
    let recovered = service.start().await && service.playwright("e2e/recovery.e2e.ts");
    let seen: Option<[Uuid; 2]> = std::fs::read(service.dir.join("account-ids.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok());

    let mut raw = database.raw().await;
    let accounts: Vec<(Uuid, String, i64)> = sqlx::query_as(
        "SELECT a.id, a.status, count(p.id) FROM accounts a \
         LEFT JOIN passkeys p ON p.account_id = a.id \
         GROUP BY a.id ORDER BY a.is_administrator DESC",
    )
    .fetch_all(&mut raw)
    .await
    .expect("accounts");
    let audit: Vec<_> = account_audit_rows(&mut raw)
        .await
        .into_iter()
        .filter(|row| row.0 == "account_recover")
        .collect();
    drop((raw, service));
    database.drop_database().await;

    assert!(recovered, "recovery browser test failed");
    let [admin, member] = seen.expect("account ids");
    let active = |id| (id, "active".to_owned(), 1);
    assert_eq!(accounts, [active(admin), active(member)]);
    let row = |kind: &str, actor: Option<Uuid>, target: Uuid| {
        (
            "account_recover".to_owned(),
            "success".to_owned(),
            kind.to_owned(),
            actor,
            Some(target),
            None,
        )
    };
    assert_eq!(
        audit,
        [
            row("account", Some(admin), member),
            row("operator", None, admin),
        ]
    );
}
