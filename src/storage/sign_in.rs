use sqlx::PgConnection;
use sqlx::types::Json;
use uuid::Uuid;
use webauthn_rs::prelude::{AuthenticationResult, Passkey};

use super::{DependencyError, PostgresStore, audit, session};
use crate::domain::{
    AccountStatus, ActiveSession, AuditActor, AuditEvent, AuditOperation, AuditOutcome,
    AuditReason, ClientLabel, SignInRejection, Username,
};

#[derive(Debug)]
pub struct SignInCandidate {
    pub account_id: Uuid,
    pub passkeys: Vec<Passkey>,
}

/// Locks the passkey, compares the counter with the stored one and applies the result. Returns the
/// passkey's internal id.
pub(super) async fn accept_passkey(
    conn: &mut PgConnection,
    account_id: Uuid,
    result: &AuthenticationResult,
) -> Result<Result<Uuid, SignInRejection>, DependencyError> {
    let row: Option<(Uuid, Json<Passkey>, i64)> = sqlx::query_as(
        "SELECT id, credential, (credential->'cred'->>'counter')::bigint FROM passkeys \
         WHERE credential_id = $1 AND account_id = $2 FOR UPDATE",
    )
    .bind(result.cred_id().as_slice())
    .bind(account_id)
    .fetch_optional(&mut *conn)
    .await?;
    let Some((id, Json(mut passkey), stored)) = row else {
        return Ok(Err(SignInRejection::PasskeyRemoved));
    };
    let counter = i64::from(result.counter());
    if (stored > 0 || counter > 0) && counter <= stored {
        return Ok(Err(SignInRejection::CounterRegressed));
    }
    passkey.update_credential(result);
    sqlx::query(
        "UPDATE passkeys SET credential = $1, last_used_at = clock_timestamp() WHERE id = $2",
    )
    .bind(Json(&passkey))
    .bind(id)
    .execute(conn)
    .await?;
    Ok(Ok(id))
}

fn denial_event(account_id: Uuid, rejection: SignInRejection) -> AuditEvent {
    AuditEvent {
        operation: AuditOperation::SignIn,
        actor: AuditActor::Unauthenticated,
        target: Some(account_id),
        outcome: AuditOutcome::Denied(AuditReason::SignIn(rejection)),
    }
}

impl PostgresStore {
    /// Reads only; `complete_sign_in` rechecks everything under locks.
    pub async fn passkeys_for_sign_in(
        &self,
        username: &Username,
    ) -> Result<Result<SignInCandidate, SignInRejection>, DependencyError> {
        let account: Option<(Uuid, String)> =
            sqlx::query_as("SELECT id, status FROM accounts WHERE username = $1")
                .bind(username.as_str())
                .fetch_optional(&self.pool)
                .await?;
        let Some((account_id, status)) = account else {
            return Ok(Err(SignInRejection::UnknownAccount));
        };
        if AccountStatus::parse(&status).ok_or(DependencyError::Other)? != AccountStatus::Active {
            return Ok(Err(SignInRejection::NotActive));
        }
        let passkeys: Vec<Json<Passkey>> =
            sqlx::query_scalar("SELECT credential FROM passkeys WHERE account_id = $1")
                .bind(account_id)
                .fetch_all(&self.pool)
                .await?;
        if passkeys.is_empty() {
            return Ok(Err(SignInRejection::NoPasskey));
        }
        Ok(Ok(SignInCandidate {
            account_id,
            passkeys: passkeys.into_iter().map(|Json(passkey)| passkey).collect(),
        }))
    }

    /// Creates the session, ending `replaced`, or denies with an audit row and no other change.
    pub async fn complete_sign_in(
        &self,
        account_id: Uuid,
        result: &AuthenticationResult,
        token_hash: &[u8; 32],
        replaced: Option<&[u8; 32]>,
        client: Option<&ClientLabel>,
    ) -> Result<Result<ActiveSession, SignInRejection>, DependencyError> {
        let mut tx = self.pool.begin().await?;
        // Also locks the owner of the replaced session; id order prevents deadlocks.
        let accounts: Vec<(Uuid, String, String, bool)> = sqlx::query_as(
            "SELECT id, status, username, is_administrator FROM accounts WHERE id = $1 \
             OR id = (SELECT account_id FROM sso_sessions WHERE token_hash = $2) \
             ORDER BY id FOR UPDATE",
        )
        .bind(account_id)
        .bind(replaced.map(|hash| hash.as_slice()))
        .fetch_all(&mut *tx)
        .await?;
        let (_, status, username, is_administrator) = accounts
            .into_iter()
            .find(|account| account.0 == account_id)
            .ok_or(DependencyError::Other)?;
        let status = AccountStatus::parse(&status).ok_or(DependencyError::Other)?;
        let username = Username::parse(&username).map_err(|_| DependencyError::Other)?;
        let checked = if status == AccountStatus::Active {
            accept_passkey(&mut tx, account_id, result).await?.map(drop)
        } else {
            Err(SignInRejection::NotActive)
        };
        if let Err(rejection) = checked {
            audit::record(&mut tx, denial_event(account_id, rejection)).await?;
            tx.commit().await?;
            return Ok(Err(rejection));
        }
        if let Some(replaced) = replaced {
            session::end_and_audit(&mut tx, replaced, Some(account_id), None).await?;
        }
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO sso_sessions (account_id, token_hash, client) VALUES ($1, $2, $3) \
             RETURNING id",
        )
        .bind(account_id)
        .bind(token_hash.as_slice())
        .bind(client.map(ClientLabel::as_str))
        .fetch_one(&mut *tx)
        .await?;
        let event = AuditEvent {
            operation: AuditOperation::SignIn,
            actor: AuditActor::Account(account_id),
            target: Some(account_id),
            outcome: AuditOutcome::Success,
        };
        audit::record(&mut tx, event).await?;
        tx.commit().await?;
        Ok(Ok(ActiveSession::new(
            id,
            account_id,
            username,
            is_administrator,
        )))
    }

    /// Audits a failed WebAuthn verification.
    pub async fn record_sign_in_denial(
        &self,
        account_id: Uuid,
        rejection: SignInRejection,
    ) -> Result<(), DependencyError> {
        let mut conn = self.pool.acquire().await?;
        audit::record(&mut conn, denial_event(account_id, rejection)).await
    }
}
