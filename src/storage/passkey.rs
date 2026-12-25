use sqlx::types::Json;
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;
use webauthn_rs::prelude::{AuthenticationResult, Passkey};

use super::sign_in::accept_passkey;
use super::{DependencyError, PostgresStore, audit, session};
use crate::domain::{
    AccountStatus, ActiveSession, AuditActor, AuditEvent, AuditOperation, AuditOutcome,
    AuditReason, PasskeyRecord, PasskeyRejection, SignInRejection,
};

macro_rules! record_columns {
    () => {
        "id, \
         to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"'), \
         to_char(last_used_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"')"
    };
}

type RecordRow = (Uuid, String, Option<String>);
type ChangeOutcome<T> = Result<Result<T, PasskeyRejection>, DependencyError>;

fn record((id, created_at, last_used_at): RecordRow) -> PasskeyRecord {
    PasskeyRecord {
        id,
        created_at,
        last_used_at,
    }
}

/// Locks the account, then checks the session. Every writing method starts here, and reads that
/// decide anything come in later statements.
async fn lock_change(
    conn: &mut PgConnection,
    session: &ActiveSession,
) -> Result<Result<(), PasskeyRejection>, DependencyError> {
    let status: String = sqlx::query_scalar("SELECT status FROM accounts WHERE id = $1 FOR UPDATE")
        .bind(session.account_id)
        .fetch_one(&mut *conn)
        .await?;
    if AccountStatus::parse(&status).ok_or(DependencyError::Other)? != AccountStatus::Active {
        let rejection = PasskeyRejection::Verification(SignInRejection::NotActive);
        return Ok(Err(rejection));
    }
    if !session::is_live(conn, session.id, session.account_id).await? {
        return Ok(Err(PasskeyRejection::SessionEnded));
    }
    Ok(Ok(()))
}

async fn audit_change(
    conn: &mut PgConnection,
    session: &ActiveSession,
    operation: AuditOperation,
    passkey_id: Option<Uuid>,
    rejection: Option<PasskeyRejection>,
) -> Result<(), DependencyError> {
    let event = AuditEvent {
        operation,
        actor: AuditActor::Account(session.account_id),
        target: Some(session.account_id),
        outcome: match rejection {
            None => AuditOutcome::Success,
            Some(rejection) => AuditOutcome::Denied(AuditReason::Passkey(rejection)),
        },
    };
    audit::record_for_passkey(conn, event, passkey_id).await
}

/// Commits a denial's audit row together with whatever the transaction already changed.
async fn deny<T>(
    mut tx: Transaction<'_, Postgres>,
    session: &ActiveSession,
    operation: AuditOperation,
    passkey_id: Option<Uuid>,
    rejection: PasskeyRejection,
) -> ChangeOutcome<T> {
    audit_change(&mut tx, session, operation, passkey_id, Some(rejection)).await?;
    tx.commit().await?;
    Ok(Err(rejection))
}

impl PostgresStore {
    /// The account's passkeys, oldest first, without the credentials.
    pub async fn passkeys(&self, account_id: Uuid) -> Result<Vec<PasskeyRecord>, DependencyError> {
        let rows: Vec<RecordRow> = sqlx::query_as(concat!(
            "SELECT ",
            record_columns!(),
            " FROM passkeys WHERE account_id = $1 ORDER BY passkeys.created_at, id"
        ))
        .bind(account_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(record).collect())
    }

    /// Reads only, to open ceremonies; the writing methods recheck under locks.
    pub async fn passkey_credentials(
        &self,
        account_id: Uuid,
    ) -> Result<Vec<(Uuid, Passkey)>, DependencyError> {
        let rows: Vec<(Uuid, Json<Passkey>)> = sqlx::query_as(
            "SELECT id, credential FROM passkeys WHERE account_id = $1 ORDER BY created_at, id",
        )
        .bind(account_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(id, Json(passkey))| (id, passkey))
            .collect())
    }

    /// Accepts the verification that opens an addition and returns the confirming passkey's id.
    pub async fn accept_verification(
        &self,
        session: &ActiveSession,
        result: &AuthenticationResult,
    ) -> ChangeOutcome<Uuid> {
        let operation = AuditOperation::PasskeyAdd;
        let mut tx = self.pool.begin().await?;
        let accepted = match lock_change(&mut tx, session).await? {
            Ok(()) => accept_passkey(&mut tx, session.account_id, result)
                .await?
                .map_err(PasskeyRejection::Verification),
            Err(rejection) => Err(rejection),
        };
        match accepted {
            Ok(id) => {
                tx.commit().await?;
                Ok(Ok(id))
            }
            Err(rejection) => deny(tx, session, operation, None, rejection).await,
        }
    }

    /// Stores a registration opened by `accept_verification`, if the passkey that confirmed it
    /// still exists.
    pub async fn add_passkey(
        &self,
        session: &ActiveSession,
        verified_by: Uuid,
        passkey: &Passkey,
    ) -> ChangeOutcome<PasskeyRecord> {
        let operation = AuditOperation::PasskeyAdd;
        let mut tx = self.pool.begin().await?;
        if let Err(rejection) = lock_change(&mut tx, session).await? {
            return deny(tx, session, operation, None, rejection).await;
        }
        let verified: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM passkeys WHERE id = $1 AND account_id = $2)",
        )
        .bind(verified_by)
        .bind(session.account_id)
        .fetch_one(&mut *tx)
        .await?;
        if !verified {
            let rejection = PasskeyRejection::Verification(SignInRejection::PasskeyRemoved);
            return deny(tx, session, operation, None, rejection).await;
        }
        let inserted: Option<RecordRow> = sqlx::query_as(concat!(
            "INSERT INTO passkeys (account_id, credential_id, credential) VALUES ($1, $2, $3) \
             ON CONFLICT (credential_id) DO NOTHING RETURNING ",
            record_columns!()
        ))
        .bind(session.account_id)
        .bind(passkey.cred_id().as_slice())
        .bind(Json(passkey))
        .fetch_optional(&mut *tx)
        .await?;
        let Some(added) = inserted.map(record) else {
            let rejection = PasskeyRejection::CredentialInUse;
            return deny(tx, session, operation, None, rejection).await;
        };
        audit_change(&mut tx, session, operation, Some(added.id), None).await?;
        tx.commit().await?;
        Ok(Ok(added))
    }

    /// Removes `target`, confirmed by another passkey of the account, and ends the account's other
    /// sessions. Never removes the last one.
    pub async fn remove_passkey(
        &self,
        session: &ActiveSession,
        target: Uuid,
        result: &AuthenticationResult,
    ) -> ChangeOutcome<()> {
        let operation = AuditOperation::PasskeyRemove;
        let mut tx = self.pool.begin().await?;
        let locked = lock_change(&mut tx, session).await?;
        // Read even after a refusal: only an id of this account may reach the audit row.
        let ids: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM passkeys WHERE account_id = $1")
            .bind(session.account_id)
            .fetch_all(&mut *tx)
            .await?;
        let owned = ids.contains(&target).then_some(target);
        let refusal = match locked {
            Err(rejection) => Some(rejection),
            Ok(()) if owned.is_none() => Some(PasskeyRejection::UnknownPasskey),
            Ok(()) if ids.len() == 1 => Some(PasskeyRejection::LastPasskey),
            Ok(()) => match accept_passkey(&mut tx, session.account_id, result).await? {
                Err(rejection) => Some(PasskeyRejection::Verification(rejection)),
                Ok(confirmed) if confirmed == target => Some(PasskeyRejection::VerifiedByTarget),
                Ok(_) => None,
            },
        };
        if let Some(rejection) = refusal {
            return deny(tx, session, operation, owned, rejection).await;
        }
        sqlx::query("DELETE FROM passkeys WHERE id = $1 AND account_id = $2")
            .bind(target)
            .bind(session.account_id)
            .execute(&mut *tx)
            .await?;
        session::end_all(&mut tx, session.account_id, Some(session.id)).await?;
        audit_change(&mut tx, session, operation, owned, None).await?;
        tx.commit().await?;
        Ok(Ok(()))
    }

    /// Audits a denial decided outside a transaction. `passkey_id` must belong to the session's
    /// account.
    pub async fn record_passkey_denial(
        &self,
        session: &ActiveSession,
        operation: AuditOperation,
        passkey_id: Option<Uuid>,
        rejection: PasskeyRejection,
    ) -> Result<(), DependencyError> {
        let mut conn = self.pool.acquire().await?;
        audit_change(&mut conn, session, operation, passkey_id, Some(rejection)).await
    }
}
