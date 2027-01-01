use serde::Serialize;
use uuid::Uuid;

use crate::domain::{AuditPage, AuditRecord};

/// Every field is always present; the absent ones are `null`.
#[derive(Debug, Serialize)]
pub struct AuditEventResponse {
    pub id: i64,
    pub occurred_at: String,
    pub operation: String,
    pub outcome: String,
    pub reason: Option<String>,
    pub actor_kind: String,
    pub actor_id: Option<Uuid>,
    pub actor_username: Option<String>,
    pub target_account_id: Option<Uuid>,
    pub target_username: Option<String>,
    pub group_id: Option<Uuid>,
    pub group_name: Option<String>,
    pub group_deleted: bool,
    pub application_id: Option<Uuid>,
    pub application_name: Option<String>,
    pub application_deleted: bool,
    pub passkey_id: Option<Uuid>,
    pub session_id: Option<Uuid>,
    pub theme_id: Option<Uuid>,
    pub theme_name: Option<String>,
    pub theme_deleted: bool,
}

impl From<AuditRecord> for AuditEventResponse {
    fn from(record: AuditRecord) -> Self {
        Self {
            id: record.id,
            occurred_at: record.occurred_at,
            operation: record.operation,
            outcome: record.outcome,
            reason: record.reason,
            actor_kind: record.actor_kind,
            actor_id: record.actor_id,
            actor_username: record.actor_username,
            target_account_id: record.target_account_id,
            target_username: record.target_username,
            group_id: record.group_id,
            group_name: record.group_name,
            group_deleted: record.group_deleted,
            application_id: record.application_id,
            application_name: record.application_name,
            application_deleted: record.application_deleted,
            passkey_id: record.passkey_id,
            session_id: record.session_id,
            theme_id: record.theme_id,
            theme_name: record.theme_name,
            theme_deleted: record.theme_deleted,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct AuditEventListResponse {
    pub events: Vec<AuditEventResponse>,
    pub next_before: Option<i64>,
}

impl From<AuditPage> for AuditEventListResponse {
    fn from(page: AuditPage) -> Self {
        Self {
            events: page.events.into_iter().map(Into::into).collect(),
            next_before: page.next_before,
        }
    }
}
