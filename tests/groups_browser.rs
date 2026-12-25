mod common;

use common::service::Service;
use common::{TestDatabase, group_audit_rows};
use uuid::Uuid;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires fixtures, built web assets, Google Chrome, openssl and pnpm"]
async fn chrome_manages_group_membership_across_a_rename_and_a_restart() {
    let database = TestDatabase::create().await;
    let mut service = Service::new(&database);
    let created = service.start().await && service.playwright("e2e/groups.e2e.ts");

    let mut restarted = false;
    let mut ids = None;
    if created {
        service.stop();
        let saved = std::fs::read_to_string(service.dir.join("groups.json")).expect("saved ids");
        let saved: serde_json::Value = serde_json::from_str(&saved).expect("ids json");
        let id = |key: &str| {
            saved[key]
                .as_str()
                .and_then(|id| Uuid::parse_str(id).ok())
                .expect("saved id")
        };
        ids = Some((id("adminId"), id("memberId"), id("firstId"), id("secondId")));
        restarted = service.start().await && service.playwright("e2e/groups-restart.e2e.ts");
    }

    let mut raw = database.raw().await;
    let memberships: Vec<(Uuid, Uuid)> =
        sqlx::query_as("SELECT group_id, account_id FROM group_members")
            .fetch_all(&mut raw)
            .await
            .expect("memberships");
    let audit = group_audit_rows(&mut raw).await;
    drop((raw, service));
    database.drop_database().await;

    assert!(created, "groups browser test failed");
    assert!(restarted, "restart browser test failed");
    let (admin, member, first, second) = ids.expect("ids");
    assert_eq!(memberships, [(second, member)]);
    let row = |operation: &str, target: Option<Uuid>, group: Uuid| {
        (
            operation.to_owned(),
            "success".to_owned(),
            Some(admin),
            target,
            Some(group),
            None,
        )
    };
    assert_eq!(
        audit,
        [
            row("group_create", None, first),
            row("group_create", None, second),
            row("group_member_add", Some(member), first),
            row("group_member_add", Some(member), second),
            row("group_member_add", Some(admin), second),
            row("group_member_remove", Some(admin), second),
            row("group_member_remove", Some(member), first),
        ]
    );
}
