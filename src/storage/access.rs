use sqlx::PgConnection;
use uuid::Uuid;

use super::{DependencyError, audit};
use crate::domain::{
    AccessDenial, AccountStatus, AuditActor, AuditEvent, AuditOperation, AuditOutcome, AuditReason,
};

/// Whether the account may enter the application, audited either way.
///
/// Call inside a READ COMMITTED transaction and commit what depends on the answer with it: the
/// account and application stay locked until then.
pub async fn decide_access(
    conn: &mut PgConnection,
    account_id: Uuid,
    application_id: Uuid,
) -> Result<Result<(), AccessDenial>, DependencyError> {
    let status: String = sqlx::query_scalar("SELECT status FROM accounts WHERE id = $1 FOR UPDATE")
        .bind(account_id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or(DependencyError::Other)?;
    let _: Uuid = sqlx::query_scalar("SELECT id FROM applications WHERE id = $1 FOR SHARE")
        .bind(application_id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or(DependencyError::Other)?;
    // A separate statement, so that its snapshot follows any wait for the locks.
    let member: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM application_groups g \
         JOIN group_members m ON m.group_id = g.group_id \
         WHERE g.application_id = $1 AND m.account_id = $2)",
    )
    .bind(application_id)
    .bind(account_id)
    .fetch_one(&mut *conn)
    .await?;
    let decision = if AccountStatus::parse(&status) != Some(AccountStatus::Active) {
        Err(AccessDenial::AccountNotActive)
    } else if !member {
        Err(AccessDenial::NoAllowedGroup)
    } else {
        Ok(())
    };
    let event = AuditEvent {
        operation: AuditOperation::ApplicationAccess,
        actor: AuditActor::Account(account_id),
        target: Some(account_id),
        outcome: match decision {
            Ok(()) => AuditOutcome::Success,
            Err(denial) => AuditOutcome::Denied(AuditReason::Access(denial)),
        },
    };
    audit::record_for_application(conn, event, Some(application_id), None).await?;
    Ok(decision)
}
