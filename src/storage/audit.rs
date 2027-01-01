use sqlx::PgConnection;
use uuid::Uuid;

use super::{DependencyError, PostgresStore};
use crate::domain::{
    AUDIT_RETENTION, AuditEvent, AuditOperation, AuditOutcome, AuditPage, AuditQuery, AuditRecord,
    AuditSubject,
};

const PAGE_SIZE: usize = 50;

impl PostgresStore {
    /// How many events one call of `delete_expired_events` deletes at most.
    pub const EXPIRY_BATCH: i64 = 1000;

    /// Newest first, one page.
    pub async fn audit_events(&self, query: &AuditQuery) -> Result<AuditPage, DependencyError> {
        let mut ids = self.page_ids(query).await?;
        // The id beyond the page only tells that another page exists.
        let more = ids.len() > PAGE_SIZE;
        ids.truncate(PAGE_SIZE);
        let next_before = ids.last().filter(|_| more).copied();
        let events: Vec<AuditRecord> = sqlx::query_as(
            "SELECT e.id, \
             to_char(e.occurred_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') \
             AS occurred_at, \
             e.operation, e.outcome, e.reason, e.actor_kind, \
             e.actor_account_id AS actor_id, actor.username AS actor_username, \
             e.target_account_id, target.username AS target_username, \
             e.group_id, coalesce(g.name, dg.name) AS group_name, \
             dg.id IS NOT NULL AS group_deleted, \
             e.application_id, coalesce(a.name, da.name) AS application_name, \
             da.id IS NOT NULL AS application_deleted, \
             e.passkey_id, e.session_id, e.theme_id, coalesce(t.name, dt.name) AS theme_name, \
             dt.id IS NOT NULL AS theme_deleted \
             FROM audit_events e \
             LEFT JOIN accounts actor ON actor.id = e.actor_account_id \
             LEFT JOIN accounts target ON target.id = e.target_account_id \
             LEFT JOIN groups g ON g.id = e.group_id \
             LEFT JOIN deleted_names dg ON dg.kind = 'group' AND dg.id = e.group_id \
             LEFT JOIN applications a ON a.id = e.application_id \
             LEFT JOIN deleted_names da ON da.kind = 'application' AND da.id = e.application_id \
             LEFT JOIN themes t ON t.id = e.theme_id \
             LEFT JOIN deleted_names dt ON dt.kind = 'theme' AND dt.id = e.theme_id \
             WHERE e.id = ANY($1) ORDER BY e.id DESC",
        )
        .bind(ids)
        .fetch_all(&self.pool)
        .await?;
        Ok(AuditPage {
            events,
            next_before,
        })
    }

    /// The ids of the page and one more.
    async fn page_ids(&self, query: &AuditQuery) -> Result<Vec<i64>, DependencyError> {
        let before = query.before.unwrap_or(i64::MAX);
        let operation = query.operation.map(AuditOperation::as_str);
        // Row comparisons, not `column = value`: with an equality PostgreSQL may walk the primary
        // key and discard most of the table. In this form only the column's index gives the order.
        // ponytail: a subject with a rare operation reads that subject's events of the year; add
        // the operation to the index if it is slow.
        let (sql, id) = match query.subject {
            Some(AuditSubject::Account(id)) => (
                "(SELECT id FROM audit_events \
                 WHERE actor_account_id >= $2 AND (actor_account_id, id) < ($2, $1) \
                 AND ($3::text IS NULL OR operation = $3) \
                 ORDER BY actor_account_id DESC, id DESC LIMIT 51) \
                 UNION \
                 (SELECT id FROM audit_events \
                 WHERE target_account_id >= $2 AND (target_account_id, id) < ($2, $1) \
                 AND ($3::text IS NULL OR operation = $3) \
                 ORDER BY target_account_id DESC, id DESC LIMIT 51) \
                 ORDER BY id DESC LIMIT 51",
                id,
            ),
            Some(AuditSubject::Group(id)) => (
                "SELECT id FROM audit_events \
                 WHERE group_id >= $2 AND (group_id, id) < ($2, $1) \
                 AND ($3::text IS NULL OR operation = $3) \
                 ORDER BY group_id DESC, id DESC LIMIT 51",
                id,
            ),
            Some(AuditSubject::Application(id)) => (
                "SELECT id FROM audit_events \
                 WHERE application_id >= $2 AND (application_id, id) < ($2, $1) \
                 AND ($3::text IS NULL OR operation = $3) \
                 ORDER BY application_id DESC, id DESC LIMIT 51",
                id,
            ),
            None => {
                let ids = match operation {
                    Some(operation) => sqlx::query_scalar(
                        "SELECT id FROM audit_events \
                         WHERE operation >= $2 AND (operation, id) < ($2, $1) \
                         ORDER BY operation DESC, id DESC LIMIT 51",
                    )
                    .bind(before)
                    .bind(operation),
                    None => sqlx::query_scalar(
                        "SELECT id FROM audit_events WHERE id < $1 ORDER BY id DESC LIMIT 51",
                    )
                    .bind(before),
                };
                return Ok(ids.fetch_all(&self.pool).await?);
            }
        };
        let ids = sqlx::query_scalar(sql)
            .bind(before)
            .bind(id)
            .bind(operation)
            .fetch_all(&self.pool)
            .await?;
        Ok(ids)
    }

    /// Deletes one batch of the events older than the retention, oldest first.
    pub async fn delete_expired_events(&self) -> Result<u64, DependencyError> {
        let deleted = sqlx::query(
            "DELETE FROM audit_events WHERE id = ANY(ARRAY(\
             SELECT id FROM audit_events WHERE occurred_at < now() - make_interval(secs => $1) \
             ORDER BY occurred_at LIMIT $2))",
        )
        .bind(AUDIT_RETENTION.as_secs_f64())
        .bind(Self::EXPIRY_BATCH)
        .execute(&self.pool)
        .await?;
        Ok(deleted.rows_affected())
    }

    /// Deletes the kept names that no event refers to any more.
    pub async fn delete_unused_names(&self) -> Result<u64, DependencyError> {
        let mut deleted = 0;
        for (kind, sql) in [
            (
                DeletedKind::Group,
                "DELETE FROM deleted_names d WHERE kind = $1 \
                 AND NOT EXISTS (SELECT 1 FROM audit_events e WHERE e.group_id = d.id)",
            ),
            (
                DeletedKind::Application,
                "DELETE FROM deleted_names d WHERE kind = $1 \
                 AND NOT EXISTS (SELECT 1 FROM audit_events e WHERE e.application_id = d.id)",
            ),
            (
                DeletedKind::Theme,
                "DELETE FROM deleted_names d WHERE kind = $1 \
                 AND NOT EXISTS (SELECT 1 FROM audit_events e WHERE e.theme_id = d.id)",
            ),
        ] {
            let query = sqlx::query(sql).bind(kind.as_str());
            deleted += query.execute(&self.pool).await?.rows_affected();
        }
        Ok(deleted)
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) enum DeletedKind {
    Group,
    Application,
    Theme,
}

impl DeletedKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Group => "group",
            Self::Application => "application",
            Self::Theme => "theme",
        }
    }
}

/// Keeps the last name of what is being deleted, for its security events.
pub(super) async fn keep_deleted_name(
    conn: &mut PgConnection,
    kind: DeletedKind,
    id: Uuid,
    name: &str,
) -> Result<(), DependencyError> {
    sqlx::query("INSERT INTO deleted_names (kind, id, name) VALUES ($1, $2, $3)")
        .bind(kind.as_str())
        .bind(id)
        .bind(name)
        .execute(conn)
        .await?;
    Ok(())
}

pub(super) async fn record(
    conn: &mut PgConnection,
    event: AuditEvent,
) -> Result<(), DependencyError> {
    insert(conn, event, None, None, None, None, None).await
}

pub(super) async fn record_for_theme(
    conn: &mut PgConnection,
    event: AuditEvent,
    application_id: Option<Uuid>,
    theme_id: Option<Uuid>,
) -> Result<(), DependencyError> {
    insert(conn, event, None, None, None, application_id, theme_id).await
}

pub(super) async fn record_for_application(
    conn: &mut PgConnection,
    event: AuditEvent,
    application_id: Option<Uuid>,
    group_id: Option<Uuid>,
) -> Result<(), DependencyError> {
    insert(conn, event, None, None, group_id, application_id, None).await
}

pub(super) async fn record_for_group(
    conn: &mut PgConnection,
    event: AuditEvent,
    group_id: Option<Uuid>,
) -> Result<(), DependencyError> {
    insert(conn, event, None, None, group_id, None, None).await
}

pub(super) async fn record_for_passkey(
    conn: &mut PgConnection,
    event: AuditEvent,
    passkey_id: Option<Uuid>,
) -> Result<(), DependencyError> {
    insert(conn, event, passkey_id, None, None, None, None).await
}

pub(super) async fn record_for_session(
    conn: &mut PgConnection,
    event: AuditEvent,
    session_id: Option<Uuid>,
) -> Result<(), DependencyError> {
    insert(conn, event, None, session_id, None, None, None).await
}

async fn insert(
    conn: &mut PgConnection,
    event: AuditEvent,
    passkey_id: Option<Uuid>,
    session_id: Option<Uuid>,
    group_id: Option<Uuid>,
    application_id: Option<Uuid>,
    theme_id: Option<Uuid>,
) -> Result<(), DependencyError> {
    let (outcome, reason) = match event.outcome {
        AuditOutcome::Success => ("success", None),
        AuditOutcome::Denied(reason) => ("denied", Some(reason.as_str())),
    };
    sqlx::query(
        "INSERT INTO audit_events \
         (operation, outcome, actor_kind, actor_account_id, target_account_id, reason, \
         passkey_id, session_id, group_id, application_id, theme_id) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
    )
    .bind(event.operation.as_str())
    .bind(outcome)
    .bind(event.actor.as_str())
    .bind(event.actor.account_id())
    .bind(event.target)
    .bind(reason)
    .bind(passkey_id)
    .bind(session_id)
    .bind(group_id)
    .bind(application_id)
    .bind(theme_id)
    .execute(conn)
    .await?;
    Ok(())
}
