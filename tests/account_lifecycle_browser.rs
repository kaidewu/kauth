mod common;

use common::service::Service;
use common::{TestDatabase, account_audit_rows};
use uuid::Uuid;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires fixtures, built web assets, Google Chrome, openssl and pnpm"]
async fn chrome_renames_and_disables_accounts_and_both_survive_a_restart() {
    let database = TestDatabase::create().await;
    let mut service = Service::new(&database);
    let changed = service.start().await && service.playwright("e2e/account-lifecycle.e2e.ts");

    let mut restarted = false;
    let mut ids = None;
    if changed {
        service.stop();
        let saved = std::fs::read_to_string(service.dir.join("lifecycle.json")).expect("saved ids");
        let saved: serde_json::Value = serde_json::from_str(&saved).expect("ids json");
        let id = |key: &str| {
            saved[key]
                .as_str()
                .and_then(|id| Uuid::parse_str(id).ok())
                .expect("account id")
        };
        ids = Some((id("adminId"), id("memberId")));
        restarted =
            service.start().await && service.playwright("e2e/account-lifecycle-restart.e2e.ts");
    }

    let mut raw = database.raw().await;
    let accounts: Vec<(Uuid, String, String, bool, bool)> = sqlx::query_as(
        "SELECT id, username, status, is_administrator, activated_at IS NOT NULL \
         FROM accounts ORDER BY username",
    )
    .fetch_all(&mut raw)
    .await
    .expect("accounts");
    let live_member_sessions: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sso_sessions s JOIN accounts a ON a.id = s.account_id \
         WHERE NOT a.is_administrator AND s.ended_at IS NULL",
    )
    .fetch_one(&mut raw)
    .await
    .expect("sessions");
    let audit = account_audit_rows(&mut raw).await;
    drop((raw, service));
    database.drop_database().await;

    assert!(changed, "account lifecycle browser test failed");
    assert!(restarted, "restart browser test failed");
    // The ids were read from the console before either rename.
    let (admin, member) = ids.expect("ids");
    let account = |id: Uuid, username: &str, status: &str, is_administrator: bool| {
        (
            id,
            username.to_owned(),
            status.to_owned(),
            is_administrator,
            true,
        )
    };
    assert_eq!(
        accounts,
        [
            account(admin, "test-keeper", "active", true),
            account(member, "test-person", "disabled", false),
        ]
    );
    assert_eq!(live_member_sessions, 0);
    let changes: Vec<_> = audit
        .into_iter()
        .filter(|row| row.0.starts_with("administrator_") || row.0.starts_with("account_"))
        .filter(|row| row.0 != "account_create")
        .collect();
    let refused = (
        "account_disable".to_owned(),
        "denied".to_owned(),
        "account".to_owned(),
        Some(member),
        Some(admin),
        Some("initial_administrator".to_owned()),
    );
    let email_taken = (
        "account_email_change".to_owned(),
        "denied".to_owned(),
        "account".to_owned(),
        Some(admin),
        Some(member),
        Some("email_taken".to_owned()),
    );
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
        changes,
        [
            row("account_rename", member),
            row("account_rename", admin),
            row("account_email_change", admin),
            email_taken,
            row("account_email_change", member),
            row("account_email_change", member),
            row("account_email_change", member),
            row("administrator_grant", member),
            refused,
            row("administrator_revoke", member),
            row("account_disable", member),
        ]
    );
}
