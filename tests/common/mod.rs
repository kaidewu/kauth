#![allow(dead_code)]

pub mod assertion;
pub mod attestation;
pub mod contract;
pub mod http;
pub mod service;
pub mod signing_key;

use std::io::Write;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::{Arc, Mutex, OnceLock};

use kauth::config::LogLevel;
use kauth::domain::SecretUrl;
use kauth::storage::PostgresStore;
use sqlx::postgres::PgConnectOptions;
use sqlx::{ConnectOptions, Connection, PgConnection};
use url::Url;
use uuid::Uuid;

struct Sink(Arc<Mutex<Vec<u8>>>);

impl Write for Sink {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("log lock").extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The production log filter at `debug`, captured once for the whole binary.
pub fn captured_log() -> Arc<Mutex<Vec<u8>>> {
    static LOG: OnceLock<Arc<Mutex<Vec<u8>>>> = OnceLock::new();
    LOG.get_or_init(|| {
        let buffer = Arc::new(Mutex::new(Vec::new()));
        let sink = buffer.clone();
        kauth::telemetry::init(LogLevel::Debug, move || Sink(sink.clone()));
        buffer
    })
    .clone()
}

pub struct TestDatabase {
    name: String,
    admin_url: String,
}

impl TestDatabase {
    pub async fn create() -> Self {
        let admin_url = std::env::var("KAUTH_TEST_DATABASE_ADMIN_URL")
            .expect("KAUTH_TEST_DATABASE_ADMIN_URL must be set");
        let name = format!("kauth_test_{}", Uuid::new_v4().simple());
        let database = Self { name, admin_url };
        let mut admin = database.admin().await;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE DATABASE {}",
            database.name
        )))
        .execute(&mut admin)
        .await
        .expect("create test database");
        database
    }

    async fn admin(&self) -> PgConnection {
        let options = PgConnectOptions::from_str(&self.admin_url).expect("admin url");
        options.connect().await.expect("admin connect")
    }

    pub fn url(&self) -> SecretUrl {
        let mut url = Url::parse(&self.admin_url).expect("admin url");
        url.set_path(&self.name);
        SecretUrl::postgres(url.as_str()).expect("fixture url must satisfy verify-full rules")
    }

    pub async fn store(&self) -> PostgresStore {
        let ca = std::env::var_os("KAUTH_DEPENDENCY_CA_FILE").map(PathBuf::from);
        PostgresStore::connect(&self.url(), ca.as_deref())
            .await
            .expect("verified connection to fixture")
    }

    pub async fn raw(&self) -> PgConnection {
        let options = PgConnectOptions::from_str(self.url().expose()).expect("url");
        let ca = std::env::var_os("KAUTH_DEPENDENCY_CA_FILE");
        let options = match ca {
            Some(ca) => options.ssl_root_cert(PathBuf::from(ca)),
            None => options,
        };
        options.connect().await.expect("raw connect")
    }

    pub async fn drop_database(self) {
        let mut admin = self.admin().await;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP DATABASE {} WITH (FORCE)",
            self.name
        )))
        .execute(&mut admin)
        .await
        .expect("drop test database");
        let _ = admin.close().await;
    }
}

pub type AuditRow = (String, String, String, Option<Uuid>, Option<String>);

/// (operation, outcome, actor_kind, target, reason) in insertion order.
pub async fn audit_rows(conn: &mut PgConnection) -> Vec<AuditRow> {
    sqlx::query_as(
        "SELECT operation, outcome, actor_kind, target_account_id, reason \
         FROM audit_events WHERE actor_account_id IS NULL \
         AND occurred_at BETWEEN now() - interval '5 minutes' AND clock_timestamp() ORDER BY id",
    )
    .fetch_all(conn)
    .await
    .expect("audit rows")
}

pub fn audit_row(
    operation: &str,
    outcome: &str,
    actor: &str,
    target: Option<Uuid>,
    reason: Option<&str>,
) -> AuditRow {
    (
        operation.to_owned(),
        outcome.to_owned(),
        actor.to_owned(),
        target,
        reason.map(str::to_owned),
    )
}

pub type ActorAuditRow = (
    String,
    String,
    String,
    Option<Uuid>,
    Option<Uuid>,
    Option<String>,
);

/// (operation, outcome, actor_kind, actor, target, reason) of sign-in and session events.
pub async fn session_audit_rows(conn: &mut PgConnection) -> Vec<ActorAuditRow> {
    sqlx::query_as(
        "SELECT operation, outcome, actor_kind, actor_account_id, target_account_id, reason \
         FROM audit_events WHERE operation IN ('sign_in', 'session_end') ORDER BY id",
    )
    .fetch_all(conn)
    .await
    .expect("audit rows")
}

/// Same columns, for account changes and code issuance.
pub async fn account_audit_rows(conn: &mut PgConnection) -> Vec<ActorAuditRow> {
    sqlx::query_as(
        "SELECT operation, outcome, actor_kind, actor_account_id, target_account_id, reason \
         FROM audit_events WHERE operation IN ('account_create', 'enrollment_code_issue', \
         'account_rename', 'account_disable', 'account_recover', 'administrator_grant', \
         'administrator_revoke', 'account_email_change', 'account_reactivate') ORDER BY id",
    )
    .fetch_all(conn)
    .await
    .expect("audit rows")
}

/// (operation, outcome, actor, target, passkey, reason).
pub type PasskeyAuditRow = (
    String,
    String,
    Option<Uuid>,
    Option<Uuid>,
    Option<Uuid>,
    Option<String>,
);

pub async fn passkey_audit_rows(conn: &mut PgConnection) -> Vec<PasskeyAuditRow> {
    sqlx::query_as(
        "SELECT operation, outcome, actor_account_id, target_account_id, passkey_id, reason \
         FROM audit_events WHERE operation IN ('passkey_add', 'passkey_remove') ORDER BY id",
    )
    .fetch_all(conn)
    .await
    .expect("audit rows")
}

/// (outcome, actor, target, session, reason).
pub type RevokeAuditRow = (
    String,
    Option<Uuid>,
    Option<Uuid>,
    Option<Uuid>,
    Option<String>,
);

pub async fn revoke_audit_rows(conn: &mut PgConnection) -> Vec<RevokeAuditRow> {
    sqlx::query_as(
        "SELECT outcome, actor_account_id, target_account_id, session_id, reason \
         FROM audit_events WHERE operation = 'session_revoke' ORDER BY id",
    )
    .fetch_all(conn)
    .await
    .expect("audit rows")
}

/// (operation, outcome, actor, target, group, reason).
pub type GroupAuditRow = (
    String,
    String,
    Option<Uuid>,
    Option<Uuid>,
    Option<Uuid>,
    Option<String>,
);

pub async fn group_audit_rows(conn: &mut PgConnection) -> Vec<GroupAuditRow> {
    sqlx::query_as(
        "SELECT operation, outcome, actor_account_id, target_account_id, group_id, reason \
         FROM audit_events WHERE operation LIKE 'group\\_%' AND actor_kind = 'account' ORDER BY id",
    )
    .fetch_all(conn)
    .await
    .expect("audit rows")
}

/// (operation, outcome, actor_kind, actor, target, application, reason).
pub type ApplicationAuditRow = (
    String,
    String,
    String,
    Option<Uuid>,
    Option<Uuid>,
    Option<Uuid>,
    Option<String>,
);

pub async fn application_audit_rows(conn: &mut PgConnection) -> Vec<ApplicationAuditRow> {
    sqlx::query_as(
        "SELECT operation, outcome, actor_kind, actor_account_id, target_account_id, \
         application_id, reason FROM audit_events \
         WHERE operation IN ('application_register', 'application_edit', \
         'application_secret_renew', 'application_delete') ORDER BY id",
    )
    .fetch_all(conn)
    .await
    .expect("audit rows")
}

/// (operation, outcome, actor, application, theme, reason).
pub type ThemeAuditRow = (
    String,
    String,
    Option<Uuid>,
    Option<Uuid>,
    Option<Uuid>,
    Option<String>,
);

pub async fn theme_audit_rows(conn: &mut PgConnection) -> Vec<ThemeAuditRow> {
    sqlx::query_as(
        "SELECT operation, outcome, actor_account_id, application_id, theme_id, reason \
         FROM audit_events WHERE operation IN ('application_theme_change', \
         'default_theme_change') ORDER BY id",
    )
    .fetch_all(conn)
    .await
    .expect("audit rows")
}

/// (operation, outcome, actor_kind, actor, target, application, group, reason).
pub type AccessAuditRow = (
    String,
    String,
    String,
    Option<Uuid>,
    Option<Uuid>,
    Option<Uuid>,
    Option<Uuid>,
    Option<String>,
);

/// Assignment changes and access outcomes.
pub async fn access_audit_rows(conn: &mut PgConnection) -> Vec<AccessAuditRow> {
    sqlx::query_as(
        "SELECT operation, outcome, actor_kind, actor_account_id, target_account_id, \
         application_id, group_id, reason FROM audit_events WHERE operation IN \
         ('application_group_add', 'application_group_remove', 'application_access', \
         'token_exchange', 'token_renewal') ORDER BY id",
    )
    .fetch_all(conn)
    .await
    .expect("audit rows")
}

/// Returns once a backend of this database waits for a lock. `probe` must not be in a transaction.
pub async fn wait_for_lock_wait(probe: &mut PgConnection) {
    let poll = async {
        loop {
            let waiting: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity \
                 WHERE datname = current_database() AND wait_event_type = 'Lock'",
            )
            .fetch_one(&mut *probe)
            .await
            .expect("activity");
            if waiting > 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(5), poll)
        .await
        .expect("a lock wait");
}

pub async fn count(conn: &mut PgConnection, table: &'static str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
        .fetch_one(conn)
        .await
        .expect("count")
}

pub async fn execute(conn: &mut PgConnection, sql: &'static str) {
    sqlx::raw_sql(sql).execute(conn).await.expect("execute");
}
