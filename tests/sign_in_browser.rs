mod common;

use std::path::Path;

use common::service::Service;
use common::{TestDatabase, count, session_audit_rows};
use kauth::domain::{BrowserToken, SESSION_IDLE_SECS, TokenPurpose};
use sqlx::PgConnection;

/// Moves the session saved as `expired.json` past the idle limit only.
async fn expire_saved_session(conn: &mut PgConnection, state: &Path) {
    let state = std::fs::read_to_string(state).expect("saved state");
    let state: serde_json::Value = serde_json::from_str(&state).expect("state json");
    let token = state["cookies"]
        .as_array()
        .and_then(|cookies| {
            cookies
                .iter()
                .find(|cookie| cookie["name"] == "__Host-kauth_session")
        })
        .and_then(|cookie| BrowserToken::parse(cookie["value"].as_str()?))
        .expect("session cookie");
    let aged = sqlx::query(
        "UPDATE sso_sessions SET \
         authenticated_at = clock_timestamp() - make_interval(secs => $1), \
         last_used_at = clock_timestamp() - make_interval(secs => $1) WHERE token_hash = $2",
    )
    .bind(f64::from(SESSION_IDLE_SECS))
    .bind(token.hash(TokenPurpose::Session).as_slice())
    .execute(conn)
    .await
    .expect("age session");
    assert_eq!(aged.rows_affected(), 1);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires fixtures, built web assets, Google Chrome, openssl and pnpm"]
async fn chrome_signs_in_and_only_the_live_session_survives_a_restart() {
    let database = TestDatabase::create().await;
    let mut service = Service::new(&database);
    let signed_in = service.start().await && service.playwright("e2e/sign-in.e2e.ts");

    let mut raw = database.raw().await;
    let mut restarted = false;
    if signed_in {
        service.stop();
        expire_saved_session(&mut raw, &service.dir.join("expired.json")).await;
        restarted = service.start().await && service.playwright("e2e/restart.e2e.ts");
    }

    let sessions = count(&mut raw, "sso_sessions").await;
    let audit: Vec<_> = session_audit_rows(&mut raw)
        .await
        .into_iter()
        .map(|row| (row.0, row.1, row.5))
        .collect();
    drop((raw, service));
    database.drop_database().await;

    assert!(signed_in, "sign-in browser test failed");
    assert!(restarted, "restart browser test failed");
    // Three sign-ins, none of which replaced another.
    assert_eq!(sessions, 3);
    let row = |operation: &str, outcome: &str, reason: Option<&str>| {
        (
            operation.to_owned(),
            outcome.to_owned(),
            reason.map(str::to_owned),
        )
    };
    assert_eq!(
        audit,
        [
            row("sign_in", "denied", Some("passkey_invalid")),
            row("sign_in", "success", None),
            row("sign_in", "success", None),
            row("session_end", "success", None),
            row("sign_in", "success", None),
        ]
    );
}
