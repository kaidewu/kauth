mod common;

use common::service::Service;
use common::{TestDatabase, count, execute, wait_for_lock_wait};
use sqlx::Connection;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires fixtures, built web assets, Google Chrome, openssl and pnpm"]
async fn chrome_reviews_security_events_that_a_member_cannot_read() {
    let database = TestDatabase::create().await;
    let mut service = Service::new(&database);
    let passed = expires_while_ready(&database, &mut service).await
        && service.playwright("e2e/audit.e2e.ts");

    drop(service);
    database.drop_database().await;

    assert!(passed, "audit browser test failed");
}

/// Starting Kauth deletes an expired event, and does not wait for that to be ready. The row is
/// held, not the table: the first start writes an event before it is ready.
async fn expires_while_ready(database: &TestDatabase, service: &mut Service) -> bool {
    database.store().await.migrate().await.expect("migrate");
    let mut probe = database.raw().await;
    execute(
        &mut probe,
        "INSERT INTO audit_events (operation, outcome, actor_kind, occurred_at) \
         VALUES ('sign_in', 'success', 'operator', now() - interval '366 days')",
    )
    .await;

    let mut holder = database.raw().await;
    let mut held = holder.begin().await.expect("begin");
    execute(&mut held, "SELECT id FROM audit_events FOR UPDATE").await;

    if !service.start().await {
        return false;
    }
    // The deletion has started and waits for the row.
    wait_for_lock_wait(&mut probe).await;
    let kept = count(&mut probe, "audit_events").await;
    held.commit().await.expect("release");

    for _ in 0..100 {
        if count(&mut probe, "audit_events").await == kept - 1 {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    false
}
