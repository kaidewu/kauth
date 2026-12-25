mod common;

use common::service::Service;
use common::{TestDatabase, revoke_audit_rows};
use uuid::Uuid;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires fixtures, built web assets, Google Chrome, openssl and pnpm"]
async fn chrome_revokes_one_browser_and_it_stays_revoked_after_a_restart() {
    let database = TestDatabase::create().await;
    let mut service = Service::new(&database);
    let revoked = service.start().await && service.playwright("e2e/sessions.e2e.ts");

    let mut restarted = false;
    if revoked {
        service.stop();
        restarted = service.start().await && service.playwright("e2e/sessions-restart.e2e.ts");
    }

    let mut raw = database.raw().await;
    let accounts: Vec<(Uuid, bool)> =
        sqlx::query_as("SELECT id, is_administrator FROM accounts ORDER BY is_administrator DESC")
            .fetch_all(&mut raw)
            .await
            .expect("accounts");
    let ended: Vec<(Uuid, Uuid)> =
        sqlx::query_as("SELECT id, account_id FROM sso_sessions WHERE ended_at IS NOT NULL")
            .fetch_all(&mut raw)
            .await
            .expect("sessions");
    let audit = revoke_audit_rows(&mut raw).await;
    drop((raw, service));
    database.drop_database().await;

    assert!(revoked, "session revoke browser test failed");
    assert!(restarted, "restart browser test failed");
    let [(admin, true), (member, false)] = accounts[..] else {
        panic!("expected the administrator and one member");
    };
    let [(session, owner)] = ended[..] else {
        panic!("expected exactly one ended session");
    };
    assert_eq!(owner, member);
    assert_eq!(
        audit,
        [(
            "success".to_owned(),
            Some(admin),
            Some(member),
            Some(session),
            None,
        )]
    );
}
