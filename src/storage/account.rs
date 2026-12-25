use sqlx::PgConnection;
use uuid::Uuid;

use super::{DependencyError, PostgresStore, audit, enrollment, session};
use crate::domain::{
    Account, AccountRejection, AccountStatus, ActiveSession, AuditActor, AuditEvent,
    AuditOperation, AuditOutcome, AuditReason, EnrollmentCode, Username,
};

pub(super) type IssueOutcome =
    Result<Result<(Account, EnrollmentCode), AccountRejection>, DependencyError>;
type ChangeOutcome = Result<Result<Account, AccountRejection>, DependencyError>;

/// Advisory lock held by every transaction that claims a username.
const USERNAME_CLAIM_LOCK: i64 = 5001;

pub(super) struct LockedAccount {
    pub(super) account: Account,
}

pub(super) fn account_from_row(
    id: Uuid,
    username: &str,
    status: &str,
    is_administrator: bool,
) -> Result<Account, DependencyError> {
    Ok(Account {
        id,
        username: Username::parse(username).map_err(|_| DependencyError::Other)?,
        status: AccountStatus::parse(status).ok_or(DependencyError::Other)?,
        is_administrator,
    })
}

/// Taken before any row lock, in its own statement, so that later reads see the previous holder's
/// commit.
// ponytail: global lock, per-name key if account creation ever matters for throughput.
async fn claim_usernames(conn: &mut PgConnection) -> Result<(), DependencyError> {
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(USERNAME_CLAIM_LOCK)
        .execute(conn)
        .await?;
    Ok(())
}

/// Locks the actor with the target, or with the holder of `claimed`, in id order and returns the
/// latter. An actor other than the operator must still be an active administrator.
pub(super) async fn lock_actor_and_target(
    conn: &mut PgConnection,
    actor: AuditActor,
    target: Option<Uuid>,
    claimed: Option<&Username>,
) -> Result<Result<Option<LockedAccount>, AccountRejection>, DependencyError> {
    let rows: Vec<(Uuid, String, String, bool)> = sqlx::query_as(
        "SELECT id, username, status, is_administrator \
         FROM accounts WHERE id = $1 OR id = $2 OR username = $3 ORDER BY id FOR UPDATE",
    )
    .bind(actor.account_id())
    .bind(target)
    .bind(claimed.map(Username::as_str))
    .fetch_all(conn)
    .await?;
    let allowed = match actor {
        AuditActor::Operator => true,
        AuditActor::Unauthenticated => false,
        AuditActor::Account(id) => rows
            .iter()
            .any(|row| row.0 == id && row.2 == "active" && row.3),
    };
    if !allowed {
        return Ok(Err(AccountRejection::ActorNotAdministrator));
    }
    let found = rows
        .into_iter()
        .find(|row| Some(row.0) == target || claimed.is_some_and(|name| row.1 == name.as_str()));
    let Some((id, username, status, is_administrator)) = found else {
        return Ok(Ok(None));
    };
    Ok(Ok(Some(LockedAccount {
        account: account_from_row(id, &username, &status, is_administrator)?,
    })))
}

/// Locks the acting administrator and says why it may not create anything, if so.
pub(super) async fn actor_refusal(
    conn: &mut PgConnection,
    actor: &ActiveSession,
) -> Result<Option<AccountRejection>, DependencyError> {
    let audit_actor = AuditActor::Account(actor.account_id);
    if let Err(rejection) = lock_actor_and_target(conn, audit_actor, None, None).await? {
        return Ok(Some(rejection));
    }
    let live = session::is_live(conn, actor.id, actor.account_id).await?;
    Ok((!live).then_some(AccountRejection::ActorSessionEnded))
}

async fn audit_change(
    conn: &mut PgConnection,
    operation: AuditOperation,
    actor: Uuid,
    target: Option<Uuid>,
    rejection: Option<AccountRejection>,
) -> Result<(), DependencyError> {
    let outcome = match rejection {
        None => AuditOutcome::Success,
        Some(rejection) => AuditOutcome::Denied(AuditReason::Account(rejection)),
    };
    let event = AuditEvent {
        operation,
        actor: AuditActor::Account(actor),
        target,
        outcome,
    };
    audit::record(conn, event).await
}

impl PostgresStore {
    pub async fn accounts(&self) -> Result<Vec<Account>, DependencyError> {
        let rows: Vec<(Uuid, String, String, bool)> = sqlx::query_as(
            "SELECT id, username, status, is_administrator FROM accounts ORDER BY username",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|(id, username, status, admin)| account_from_row(id, &username, &status, admin))
            .collect()
    }

    pub async fn create_account(&self, actor: Uuid, username: &Username) -> IssueOutcome {
        let audit_actor = AuditActor::Account(actor);
        let operation = AuditOperation::AccountCreate;
        let mut tx = self.pool.begin().await?;
        claim_usernames(&mut tx).await?;
        let holder = lock_actor_and_target(&mut tx, audit_actor, None, Some(username)).await?;
        let holder = match holder {
            Ok(holder) => holder,
            Err(rejection) => return Ok(Err(rejection)),
        };
        if let Some(holder) = holder {
            let rejection = AccountRejection::UsernameTaken;
            let target = Some(holder.account.id);
            audit_change(&mut tx, operation, actor, target, Some(rejection)).await?;
            tx.commit().await?;
            return Ok(Err(rejection));
        }
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO accounts (username, status) VALUES ($1, 'pending') RETURNING id",
        )
        .bind(username.as_str())
        .fetch_one(&mut *tx)
        .await?;
        audit_change(&mut tx, operation, actor, Some(id), None).await?;
        let code = enrollment::issue_code(&mut tx, id, audit_actor).await?;
        tx.commit().await?;
        let account = Account {
            id,
            username: username.clone(),
            status: AccountStatus::Pending,
            is_administrator: false,
        };
        Ok(Ok((account, code)))
    }

    pub async fn reissue_activation_code(
        &self,
        actor: &ActiveSession,
        target: Uuid,
    ) -> IssueOutcome {
        let audit_actor = AuditActor::Account(actor.account_id);
        let mut tx = self.pool.begin().await?;
        let outcome =
            enrollment::reissue_code(&mut tx, target, audit_actor, Some(actor.id)).await?;
        tx.commit().await?;
        Ok(outcome)
    }

    /// Sessions, passkeys and codes refer to the account id, so they are not touched.
    pub async fn rename_account(
        &self,
        actor: Uuid,
        target: Uuid,
        username: &Username,
    ) -> ChangeOutcome {
        let audit_actor = AuditActor::Account(actor);
        let operation = AuditOperation::AccountRename;
        let mut tx = self.pool.begin().await?;
        claim_usernames(&mut tx).await?;
        let found = match lock_actor_and_target(&mut tx, audit_actor, Some(target), None).await? {
            Ok(found) => found,
            Err(rejection) => return Ok(Err(rejection)),
        };
        let (audit_target, rejection) = match found {
            None => (None, AccountRejection::UnknownAccount),
            Some(LockedAccount { mut account }) => {
                if account.username == *username {
                    return Ok(Ok(account));
                }
                let taken: bool = sqlx::query_scalar(
                    "SELECT EXISTS (SELECT 1 FROM accounts WHERE username = $1)",
                )
                .bind(username.as_str())
                .fetch_one(&mut *tx)
                .await?;
                if !taken {
                    sqlx::query("UPDATE accounts SET username = $2 WHERE id = $1")
                        .bind(target)
                        .bind(username.as_str())
                        .execute(&mut *tx)
                        .await?;
                    audit_change(&mut tx, operation, actor, Some(target), None).await?;
                    tx.commit().await?;
                    account.username = username.clone();
                    return Ok(Ok(account));
                }
                (Some(target), AccountRejection::UsernameTaken)
            }
        };
        audit_change(&mut tx, operation, actor, audit_target, Some(rejection)).await?;
        tx.commit().await?;
        Ok(Err(rejection))
    }

    /// Ends the account's sessions in the same commit. Refusing the actor's own account keeps at
    /// least one active administrator.
    pub async fn disable_account(&self, actor: Uuid, target: Uuid) -> ChangeOutcome {
        let audit_actor = AuditActor::Account(actor);
        let operation = AuditOperation::AccountDisable;
        let mut tx = self.pool.begin().await?;
        let found = match lock_actor_and_target(&mut tx, audit_actor, Some(target), None).await? {
            Ok(found) => found,
            Err(rejection) => return Ok(Err(rejection)),
        };
        let (audit_target, rejection) = match found {
            None => (None, AccountRejection::UnknownAccount),
            Some(_) if target == actor => (Some(target), AccountRejection::SelfDisable),
            Some(LockedAccount { mut account }) => {
                if account.status != AccountStatus::Disabled {
                    sqlx::query("UPDATE accounts SET status = 'disabled' WHERE id = $1")
                        .bind(target)
                        .execute(&mut *tx)
                        .await?;
                    session::end_all(&mut tx, target, None).await?;
                    audit_change(&mut tx, operation, actor, Some(target), None).await?;
                    tx.commit().await?;
                    account.status = AccountStatus::Disabled;
                }
                return Ok(Ok(account));
            }
        };
        audit_change(&mut tx, operation, actor, audit_target, Some(rejection)).await?;
        tx.commit().await?;
        Ok(Err(rejection))
    }
}
