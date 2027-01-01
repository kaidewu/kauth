use std::time::Duration;

use sqlx::PgConnection;
use sqlx::types::Json;
use uuid::Uuid;
use webauthn_rs::prelude::Passkey;

use super::account::{self, IssueOutcome};
use super::{DependencyError, PostgresStore, audit, session};
use crate::domain::{
    AccountRejection, AccountStatus, AuditActor, AuditEvent, AuditOperation, AuditOutcome,
    AuditReason, CODE_LIFETIME_MS, EnrollmentCode, EnrollmentCodeRecord, EnrollmentPurpose,
    EnrollmentRejection, MAX_AUDITED_DENIALS, Username,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerifiedCode {
    pub account_id: Uuid,
    pub code_id: Uuid,
    pub remaining: Duration,
}

/// The caller holds the account row lock on `conn`'s open transaction.
pub(super) async fn issue_code(
    conn: &mut PgConnection,
    account_id: Uuid,
    actor: AuditActor,
) -> Result<EnrollmentCode, DependencyError> {
    let activated_before: bool =
        sqlx::query_scalar("SELECT activated_at IS NOT NULL FROM accounts WHERE id = $1")
            .bind(account_id)
            .fetch_one(&mut *conn)
            .await?;
    let purpose = EnrollmentPurpose::expected(activated_before);
    let code = EnrollmentCode::generate().map_err(|_| DependencyError::Other)?;
    store_code(conn, account_id, actor, purpose, &code, CODE_LIFETIME_MS).await?;
    Ok(code)
}

/// Replaces any earlier code of the account. The caller holds the account row lock.
pub(super) async fn store_code(
    conn: &mut PgConnection,
    account_id: Uuid,
    actor: AuditActor,
    purpose: EnrollmentPurpose,
    code: &EnrollmentCode,
    lifetime_ms: i32,
) -> Result<(), DependencyError> {
    let code_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO enrollment_codes (account_id, code_id, purpose, code_hash, lifetime_ms) \
         VALUES ($1, $2, $3, $4, $5) \
         ON CONFLICT (account_id) DO UPDATE SET code_id = EXCLUDED.code_id, \
         purpose = EXCLUDED.purpose, code_hash = EXCLUDED.code_hash, \
         lifetime_ms = EXCLUDED.lifetime_ms, \
         issued_at = clock_timestamp(), denied_attempts = 0, consumed_at = NULL",
    )
    .bind(account_id)
    .bind(code_id)
    .bind(purpose.as_str())
    .bind(code.hash(code_id, account_id, purpose).to_vec())
    .bind(lifetime_ms)
    .execute(&mut *conn)
    .await?;
    let event = AuditEvent {
        operation: AuditOperation::EnrollmentCodeIssue,
        actor,
        target: Some(account_id),
        outcome: AuditOutcome::Success,
    };
    audit::record(conn, event).await
}

/// Makes an unused code of the account count as consumed, also for an enrollment already open
/// with it. The caller holds the account row lock.
pub(super) async fn retire_code(
    conn: &mut PgConnection,
    account_id: Uuid,
) -> Result<(), DependencyError> {
    sqlx::query(
        "UPDATE enrollment_codes SET consumed_at = clock_timestamp() \
         WHERE account_id = $1 AND consumed_at IS NULL",
    )
    .bind(account_id)
    .execute(conn)
    .await?;
    Ok(())
}

/// Issues a new code if the target is pending, first activation or recovery. Locks the actor and the target; the
/// caller commits, also on an audited rejection.
pub(super) async fn reissue_code(
    conn: &mut PgConnection,
    target: Uuid,
    actor: AuditActor,
    session: Option<Uuid>,
) -> IssueOutcome {
    let found = match account::lock_actor_and_target(conn, actor, Some(target), None).await? {
        Ok(found) => found,
        Err(rejection) => return Ok(Err(rejection)),
    };
    // A new statement, so it sees what was committed while this one waited.
    let ended = match (session, actor.account_id()) {
        (Some(id), Some(owner)) => !session::is_live(conn, id, owner).await?,
        _ => false,
    };
    let (audit_target, rejection) = match found {
        found if ended => (
            found.map(|locked| locked.account.id),
            AccountRejection::ActorSessionEnded,
        ),
        None => (None, AccountRejection::UnknownAccount),
        Some(found) => {
            if found.account.status == AccountStatus::Pending {
                let code = issue_code(conn, target, actor).await?;
                return Ok(Ok((found.account, code)));
            }
            (Some(target), AccountRejection::NotPending)
        }
    };
    let event = AuditEvent {
        operation: AuditOperation::EnrollmentCodeIssue,
        actor,
        target: audit_target,
        outcome: AuditOutcome::Denied(AuditReason::Account(rejection)),
    };
    audit::record(conn, event).await?;
    Ok(Err(rejection))
}

async fn locked_code(
    conn: &mut PgConnection,
    account_id: Uuid,
) -> Result<Option<EnrollmentCodeRecord>, DependencyError> {
    let row: Option<(Uuid, String, Vec<u8>, i32, i16, bool)> = sqlx::query_as(
        "SELECT code_id, purpose, code_hash, lifetime_ms, denied_attempts, consumed_at IS NOT NULL \
         FROM enrollment_codes WHERE account_id = $1 FOR UPDATE",
    )
    .bind(account_id)
    .fetch_optional(&mut *conn)
    .await?;
    let Some((code_id, purpose, code_hash, lifetime_ms, denied_attempts, consumed)) = row else {
        return Ok(None);
    };
    // Separate statement: the age must include any time spent waiting for the lock.
    let age_ms: i64 = sqlx::query_scalar(
        "SELECT floor(extract(epoch FROM clock_timestamp() - issued_at) * 1000)::bigint \
         FROM enrollment_codes WHERE account_id = $1",
    )
    .bind(account_id)
    .fetch_one(conn)
    .await?;
    Ok(Some(EnrollmentCodeRecord {
        account_id,
        code_id,
        purpose: EnrollmentPurpose::parse(&purpose).ok_or(DependencyError::Other)?,
        code_hash,
        age_ms,
        lifetime_ms,
        denied_attempts,
        consumed,
    }))
}

impl PostgresStore {
    /// Consumes nothing. The first denials against an existing code are counted and audited; the limit keeps
    /// anonymous requests from filling the audit table.
    pub async fn verify_code(
        &self,
        username: &Username,
        code: &EnrollmentCode,
    ) -> Result<Result<VerifiedCode, EnrollmentRejection>, DependencyError> {
        let mut tx = self.pool.begin().await?;
        let account: Option<(Uuid, String, bool)> = sqlx::query_as(
            "SELECT id, status, activated_at IS NOT NULL FROM accounts \
             WHERE username = $1 FOR UPDATE",
        )
        .bind(username.as_str())
        .fetch_optional(&mut *tx)
        .await?;
        let Some((account_id, status, activated_before)) = account else {
            return Ok(Err(EnrollmentRejection::UnknownAccount));
        };
        let status = AccountStatus::parse(&status).ok_or(DependencyError::Other)?;
        let Some(record) = locked_code(&mut tx, account_id).await? else {
            return Ok(Err(EnrollmentRejection::NoCode));
        };
        let expected = EnrollmentPurpose::expected(activated_before);
        let checked = record.check(code, status, expected);
        if let Err(rejection) = checked {
            if record.denied_attempts >= MAX_AUDITED_DENIALS {
                return Ok(Err(rejection));
            }
            sqlx::query(
                "UPDATE enrollment_codes SET denied_attempts = denied_attempts + 1 \
                 WHERE account_id = $1",
            )
            .bind(account_id)
            .execute(&mut *tx)
            .await?;
        }
        let event = AuditEvent {
            operation: AuditOperation::EnrollmentCodeVerify,
            actor: AuditActor::Unauthenticated,
            target: Some(account_id),
            outcome: match checked {
                Ok(_) => AuditOutcome::Success,
                Err(rejection) => AuditOutcome::Denied(AuditReason::Enrollment(rejection)),
            },
        };
        audit::record(&mut tx, event).await?;
        tx.commit().await?;
        Ok(checked.map(|remaining_ms| VerifiedCode {
            account_id,
            code_id: record.code_id,
            remaining: Duration::from_millis(remaining_ms.unsigned_abs()),
        }))
    }

    /// Consumes the code, stores the passkey and activates the account, or denies with an audit row.
    pub async fn complete_enrollment(
        &self,
        account_id: Uuid,
        code_id: Uuid,
        passkey: &Passkey,
    ) -> Result<Result<(), EnrollmentRejection>, DependencyError> {
        let mut tx = self.pool.begin().await?;
        let (status, activated_before): (String, bool) = sqlx::query_as(
            "SELECT status, activated_at IS NOT NULL FROM accounts WHERE id = $1 FOR UPDATE",
        )
        .bind(account_id)
        .fetch_one(&mut *tx)
        .await?;
        let status = AccountStatus::parse(&status).ok_or(DependencyError::Other)?;
        let expected = EnrollmentPurpose::expected(activated_before);
        let mut checked = match locked_code(&mut tx, account_id).await? {
            Some(record) => record.check_ceremony(code_id, status, expected).map(|_| ()),
            None => Err(EnrollmentRejection::NoCode),
        };
        if checked.is_ok() {
            let inserted = sqlx::query(
                "INSERT INTO passkeys (account_id, credential_id, credential) \
                 VALUES ($1, $2, $3) ON CONFLICT (credential_id) DO NOTHING",
            )
            .bind(account_id)
            .bind(passkey.cred_id().as_slice())
            .bind(Json(passkey))
            .execute(&mut *tx)
            .await?;
            if inserted.rows_affected() == 0 {
                checked = Err(EnrollmentRejection::CredentialInUse);
            }
        }
        if checked.is_ok() {
            sqlx::query(
                "UPDATE enrollment_codes SET consumed_at = clock_timestamp() \
                 WHERE account_id = $1",
            )
            .bind(account_id)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "UPDATE accounts SET status = 'active', \
                 activated_at = COALESCE(activated_at, clock_timestamp()) WHERE id = $1",
            )
            .bind(account_id)
            .execute(&mut *tx)
            .await?;
        }
        audit::record(&mut tx, completion_event(account_id, checked)).await?;
        tx.commit().await?;
        Ok(checked)
    }

    /// Audits a denial decided outside the database, such as a failed WebAuthn verification.
    pub async fn record_enrollment_denial(
        &self,
        account_id: Uuid,
        rejection: EnrollmentRejection,
    ) -> Result<(), DependencyError> {
        let mut conn = self.pool.acquire().await?;
        audit::record(&mut conn, completion_event(account_id, Err(rejection))).await
    }
}

fn completion_event(account_id: Uuid, result: Result<(), EnrollmentRejection>) -> AuditEvent {
    AuditEvent {
        operation: AuditOperation::EnrollmentComplete,
        actor: AuditActor::Unauthenticated,
        target: Some(account_id),
        outcome: match result {
            Ok(()) => AuditOutcome::Success,
            Err(rejection) => AuditOutcome::Denied(AuditReason::Enrollment(rejection)),
        },
    }
}
