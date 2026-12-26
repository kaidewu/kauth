mod common;

use common::service::Service;
use common::{AccessAuditRow, TestDatabase, access_audit_rows};
use kauth::domain::AccessDenial;
use kauth::storage::decide_access;
use sqlx::{Connection, PgConnection};
use uuid::Uuid;

const ALLOWED: Result<(), AccessDenial> = Ok(());
const NO_GROUP: Result<(), AccessDenial> = Err(AccessDenial::NoAllowedGroup);

struct Saved {
    admin: Uuid,
    member: Uuid,
    first: Uuid,
    second: Uuid,
    wiki: Uuid,
    photos: Uuid,
}

impl Saved {
    fn read(service: &Service) -> Self {
        let json = std::fs::read_to_string(service.dir.join("access.json")).expect("saved ids");
        let json: serde_json::Value = serde_json::from_str(&json).expect("ids json");
        let id = |key: &str| {
            json[key]
                .as_str()
                .and_then(|id| Uuid::parse_str(id).ok())
                .expect("saved id")
        };
        Self {
            admin: id("adminId"),
            member: id("memberId"),
            first: id("firstId"),
            second: id("secondId"),
            wiki: id("wikiId"),
            photos: id("photosId"),
        }
    }
}

/// Commits at once: an open decision would block the browser's next removal.
async fn decide(
    conn: &mut PgConnection,
    account: Uuid,
    application: Uuid,
) -> Result<(), AccessDenial> {
    let mut tx = conn.begin().await.expect("begin");
    let decision = decide_access(&mut tx, account, application).await;
    tx.commit().await.expect("commit");
    decision.expect("decision").map(drop)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires fixtures, built web assets, Google Chrome, openssl and pnpm"]
async fn chrome_allows_groups_and_the_decision_follows_them_across_a_restart() {
    let database = TestDatabase::create().await;
    let mut service = Service::new(&database);
    let created = service.start().await && service.playwright("e2e/access.e2e.ts");

    let mut raw = database.raw().await;
    let mut restarted = false;
    let mut saved = None;
    let mut before = Vec::new();
    let mut after = Vec::new();
    if created {
        service.stop();
        let ids = Saved::read(&service);
        // Activation is not under test.
        sqlx::query("UPDATE accounts SET status = 'active', activated_at = now() WHERE id = $1")
            .bind(ids.member)
            .execute(&mut raw)
            .await
            .expect("activate member");
        for account in [ids.member, ids.admin] {
            for application in [ids.wiki, ids.photos] {
                before.push(decide(&mut raw, account, application).await);
            }
        }
        restarted = service.start().await && service.playwright("e2e/access-restart.e2e.ts");
        if restarted {
            for application in [ids.wiki, ids.photos] {
                after.push(decide(&mut raw, ids.member, application).await);
            }
        }
        saved = Some(ids);
    }

    let audit = access_audit_rows(&mut raw).await;
    drop((raw, service));
    database.drop_database().await;

    assert!(created, "access browser test failed");
    assert!(restarted, "restart browser test failed");
    let ids = saved.expect("ids");
    assert_eq!(before, [ALLOWED, ALLOWED, NO_GROUP, NO_GROUP]);
    assert_eq!(after, [NO_GROUP, ALLOWED]);
    assert_eq!(audit, expected_audit(&ids));
}

fn expected_audit(ids: &Saved) -> Vec<AccessAuditRow> {
    let row = |operation: &str,
               actor: Uuid,
               target: Option<Uuid>,
               application: Uuid,
               group: Option<Uuid>,
               reason: Option<&str>| {
        (
            operation.to_owned(),
            reason.map_or("success", |_| "denied").to_owned(),
            "account".to_owned(),
            Some(actor),
            target,
            Some(application),
            group,
            reason.map(str::to_owned),
        )
    };
    let change = |operation: &str, application, group| {
        row(operation, ids.admin, None, application, Some(group), None)
    };
    let access = |account, application, reason| {
        row(
            "application_access",
            account,
            Some(account),
            application,
            None,
            reason,
        )
    };
    let denied = Some("no_allowed_group");
    vec![
        change("application_group_add", ids.wiki, ids.first),
        change("application_group_add", ids.wiki, ids.second),
        change("application_group_add", ids.photos, ids.second),
        access(ids.member, ids.wiki, None),
        access(ids.member, ids.photos, None),
        access(ids.admin, ids.wiki, denied),
        access(ids.admin, ids.photos, denied),
        change("application_group_remove", ids.wiki, ids.first),
        change("application_group_remove", ids.wiki, ids.second),
        access(ids.member, ids.wiki, denied),
        access(ids.member, ids.photos, None),
    ]
}
