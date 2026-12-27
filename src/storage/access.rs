use sqlx::PgConnection;
use uuid::Uuid;

use super::{DependencyError, audit};
use crate::domain::{
    AccessDenial, AccountStatus, AuditActor, AuditEvent, AuditOperation, AuditOutcome, AuditReason,
    GroupName,
};

/// The names of the groups that let the account into the application, sorted, audited either way.
///
/// Call inside a READ COMMITTED transaction and commit what depends on the answer with it: the
/// account and application stay locked until then.
pub async fn decide_access(
    conn: &mut PgConnection,
    account_id: Uuid,
    application_id: Uuid,
) -> Result<Result<Vec<GroupName>, AccessDenial>, DependencyError> {
    let decision = check_access(conn, account_id, application_id).await?;
    if decision == Err(AccessDenial::UnknownApplication) {
        return Ok(decision);
    }
    let event = AuditEvent {
        operation: AuditOperation::ApplicationAccess,
        actor: AuditActor::Account(account_id),
        target: Some(account_id),
        outcome: match &decision {
            Ok(_) => AuditOutcome::Success,
            Err(denial) => AuditOutcome::Denied(AuditReason::Access(*denial)),
        },
    };
    audit::record_for_application(conn, event, Some(application_id), None).await?;
    Ok(decision)
}

/// Whether the application is still there; it then stays until the transaction ends. An account
/// that the transaction goes on to reference must be locked before this.
pub(super) async fn application_remains(
    conn: &mut PgConnection,
    application_id: Uuid,
) -> Result<bool, DependencyError> {
    let found: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM applications WHERE id = $1 FOR KEY SHARE")
            .bind(application_id)
            .fetch_optional(conn)
            .await?;
    Ok(found.is_some())
}

/// Locks the account, then the application, and decides. Writes nothing.
pub(super) async fn check_access(
    conn: &mut PgConnection,
    account_id: Uuid,
    application_id: Uuid,
) -> Result<Result<Vec<GroupName>, AccessDenial>, DependencyError> {
    let status: String = sqlx::query_scalar("SELECT status FROM accounts WHERE id = $1 FOR UPDATE")
        .bind(account_id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or(DependencyError::Other)?;
    let application: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM applications WHERE id = $1 FOR SHARE")
            .bind(application_id)
            .fetch_optional(&mut *conn)
            .await?;
    if application.is_none() {
        return Ok(Err(AccessDenial::UnknownApplication));
    }
    // A separate statement, so that its snapshot follows any wait for the locks.
    // "C", so that the order of `.`, `_` and `-` does not follow the database locale.
    let names: Vec<String> = sqlx::query_scalar(
        "SELECT g.name FROM application_groups a \
         JOIN group_members m ON m.group_id = a.group_id \
         JOIN groups g ON g.id = a.group_id \
         WHERE a.application_id = $1 AND m.account_id = $2 ORDER BY g.name COLLATE \"C\"",
    )
    .bind(application_id)
    .bind(account_id)
    .fetch_all(&mut *conn)
    .await?;
    let groups = names
        .iter()
        .map(|name| GroupName::parse(name).map_err(|_| DependencyError::Other))
        .collect::<Result<Vec<_>, _>>()?;
    let decision = if AccountStatus::parse(&status) != Some(AccountStatus::Active) {
        Err(AccessDenial::AccountNotActive)
    } else if groups.is_empty() {
        Err(AccessDenial::NoAllowedGroup)
    } else {
        Ok(groups)
    };
    Ok(decision)
}
