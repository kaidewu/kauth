use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

use super::{DependencyError, PostgresStore, audit, enrollment};
use crate::domain::{
    Account, AccountRejection, AuditActor, AuditEvent, AuditOperation, AuditOutcome, AuditReason,
    EnrollmentCode, EnrollmentPurpose, INITIAL_CODE_LIFETIME_MS, Username,
};

#[derive(Debug)]
pub struct IssuedCode {
    pub account_id: Uuid,
    pub username: Username,
    pub code: EnrollmentCode,
}

#[derive(Debug)]
pub enum BootstrapOutcome {
    Created(IssuedCode),
    AlreadyInitialized,
}

#[derive(Debug)]
pub enum ReissueOutcome {
    Issued(IssuedCode),
    Refused(AuditReason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InitialAdministratorOutcome {
    Created,
    /// Still without a passkey, so the code starts again.
    Renewed,
    /// Kauth already has its administrator, so the code is ignored.
    Ignored,
}

pub(super) async fn locked_marker(
    conn: &mut PgConnection,
) -> Result<Option<Uuid>, DependencyError> {
    let row: Option<Option<Uuid>> = sqlx::query_scalar(
        "SELECT account_id FROM administrator_bootstrap WHERE singleton FOR UPDATE",
    )
    .fetch_optional(conn)
    .await?;
    // A missing marker row fails closed.
    row.ok_or(DependencyError::Other)
}

/// The only account that the operator commands can recover. It never changes once set.
pub(super) async fn is_initial_administrator(
    conn: &mut PgConnection,
    account_id: Uuid,
) -> Result<bool, DependencyError> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM administrator_bootstrap WHERE account_id = $1)",
    )
    .bind(account_id)
    .fetch_one(conn)
    .await
    .map_err(Into::into)
}

/// Audits the refusal of an operator command on a Kauth that was never bootstrapped.
pub(super) async fn refuse_not_initialized(
    mut tx: Transaction<'_, Postgres>,
    operation: AuditOperation,
) -> Result<ReissueOutcome, DependencyError> {
    let refusal = AuditReason::NotInitialized;
    let event = operator_event(operation, None, AuditOutcome::Denied(refusal));
    audit::record(&mut tx, event).await?;
    tx.commit().await?;
    Ok(ReissueOutcome::Refused(refusal))
}

impl From<Result<(Account, EnrollmentCode), AccountRejection>> for ReissueOutcome {
    fn from(outcome: Result<(Account, EnrollmentCode), AccountRejection>) -> Self {
        match outcome {
            Ok((account, code)) => Self::Issued(IssuedCode {
                account_id: account.id,
                username: account.username,
                code,
            }),
            Err(rejection) => Self::Refused(AuditReason::Account(rejection)),
        }
    }
}

fn operator_event(
    operation: AuditOperation,
    target: Option<Uuid>,
    outcome: AuditOutcome,
) -> AuditEvent {
    AuditEvent {
        operation,
        actor: AuditActor::Operator,
        target,
        outcome,
    }
}

/// The caller holds the marker lock and has seen that it is empty.
async fn create_administrator(
    conn: &mut PgConnection,
    username: &Username,
) -> Result<Uuid, DependencyError> {
    let account_id: Uuid = sqlx::query_scalar(
        "INSERT INTO accounts (username, is_administrator, status) \
         VALUES ($1, true, 'pending') RETURNING id",
    )
    .bind(username.as_str())
    .fetch_one(&mut *conn)
    .await?;
    sqlx::query(
        "UPDATE administrator_bootstrap \
         SET account_id = $1, initialized_at = clock_timestamp() WHERE singleton",
    )
    .bind(account_id)
    .execute(&mut *conn)
    .await?;
    let event = operator_event(
        AuditOperation::AdministratorBootstrap,
        Some(account_id),
        AuditOutcome::Success,
    );
    audit::record(conn, event).await?;
    Ok(account_id)
}

impl PostgresStore {
    /// Runs at every start. It never touches an administrator that was activated once: a recovery
    /// has its own code.
    pub async fn prepare_initial_administrator(
        &self,
        username: &Username,
        code: &EnrollmentCode,
    ) -> Result<InitialAdministratorOutcome, DependencyError> {
        let mut tx = self.pool.begin().await?;
        let (account_id, outcome) = match locked_marker(&mut tx).await? {
            None => (
                create_administrator(&mut tx, username).await?,
                InitialAdministratorOutcome::Created,
            ),
            Some(existing) => {
                let waiting: bool = sqlx::query_scalar(
                    "SELECT status = 'pending' AND activated_at IS NULL \
                     FROM accounts WHERE id = $1 FOR UPDATE",
                )
                .bind(existing)
                .fetch_one(&mut *tx)
                .await?;
                if !waiting {
                    return Ok(InitialAdministratorOutcome::Ignored);
                }
                (existing, InitialAdministratorOutcome::Renewed)
            }
        };
        enrollment::store_code(
            &mut tx,
            account_id,
            AuditActor::Operator,
            EnrollmentPurpose::Activation,
            code,
            INITIAL_CODE_LIFETIME_MS,
        )
        .await?;
        tx.commit().await?;
        Ok(outcome)
    }

    pub async fn bootstrap_administrator(
        &self,
        username: &Username,
    ) -> Result<BootstrapOutcome, DependencyError> {
        let mut tx = self.pool.begin().await?;
        if let Some(existing) = locked_marker(&mut tx).await? {
            let outcome = AuditOutcome::Denied(AuditReason::AlreadyInitialized);
            let event = operator_event(
                AuditOperation::AdministratorBootstrap,
                Some(existing),
                outcome,
            );
            audit::record(&mut tx, event).await?;
            tx.commit().await?;
            return Ok(BootstrapOutcome::AlreadyInitialized);
        }
        let account_id = create_administrator(&mut tx, username).await?;
        let code = enrollment::issue_code(&mut tx, account_id, AuditActor::Operator).await?;
        tx.commit().await?;
        Ok(BootstrapOutcome::Created(IssuedCode {
            account_id,
            username: username.clone(),
            code,
        }))
    }

    pub async fn reissue_administrator_code(&self) -> Result<ReissueOutcome, DependencyError> {
        let mut tx = self.pool.begin().await?;
        let Some(target) = locked_marker(&mut tx).await? else {
            return refuse_not_initialized(tx, AuditOperation::EnrollmentCodeIssue).await;
        };
        let outcome = enrollment::reissue_code(&mut tx, target, AuditActor::Operator, None).await?;
        tx.commit().await?;
        Ok(outcome.into())
    }
}
