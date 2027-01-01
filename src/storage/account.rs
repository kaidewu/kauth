use sqlx::PgConnection;
use uuid::Uuid;

use super::bootstrap::is_initial_administrator;
use super::{DependencyError, PostgresStore, audit, enrollment, session};
use crate::domain::{
    Account, AccountRejection, AccountStatus, ActiveSession, AuditActor, AuditEvent,
    AuditOperation, AuditOutcome, AuditReason, Email, EnrollmentCode, Username,
};

pub(super) type IssueOutcome =
    Result<Result<(Account, EnrollmentCode), AccountRejection>, DependencyError>;
type ChangeOutcome = Result<Result<Account, AccountRejection>, DependencyError>;

/// Advisory lock held by every transaction that claims a username or an email.
const NAME_CLAIM_LOCK: i64 = 5001;
/// Advisory lock held by every transaction that creates, renames or deletes a group.
pub(super) const GROUP_NAME_CLAIM_LOCK: i64 = 5002;
/// Advisory lock held by every transaction that creates, renames or deletes an application.
pub(super) const APPLICATION_NAME_CLAIM_LOCK: i64 = 5003;
/// Advisory lock held by every transaction that creates a theme.
pub(super) const THEME_NAME_CLAIM_LOCK: i64 = 5004;

pub(super) struct LockedAccount {
    pub(super) account: Account,
}

#[derive(sqlx::FromRow)]
pub(super) struct AccountRow {
    id: Uuid,
    username: String,
    email: Option<String>,
    status: String,
    is_administrator: bool,
}

impl TryFrom<AccountRow> for Account {
    type Error = DependencyError;

    fn try_from(row: AccountRow) -> Result<Self, Self::Error> {
        let email = row.email.as_deref().map(Email::parse).transpose();
        Ok(Self {
            id: row.id,
            username: Username::parse(&row.username).map_err(|_| DependencyError::Other)?,
            email: email.map_err(|_| DependencyError::Other)?,
            status: AccountStatus::parse(&row.status).ok_or(DependencyError::Other)?,
            is_administrator: row.is_administrator,
        })
    }
}

/// Locks the account row. A change of its names waits until the transaction ends.
pub(super) async fn lock_account(
    conn: &mut PgConnection,
    id: Uuid,
) -> Result<Account, DependencyError> {
    let row: AccountRow = sqlx::query_as(
        "SELECT id, username, email, status, is_administrator \
         FROM accounts WHERE id = $1 FOR UPDATE",
    )
    .bind(id)
    .fetch_one(conn)
    .await?;
    row.try_into()
}

/// Taken before any row lock, in its own statement, so that later reads see the previous holder's
/// commit.
// ponytail: global lock, per-name key if account creation ever matters for throughput.
pub(super) async fn claim_names(conn: &mut PgConnection, lock: i64) -> Result<(), DependencyError> {
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(lock)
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
    let rows: Vec<AccountRow> = sqlx::query_as(
        "SELECT id, username, email, status, is_administrator \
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
            .any(|row| row.id == id && row.status == "active" && row.is_administrator),
    };
    if !allowed {
        return Ok(Err(AccountRejection::ActorNotAdministrator));
    }
    let found = rows.into_iter().find(|row| {
        Some(row.id) == target || claimed.is_some_and(|name| row.username == name.as_str())
    });
    let Some(row) = found else {
        return Ok(Ok(None));
    };
    Ok(Ok(Some(LockedAccount {
        account: row.try_into()?,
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
        let rows: Vec<AccountRow> = sqlx::query_as(
            "SELECT id, username, email, status, is_administrator FROM accounts ORDER BY username",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(Account::try_from).collect()
    }

    pub async fn create_account(&self, actor: Uuid, username: &Username) -> IssueOutcome {
        let audit_actor = AuditActor::Account(actor);
        let operation = AuditOperation::AccountCreate;
        let mut tx = self.pool.begin().await?;
        claim_names(&mut tx, NAME_CLAIM_LOCK).await?;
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
            email: None,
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
        claim_names(&mut tx, NAME_CLAIM_LOCK).await?;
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

    /// `None` removes it. The holder is looked up before the update: a unique violation would
    /// abort the transaction and put the address in PostgreSQL's log.
    pub async fn set_account_email(
        &self,
        actor: &ActiveSession,
        target: Uuid,
        email: Option<&Email>,
    ) -> ChangeOutcome {
        let audit_actor = AuditActor::Account(actor.account_id);
        let operation = AuditOperation::AccountEmailChange;
        let mut tx = self.pool.begin().await?;
        claim_names(&mut tx, NAME_CLAIM_LOCK).await?;
        let found = match lock_actor_and_target(&mut tx, audit_actor, Some(target), None).await? {
            Ok(found) => found.map(|locked| locked.account),
            Err(rejection) => return Ok(Err(rejection)),
        };
        let audit_target = found.as_ref().map(|account| account.id);
        let live = session::is_live(&mut tx, actor.id, actor.account_id).await?;
        let rejection = match found {
            _ if !live => AccountRejection::ActorSessionEnded,
            None => AccountRejection::UnknownAccount,
            Some(account) if account.email.as_ref() == email => return Ok(Ok(account)),
            Some(mut account) => {
                let taken: bool =
                    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM accounts WHERE email = $1)")
                        .bind(email.map(Email::as_str))
                        .fetch_one(&mut *tx)
                        .await?;
                if !taken {
                    sqlx::query("UPDATE accounts SET email = $2 WHERE id = $1")
                        .bind(target)
                        .bind(email.map(Email::as_str))
                        .execute(&mut *tx)
                        .await?;
                    audit_change(&mut tx, operation, actor.account_id, audit_target, None).await?;
                    tx.commit().await?;
                    account.email = email.cloned();
                    return Ok(Ok(account));
                }
                AccountRejection::EmailTaken
            }
        };
        let denied = Some(rejection);
        audit_change(&mut tx, operation, actor.account_id, audit_target, denied).await?;
        tx.commit().await?;
        Ok(Err(rejection))
    }

    /// Ends the account's sessions in the same commit. Refusing the actor's own account keeps at
    /// least one active administrator, and refusing the initial one keeps the operator's recovery.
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
            Some(_) if is_initial_administrator(&mut tx, target).await? => {
                (Some(target), AccountRejection::InitialAdministrator)
            }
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

    /// Active with a passkey, pending without one. Ended sessions stay ended and the old code
    /// dies. An account that is not disabled is returned as it is, so its code survives.
    pub async fn reactivate_account(&self, actor: &ActiveSession, target: Uuid) -> ChangeOutcome {
        let audit_actor = AuditActor::Account(actor.account_id);
        let operation = AuditOperation::AccountReactivate;
        let mut tx = self.pool.begin().await?;
        let found = match lock_actor_and_target(&mut tx, audit_actor, Some(target), None).await? {
            Ok(found) => found.map(|locked| locked.account),
            Err(rejection) => {
                let denied = Some(rejection);
                audit_change(&mut tx, operation, actor.account_id, None, denied).await?;
                tx.commit().await?;
                return Ok(Err(rejection));
            }
        };
        let audit_target = found.as_ref().map(|account| account.id);
        let live = session::is_live(&mut tx, actor.id, actor.account_id).await?;
        let rejection = match found {
            _ if !live => AccountRejection::ActorSessionEnded,
            None => AccountRejection::UnknownAccount,
            Some(account) if account.status != AccountStatus::Disabled => return Ok(Ok(account)),
            Some(mut account) => {
                let status: String = sqlx::query_scalar(
                    "UPDATE accounts SET status = CASE WHEN EXISTS \
                     (SELECT 1 FROM passkeys WHERE account_id = $1) \
                     THEN 'active' ELSE 'pending' END WHERE id = $1 RETURNING status",
                )
                .bind(target)
                .fetch_one(&mut *tx)
                .await?;
                account.status = AccountStatus::parse(&status).ok_or(DependencyError::Other)?;
                enrollment::retire_code(&mut tx, target).await?;
                audit_change(&mut tx, operation, actor.account_id, audit_target, None).await?;
                tx.commit().await?;
                return Ok(Ok(account));
            }
        };
        let denied = Some(rejection);
        audit_change(&mut tx, operation, actor.account_id, audit_target, denied).await?;
        tx.commit().await?;
        Ok(Err(rejection))
    }

    /// Grants or removes the administrator role. The locks and the refusals keep an administrator
    /// as `disable_account` does. Sessions stay: each request reads the role again.
    pub async fn set_administrator(
        &self,
        actor: &ActiveSession,
        target: Uuid,
        administrator: bool,
    ) -> ChangeOutcome {
        let audit_actor = AuditActor::Account(actor.account_id);
        let operation = if administrator {
            AuditOperation::AdministratorGrant
        } else {
            AuditOperation::AdministratorRevoke
        };
        let mut tx = self.pool.begin().await?;
        let found = match lock_actor_and_target(&mut tx, audit_actor, Some(target), None).await? {
            Ok(found) => found.map(|locked| locked.account),
            Err(rejection) => return Ok(Err(rejection)),
        };
        let audit_target = found.as_ref().map(|account| account.id);
        let live = session::is_live(&mut tx, actor.id, actor.account_id).await?;
        let rejection = match found {
            _ if !live => AccountRejection::ActorSessionEnded,
            None => AccountRejection::UnknownAccount,
            Some(account) if account.status != AccountStatus::Active => AccountRejection::NotActive,
            Some(account) if account.is_administrator == administrator => return Ok(Ok(account)),
            Some(_) if target == actor.account_id => AccountRejection::SelfRevoke,
            Some(_) if !administrator && is_initial_administrator(&mut tx, target).await? => {
                AccountRejection::InitialAdministrator
            }
            Some(mut account) => {
                sqlx::query("UPDATE accounts SET is_administrator = $2 WHERE id = $1")
                    .bind(target)
                    .bind(administrator)
                    .execute(&mut *tx)
                    .await?;
                audit_change(&mut tx, operation, actor.account_id, audit_target, None).await?;
                tx.commit().await?;
                account.is_administrator = administrator;
                return Ok(Ok(account));
            }
        };
        let denied = Some(rejection);
        audit_change(&mut tx, operation, actor.account_id, audit_target, denied).await?;
        tx.commit().await?;
        Ok(Err(rejection))
    }
}
