mod common;

use common::service::Service;
use common::{TestDatabase, group_audit_rows};
use uuid::Uuid;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires fixtures, built web assets, Google Chrome, openssl and pnpm"]
async fn chrome_renames_and_deletes_groups() {
    let database = TestDatabase::create().await;
    let mut service = Service::new(&database);
    let passed = service.start().await && service.playwright("e2e/group-edit.e2e.ts");
    let saved = std::fs::read_to_string(service.dir.join("group-edit.json")).ok();

    let mut raw = database.raw().await;
    let audit = group_audit_rows(&mut raw).await;
    let groups: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM groups ORDER BY name")
        .fetch_all(&mut raw)
        .await
        .expect("groups");
    let kept: Vec<(Uuid, String)> =
        sqlx::query_as("SELECT id, name FROM deleted_names ORDER BY name")
            .fetch_all(&mut raw)
            .await
            .expect("kept names");
    let accounts: i64 = sqlx::query_scalar("SELECT count(*) FROM accounts")
        .fetch_one(&mut raw)
        .await
        .expect("accounts");
    drop((raw, service));
    database.drop_database().await;

    assert!(passed, "group edit browser test failed");
    let saved: serde_json::Value =
        serde_json::from_str(&saved.expect("saved ids")).expect("ids json");
    let id = |key: &str| {
        saved[key]
            .as_str()
            .and_then(|id| Uuid::parse_str(id).ok())
            .expect("saved id")
    };
    let admin = id("adminId");
    let (renamed, used, temporary, holder) = (
        id("renamedId"),
        id("usedId"),
        id("temporaryId"),
        id("holderId"),
    );
    let (reused, long) = (id("reusedId"), id("longId"));

    // By name: the reused one, the 64 letter one, the holder, the one in use.
    assert_eq!(groups, [reused, long, holder, used]);
    assert_eq!(
        kept,
        [
            (renamed, "test-auditors".to_owned()),
            (temporary, "test-temporary".to_owned()),
        ]
    );
    assert_eq!(accounts, 1);

    let row = |operation: &str, target: Option<Uuid>, group: Uuid, reason: Option<&str>| {
        let outcome = if reason.is_some() {
            "denied"
        } else {
            "success"
        };
        (
            operation.to_owned(),
            outcome.to_owned(),
            Some(admin),
            target,
            Some(group),
            reason.map(str::to_owned),
        )
    };
    assert_eq!(
        audit,
        [
            row("group_create", None, renamed, None),
            row("group_create", None, used, None),
            row("group_create", None, temporary, None),
            row("group_create", None, holder, None),
            row("group_member_add", Some(admin), renamed, None),
            row("group_rename", None, renamed, None),
            row("group_delete", None, renamed, None),
            row("group_delete", None, temporary, None),
            row("group_delete", None, used, Some("group_in_use")),
            row("group_create", None, reused, None),
            row("group_create", None, long, None),
        ]
    );
}
