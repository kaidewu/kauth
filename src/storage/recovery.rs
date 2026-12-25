use sqlx::PgConnection;
use uuid::Uuid;

use super::account::{IssueOutcome, lock_actor_and_target};
use super::bootstrap::{locked_marker, refuse_not_initialized};
use super::{DependencyError, PostgresStore, ReissueOutcome, audit, enrollment, session};
use crate::domain::{
    AccountRejection, AccountStatus, ActiveSession, AuditActor, AuditEvent, AuditOperation,
    AuditOutcome, AuditReason,
};

/// Removes every way into an active account, returns it to pending and issues a recovery code.
/// The caller commits, also on an audited rejection.
async fn recover(
    conn: &mut PgConnection,
    target: Uuid,
    actor: AuditActor,
    session: Option<Uuid>,
) -> IssueOutcome {
    let (audit_target, checked) =
        match lock_actor_and_target(conn, actor, Some(target), None).await? {
            Err(rejection) => (None, Err(rejection)),
            Ok(found) => {
                let found = found.map(|locked| locked.account);
                let audit_target = found.as_ref().map(|account| account.id);
                // A new statement, so it sees what was committed while this one waited.
                let ended = match (session, actor.account_id()) {
                    (Some(id), Some(owner)) => !session::is_live(conn, id, owner).await?,
                    _ => false,
                };
                let checked = match found {
                    _ if ended => Err(AccountRejection::ActorSessionEnded),
                    None => Err(AccountRejection::UnknownAccount),
                    Some(_) if actor.account_id() == Some(target) => {
                        Err(AccountRejection::SelfRecovery)
                    }
                    Some(account) if account.status != AccountStatus::Active => {
                        Err(AccountRejection::NotActive)
                    }
                    Some(account) => Ok(account),
                };
                (audit_target, checked)
            }
        };
    let event = AuditEvent {
        operation: AuditOperation::AccountRecover,
        actor,
        target: audit_target,
        outcome: match &checked {
            Ok(_) => AuditOutcome::Success,
            Err(rejection) => AuditOutcome::Denied(AuditReason::Account(*rejection)),
        },
    };
    let mut account = match checked {
        Ok(account) => account,
        Err(rejection) => {
            audit::record(conn, event).await?;
            return Ok(Err(rejection));
        }
    };
    sqlx::query("DELETE FROM passkeys WHERE account_id = $1")
        .bind(target)
        .execute(&mut *conn)
        .await?;
    session::end_all(conn, target, None).await?;
    sqlx::query("UPDATE accounts SET status = 'pending' WHERE id = $1")
        .bind(target)
        .execute(&mut *conn)
        .await?;
    audit::record(conn, event).await?;
    let code = enrollment::issue_code(conn, target, actor).await?;
    account.status = AccountStatus::Pending;
    Ok(Ok((account, code)))
}

impl PostgresStore {
    /// Recovery by an administrator from the console.
    pub async fn recover_account(&self, actor: &ActiveSession, target: Uuid) -> IssueOutcome {
        let audit_actor = AuditActor::Account(actor.account_id);
        let mut tx = self.pool.begin().await?;
        let outcome = recover(&mut tx, target, audit_actor, Some(actor.id)).await?;
        tx.commit().await?;
        Ok(outcome)
    }

    /// Recovery of the bootstrap administrator by the operator.
    pub async fn recover_administrator(&self) -> Result<ReissueOutcome, DependencyError> {
        let mut tx = self.pool.begin().await?;
        let Some(target) = locked_marker(&mut tx).await? else {
            return refuse_not_initialized(tx, AuditOperation::AccountRecover).await;
        };
        let outcome = recover(&mut tx, target, AuditActor::Operator, None).await?;
        tx.commit().await?;
        Ok(outcome.into())
    }
}
