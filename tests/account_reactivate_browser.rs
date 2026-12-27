mod common;

use common::service::Service;
use common::{TestDatabase, account_audit_rows};
use uuid::Uuid;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires fixtures, built web assets, Google Chrome, openssl and pnpm"]
async fn chrome_reactivates_accounts_with_what_they_had() {
    let database = TestDatabase::create().await;
    let mut service = Service::new(&database);
    let passed = service.start().await && service.playwright("e2e/account-reactivate.e2e.ts");
    let saved = std::fs::read_to_string(service.dir.join("account-reactivate.json")).ok();

    let mut raw = database.raw().await;
    let accounts: Vec<(Uuid, String, bool)> =
        sqlx::query_as("SELECT id, status, is_administrator FROM accounts ORDER BY username")
            .fetch_all(&mut raw)
            .await
            .expect("accounts");
    let memberships: Vec<Uuid> =
        sqlx::query_scalar("SELECT account_id FROM group_members WHERE group_id = $1")
            .bind(
                saved
                    .as_deref()
                    .and_then(|saved| serde_json::from_str::<serde_json::Value>(saved).ok())
                    .and_then(|saved| Uuid::parse_str(saved["groupId"].as_str()?).ok()),
            )
            .fetch_all(&mut raw)
            .await
            .expect("memberships");
    // The bootstrap rows have the operator as actor.
    let audit: Vec<_> = account_audit_rows(&mut raw)
        .await
        .into_iter()
        .filter(|row| row.2 == "account")
        .collect();
    drop((raw, service));
    database.drop_database().await;

    assert!(passed, "account reactivate browser test failed");
    let saved: serde_json::Value =
        serde_json::from_str(&saved.expect("saved ids")).expect("ids json");
    let id = |key: &str| {
        saved[key]
            .as_str()
            .and_then(|id| Uuid::parse_str(id).ok())
            .expect("saved id")
    };
    let admin = id("adminId");
    let (member, pending, long) = (id("memberId"), id("pendingId"), id("longId"));

    // By username: the 64 letter one, the member, the administrator and the pending one.
    let account =
        |id: Uuid, status: &str, is_administrator: bool| (id, status.to_owned(), is_administrator);
    assert_eq!(
        accounts,
        [
            account(long, "disabled", false),
            account(member, "active", true),
            account(admin, "active", true),
            account(pending, "active", false),
        ]
    );
    assert_eq!(memberships, [member]);

    let row = |operation: &str, target: Uuid| {
        (
            operation.to_owned(),
            "success".to_owned(),
            "account".to_owned(),
            Some(admin),
            Some(target),
            None,
        )
    };
    assert_eq!(
        audit,
        [
            row("account_create", member),
            row("enrollment_code_issue", member),
            row("account_disable", member),
            row("account_reactivate", member),
            row("account_create", pending),
            row("enrollment_code_issue", pending),
            row("account_disable", pending),
            row("account_reactivate", pending),
            row("enrollment_code_issue", pending),
            row("administrator_grant", member),
            row("account_disable", member),
            row("account_reactivate", member),
            row("account_create", long),
            row("enrollment_code_issue", long),
            row("account_disable", long),
        ]
    );
}
