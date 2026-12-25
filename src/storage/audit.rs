use sqlx::PgConnection;
use uuid::Uuid;

use super::{DependencyError, PostgresStore};
use crate::domain::{AuditEvent, AuditOperation, AuditOutcome, AuditPage, AuditQuery, AuditRecord};

const PAGE_SIZE: usize = 50;

impl PostgresStore {
    /// Newest first, one page.
    pub async fn audit_events(&self, query: &AuditQuery) -> Result<AuditPage, DependencyError> {
        // ponytail: a rare operation scans the primary key backwards; index (operation, id) then.
        let mut events: Vec<AuditRecord> = sqlx::query_as(
            "SELECT e.id, \
             to_char(e.occurred_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') \
             AS occurred_at, \
             e.operation, e.outcome, e.reason, e.actor_kind, \
             e.actor_account_id AS actor_id, actor.username AS actor_username, \
             e.target_account_id, target.username AS target_username, \
             e.group_id, g.name AS group_name, \
             e.application_id, a.name AS application_name, \
             e.passkey_id, e.session_id \
             FROM audit_events e \
             LEFT JOIN accounts actor ON actor.id = e.actor_account_id \
             LEFT JOIN accounts target ON target.id = e.target_account_id \
             LEFT JOIN groups g ON g.id = e.group_id \
             LEFT JOIN applications a ON a.id = e.application_id \
             WHERE e.id < $1 AND ($2::text IS NULL OR e.operation = $2) \
             ORDER BY e.id DESC LIMIT 51",
        )
        .bind(query.before.unwrap_or(i64::MAX))
        .bind(query.operation.map(AuditOperation::as_str))
        .fetch_all(&self.pool)
        .await?;
        // The row beyond the page only tells that another page exists.
        let more = events.len() > PAGE_SIZE;
        events.truncate(PAGE_SIZE);
        let next_before = events.last().filter(|_| more).map(|event| event.id);
        Ok(AuditPage {
            events,
            next_before,
        })
    }
}

pub(super) async fn record(
    conn: &mut PgConnection,
    event: AuditEvent,
) -> Result<(), DependencyError> {
    insert(conn, event, None, None, None, None).await
}

pub(super) async fn record_for_application(
    conn: &mut PgConnection,
    event: AuditEvent,
    application_id: Option<Uuid>,
    group_id: Option<Uuid>,
) -> Result<(), DependencyError> {
    insert(conn, event, None, None, group_id, application_id).await
}

pub(super) async fn record_for_group(
    conn: &mut PgConnection,
    event: AuditEvent,
    group_id: Option<Uuid>,
) -> Result<(), DependencyError> {
    insert(conn, event, None, None, group_id, None).await
}

pub(super) async fn record_for_passkey(
    conn: &mut PgConnection,
    event: AuditEvent,
    passkey_id: Option<Uuid>,
) -> Result<(), DependencyError> {
    insert(conn, event, passkey_id, None, None, None).await
}

pub(super) async fn record_for_session(
    conn: &mut PgConnection,
    event: AuditEvent,
    session_id: Option<Uuid>,
) -> Result<(), DependencyError> {
    insert(conn, event, None, session_id, None, None).await
}

async fn insert(
    conn: &mut PgConnection,
    event: AuditEvent,
    passkey_id: Option<Uuid>,
    session_id: Option<Uuid>,
    group_id: Option<Uuid>,
    application_id: Option<Uuid>,
) -> Result<(), DependencyError> {
    let (outcome, reason) = match event.outcome {
        AuditOutcome::Success => ("success", None),
        AuditOutcome::Denied(reason) => ("denied", Some(reason.as_str())),
    };
    sqlx::query(
        "INSERT INTO audit_events \
         (operation, outcome, actor_kind, actor_account_id, target_account_id, reason, \
         passkey_id, session_id, group_id, application_id) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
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
    .execute(conn)
    .await?;
    Ok(())
}
