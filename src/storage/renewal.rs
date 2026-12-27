use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

use super::access::{application_remains, check_access};
use super::account::lock_account;
use super::session::{is_live, record_use};
use super::{DependencyError, ExchangeDecision, PostgresStore, audit};
use crate::domain::{
    APPLICATION_ACCESS_SECS, AccessDenial, AccountStatus, AuditActor, AuditEvent, AuditOperation,
    AuditOutcome, AuditReason, IdentityGrant, REFRESH_TOKEN_KEPT_SECS, RenewalRejection, Scopes,
    UNKNOWN_TOKEN_EVENT_SECS,
};

// Every write to a token row happens under the lock of its account, except the delete of its
// application, which holds the application instead.

pub(super) async fn store_token(
    conn: &mut PgConnection,
    token_hash: &[u8; 32],
    account_id: Uuid,
    application_id: Uuid,
    session_id: Uuid,
    scopes: Scopes,
) -> Result<(), DependencyError> {
    sqlx::query(
        "INSERT INTO refresh_tokens (token_hash, account_id, application_id, session_id, scope) \
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(token_hash.as_slice())
    .bind(account_id)
    .bind(application_id)
    .bind(session_id)
    .bind(scopes.to_string())
    .execute(conn)
    .await?;
    Ok(())
}

/// One account only: a global delete could deadlock with another one. Skips locked rows: only the
/// delete of an application can hold them, and waiting for it could deadlock.
pub(super) async fn delete_old_tokens(
    conn: &mut PgConnection,
    account_id: Uuid,
) -> Result<(), DependencyError> {
    sqlx::query(
        "DELETE FROM refresh_tokens WHERE token_hash IN (\
         SELECT r.token_hash FROM refresh_tokens r JOIN sso_sessions s ON s.id = r.session_id \
         WHERE r.account_id = $1 \
         AND clock_timestamp() - s.authenticated_at >= make_interval(secs => $2) \
         FOR UPDATE OF r SKIP LOCKED)",
    )
    .bind(account_id)
    .bind(f64::from(REFRESH_TOKEN_KEPT_SECS))
    .execute(conn)
    .await?;
    Ok(())
}

async fn record_refusal(
    conn: &mut PgConnection,
    account_id: Option<Uuid>,
    application_id: Uuid,
    reason: AuditReason,
) -> Result<(), DependencyError> {
    let event = AuditEvent {
        operation: AuditOperation::TokenRenewal,
        actor: account_id.map_or(AuditActor::Unauthenticated, AuditActor::Account),
        target: account_id,
        outcome: AuditOutcome::Denied(reason),
    };
    audit::record_for_application(conn, event, Some(application_id), None).await
}

impl PostgresStore {
    /// The caller has authenticated the application. A success writes no security event; it
    /// records a use of the session, as the last check.
    pub async fn renew(
        &self,
        application_id: Uuid,
        token_hash: Option<&[u8; 32]>,
        scope: Option<&str>,
    ) -> Result<ExchangeDecision, DependencyError> {
        let mut tx = self.pool.begin().await?;
        let owner: Option<Uuid> = match token_hash {
            Some(hash) => {
                sqlx::query_scalar(
                    "SELECT account_id FROM refresh_tokens \
                     WHERE token_hash = $1 AND application_id = $2",
                )
                .bind(hash.as_slice())
                .bind(application_id)
                .fetch_optional(&mut *tx)
                .await?
            }
            None => None,
        };
        let (Some(token_hash), Some(account_id)) = (token_hash, owner) else {
            return refuse_unknown(tx, application_id).await;
        };
        let account = lock_account(&mut tx, account_id).await?;
        // Again: it may have been deleted while this waited for the lock.
        let token: Option<(Uuid, String)> =
            sqlx::query_as("SELECT session_id, scope FROM refresh_tokens WHERE token_hash = $1")
                .bind(token_hash.as_slice())
                .fetch_optional(&mut *tx)
                .await?;
        let Some((session_id, granted)) = token else {
            return refuse_unknown(tx, application_id).await;
        };
        let ended = AuditReason::Renewal(RenewalRejection::SessionEnded);
        let live = is_live(&mut tx, session_id, account_id).await?;
        if !live && account.status == AccountStatus::Active {
            return refuse(tx, token_hash, account_id, application_id, ended).await;
        }
        let groups = match check_access(&mut tx, account_id, application_id).await? {
            Ok(groups) => groups,
            Err(denial) => {
                let reason = AuditReason::Access(denial);
                return refuse(tx, token_hash, account_id, application_id, reason).await;
            }
        };
        if !live {
            return Err(DependencyError::Other);
        }
        let scopes = Scopes::parse(&granted).ok_or(DependencyError::Other)?;
        let wide = RenewalRejection::ScopeNotGranted;
        if scope.is_some_and(|raw| !scopes.covers(raw)) {
            let reason = AuditReason::Renewal(wide);
            return refuse(tx, token_hash, account_id, application_id, reason).await;
        }
        let Some(used) = record_use(&mut tx, session_id, account_id).await? else {
            return refuse(tx, token_hash, account_id, application_id, ended).await;
        };
        // A wide scope stays marked: alternating requests would otherwise add events for ever.
        sqlx::query(
            "UPDATE refresh_tokens SET refused_reason = NULL \
             WHERE token_hash = $1 AND refused_reason <> $2",
        )
        .bind(token_hash.as_slice())
        .bind(wide.as_str())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(ExchangeDecision::Granted(IdentityGrant {
            account_id,
            nonce: None,
            issued_at: used.used_at,
            expires_at: used.used_at + i64::from(APPLICATION_ACCESS_SECS),
            auth_time: used.authenticated_at,
            session_id,
            scopes,
            username: account.username,
            email: account.email,
            groups,
        }))
    }
}

/// Audited at most once an hour for each application. Never after `check_access`: two
/// transactions that share the application row would wait for each other.
async fn refuse_unknown(
    mut tx: Transaction<'_, Postgres>,
    application_id: Uuid,
) -> Result<ExchangeDecision, DependencyError> {
    let mut reason = AuditReason::Renewal(RenewalRejection::UnknownToken);
    let marked = sqlx::query(
        "UPDATE applications SET unknown_token_at = clock_timestamp() \
         WHERE id = $1 AND (unknown_token_at IS NULL \
         OR clock_timestamp() - unknown_token_at >= make_interval(secs => $2))",
    )
    .bind(application_id)
    .bind(f64::from(UNKNOWN_TOKEN_EVENT_SECS))
    .execute(&mut *tx)
    .await?;
    if marked.rows_affected() == 1 {
        record_refusal(&mut tx, None, application_id, reason).await?;
    } else {
        // No `KEY SHARE` before the update above: with a delete waiting, the upgrade can deadlock.
        let known: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM applications WHERE id = $1)")
                .bind(application_id)
                .fetch_one(&mut *tx)
                .await?;
        if !known {
            reason = AuditReason::Access(AccessDenial::UnknownApplication);
        }
    }
    tx.commit().await?;
    Ok(ExchangeDecision::Refused {
        account_id: None,
        reason,
    })
}

/// Audited when the reason differs from the last one audited for this token. The caller holds the
/// lock of the account.
async fn refuse(
    mut tx: Transaction<'_, Postgres>,
    token_hash: &[u8; 32],
    account_id: Uuid,
    application_id: Uuid,
    reason: AuditReason,
) -> Result<ExchangeDecision, DependencyError> {
    if !application_remains(&mut tx, application_id).await? {
        tx.commit().await?;
        return Ok(ExchangeDecision::Refused {
            account_id: Some(account_id),
            reason: AuditReason::Access(AccessDenial::UnknownApplication),
        });
    }
    let marked = sqlx::query(
        "UPDATE refresh_tokens SET refused_reason = $2 \
         WHERE token_hash = $1 AND refused_reason IS DISTINCT FROM $2",
    )
    .bind(token_hash.as_slice())
    .bind(reason.as_str())
    .execute(&mut *tx)
    .await?;
    if marked.rows_affected() == 1 {
        record_refusal(&mut tx, Some(account_id), application_id, reason).await?;
    }
    tx.commit().await?;
    Ok(ExchangeDecision::Refused {
        account_id: Some(account_id),
        reason,
    })
}
