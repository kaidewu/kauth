use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

use super::access::application_remains;
use super::account::lock_account;
use super::renewal::{delete_old_tokens, store_token};
use super::session::is_live;
use super::theme::default_or_nostromo;
use super::{DependencyError, PostgresStore, audit, decide_access};
use crate::domain::{
    APPLICATION_ACCESS_SECS, AUTHORIZATION_CODE_SECS, AccessDenial, AccountStatus,
    ApplicationEntry, AuditActor, AuditEvent, AuditOperation, AuditOutcome, AuditReason,
    AuthorizationDecision, AuthorizationRequest, Callbacks, ExchangeRejection, IdentityGrant,
    SESSION_ABSOLUTE_SECS, Scopes, ThemeRef, TokenRequest,
};

/// What the store decided for a code or a refresh token of an authenticated application.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExchangeDecision {
    Granted(IdentityGrant),
    Refused {
        account_id: Option<Uuid>,
        reason: AuditReason,
    },
}

async fn record_exchange(
    conn: &mut PgConnection,
    account_id: Option<Uuid>,
    application_id: Uuid,
    refused: Option<AuditReason>,
) -> Result<(), DependencyError> {
    let event = AuditEvent {
        operation: AuditOperation::TokenExchange,
        actor: account_id.map_or(AuditActor::Unauthenticated, AuditActor::Account),
        target: account_id,
        outcome: refused.map_or(AuditOutcome::Success, AuditOutcome::Denied),
    };
    audit::record_for_application(conn, event, Some(application_id), None).await
}

/// Writes and commits the refusal, or nothing when the application is gone.
async fn refuse_exchange(
    mut tx: Transaction<'_, Postgres>,
    account_id: Option<Uuid>,
    application_id: Uuid,
    mut reason: AuditReason,
) -> Result<ExchangeDecision, DependencyError> {
    // The event references the account, which locks it. Account before application, always, or a
    // delete by that account can deadlock with this.
    if let Some(account_id) = account_id {
        sqlx::query("SELECT 1 FROM accounts WHERE id = $1 FOR KEY SHARE")
            .bind(account_id)
            .execute(&mut *tx)
            .await?;
    }
    if application_remains(&mut tx, application_id).await? {
        record_exchange(&mut tx, account_id, application_id, Some(reason)).await?;
    } else {
        reason = AuditReason::Access(AccessDenial::UnknownApplication);
    }
    tx.commit().await?;
    Ok(ExchangeDecision::Refused { account_id, reason })
}

async fn why_not_consumed(
    conn: &mut PgConnection,
    code_hash: &[u8; 32],
    request: &TokenRequest,
) -> Result<ExchangeRejection, DependencyError> {
    let row: Option<(bool, bool, bool)> = sqlx::query_as(
        "SELECT consumed_at IS NOT NULL, \
         clock_timestamp() - decided_at >= make_interval(secs => $2), callback <> $3 \
         FROM authorization_codes WHERE code_hash = $1",
    )
    .bind(code_hash.as_slice())
    .bind(f64::from(AUTHORIZATION_CODE_SECS))
    .bind(&request.callback)
    .fetch_optional(conn)
    .await?;
    Ok(match row {
        Some((true, _, _)) => ExchangeRejection::CodeUsed,
        None | Some((_, true, _)) => ExchangeRejection::CodeExpired,
        Some((_, _, true)) => ExchangeRejection::CallbackMismatch,
        Some(_) => ExchangeRejection::VerifierMismatch,
    })
}

impl PostgresStore {
    /// Whether the secret hash belongs to the application.
    pub async fn authenticate_application(
        &self,
        application_id: Uuid,
        secret_hash: &[u8; 32],
    ) -> Result<bool, DependencyError> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM applications WHERE id = $1 AND secret_hash = $2)",
        )
        .bind(application_id)
        .bind(secret_hash.as_slice())
        .fetch_one(&self.pool)
        .await
        .map_err(Into::into)
    }

    /// Consumes a code at most once. The caller has authenticated the application. A refusal is
    /// audited and leaves the code as it was. `refresh_hash` is stored only when the code was
    /// granted `offline_access`.
    pub async fn exchange_code(
        &self,
        application_id: Uuid,
        code_hash: Option<&[u8; 32]>,
        request: &TokenRequest,
        refresh_hash: &[u8; 32],
    ) -> Result<ExchangeDecision, DependencyError> {
        let mut tx = self.pool.begin().await?;
        let code: Option<(Uuid, Uuid)> = match code_hash {
            Some(hash) => {
                sqlx::query_as(
                    "SELECT account_id, session_id FROM authorization_codes \
                     WHERE code_hash = $1 AND application_id = $2",
                )
                .bind(hash.as_slice())
                .bind(application_id)
                .fetch_optional(&mut *tx)
                .await?
            }
            None => None,
        };
        let (Some(code_hash), Some((account_id, session_id))) = (code_hash, code) else {
            let reason = AuditReason::Exchange(ExchangeRejection::UnknownCode);
            return refuse_exchange(tx, None, application_id, reason).await;
        };
        // Name changes wait for this lock, so both belong to the state that is decided.
        let account = lock_account(&mut tx, account_id).await?;
        let live = is_live(&mut tx, session_id, account_id).await?;
        if !live && account.status == AccountStatus::Active {
            let reason = AuditReason::Exchange(ExchangeRejection::SessionEnded);
            return refuse_exchange(tx, Some(account_id), application_id, reason).await;
        }
        let groups = match decide_access(&mut tx, account_id, application_id).await? {
            Ok(groups) => groups,
            Err(denial) => {
                let reason = AuditReason::Access(denial);
                return refuse_exchange(tx, Some(account_id), application_id, reason).await;
            }
        };
        if !live {
            return Err(DependencyError::Other);
        }
        // The one guard of single use, age, callback and PKCE.
        let consumed: Option<(Option<String>, String, i64, i64, i64)> = sqlx::query_as(
            "UPDATE authorization_codes c SET consumed_at = clock_timestamp() \
             FROM sso_sessions s WHERE s.id = c.session_id AND c.code_hash = $1 \
             AND c.consumed_at IS NULL \
             AND clock_timestamp() - c.decided_at < make_interval(secs => $2) \
             AND c.callback = $3 AND c.code_challenge = $4 \
             RETURNING c.nonce, c.scope, floor(extract(epoch FROM c.consumed_at))::bigint, \
             floor(extract(epoch FROM c.decided_at))::bigint + $5, \
             floor(extract(epoch FROM s.authenticated_at))::bigint",
        )
        .bind(code_hash.as_slice())
        .bind(f64::from(AUTHORIZATION_CODE_SECS))
        .bind(&request.callback)
        .bind(request.challenge.as_slice())
        .bind(i64::from(APPLICATION_ACCESS_SECS))
        .fetch_optional(&mut *tx)
        .await?;
        let Some((nonce, scope, issued_at, expires_at, auth_time)) = consumed else {
            let rejection = why_not_consumed(&mut tx, code_hash, request).await?;
            // The `application_access` success belongs to an issued token only.
            tx.rollback().await?;
            let reason = AuditReason::Exchange(rejection);
            let tx = self.pool.begin().await?;
            return refuse_exchange(tx, Some(account_id), application_id, reason).await;
        };
        // Before the commit, so that a failure leaves the code unused.
        let scopes = Scopes::parse(&scope).ok_or(DependencyError::Other)?;
        if scopes.offline_access {
            store_token(
                &mut tx,
                refresh_hash,
                account_id,
                application_id,
                session_id,
                scopes,
            )
            .await?;
        }
        record_exchange(&mut tx, Some(account_id), application_id, None).await?;
        tx.commit().await?;
        Ok(ExchangeDecision::Granted(IdentityGrant {
            account_id,
            nonce,
            issued_at,
            expires_at,
            auth_time,
            session_id,
            scopes,
            username: account.username,
            email: account.email,
            groups,
        }))
    }

    /// `None` for an unknown application.
    pub async fn application_entry(
        &self,
        application: Uuid,
    ) -> Result<Option<ApplicationEntry>, DependencyError> {
        // A scalar subquery, so that a missing default row does not hide the application.
        let row: Option<(Vec<String>, Option<Uuid>, Option<Uuid>)> = sqlx::query_as(
            "SELECT a.callbacks, c.theme_id, v.address FROM applications a \
             CROSS JOIN LATERAL (SELECT coalesce(a.theme_id, \
             (SELECT theme_id FROM default_theme)) AS theme_id) c \
             LEFT JOIN theme_versions v ON v.theme_id = c.theme_id AND v.state = 'published' \
             WHERE a.id = $1",
        )
        .bind(application)
        .fetch_optional(&self.pool)
        .await?;
        row.map(|(callbacks, theme, version)| {
            Ok(ApplicationEntry {
                callbacks: Callbacks::parse(&callbacks).map_err(|_| DependencyError::Other)?,
                theme: ThemeRef {
                    theme: default_or_nostromo(theme),
                    version,
                },
            })
        })
        .transpose()
    }

    /// Decides a validated request and stores the code hash only when it is granted. A denial is
    /// audited and committed.
    pub async fn authorize(
        &self,
        session_hash: &[u8; 32],
        request: &AuthorizationRequest,
        code_hash: &[u8; 32],
    ) -> Result<AuthorizationDecision, DependencyError> {
        let mut tx = self.pool.begin().await?;
        // Ended sessions too: they can still lead to a denial, until their absolute age, so that
        // an old cookie does not add audit rows for ever.
        let session: Option<(Uuid, Uuid)> = sqlx::query_as(
            "SELECT id, account_id FROM sso_sessions WHERE token_hash = $1 \
             AND clock_timestamp() - authenticated_at < make_interval(secs => $2)",
        )
        .bind(session_hash.as_slice())
        .bind(f64::from(SESSION_ABSOLUTE_SECS))
        .fetch_optional(&mut *tx)
        .await?;
        let Some((session_id, account_id)) = session else {
            return Ok(AuthorizationDecision::SignInRequired);
        };
        let status: String =
            sqlx::query_scalar("SELECT status FROM accounts WHERE id = $1 FOR UPDATE")
                .bind(account_id)
                .fetch_one(&mut *tx)
                .await?;
        let live = is_live(&mut tx, session_id, account_id).await?;
        if !live && AccountStatus::parse(&status) == Some(AccountStatus::Active) {
            return Ok(AuthorizationDecision::SignInRequired);
        }
        if live && let Some(max_age) = request.max_age {
            let too_old: bool = sqlx::query_scalar(
                "SELECT clock_timestamp() - authenticated_at > make_interval(secs => $2) \
                 FROM sso_sessions WHERE id = $1",
            )
            .bind(session_id)
            .bind(f64::from(max_age))
            .fetch_one(&mut *tx)
            .await?;
            if too_old {
                return Ok(AuthorizationDecision::SignInRequired);
            }
        }
        if let Err(denial) = decide_access(&mut tx, account_id, request.application_id).await? {
            tx.commit().await?;
            return Ok(AuthorizationDecision::Denied { account_id, denial });
        }
        if !live {
            return Err(DependencyError::Other);
        }
        // Skips locked rows: see `delete_old_tokens`.
        sqlx::query(
            "DELETE FROM authorization_codes WHERE code_hash IN (\
             SELECT code_hash FROM authorization_codes WHERE account_id = $1 \
             AND clock_timestamp() - decided_at >= make_interval(secs => $2) \
             FOR UPDATE SKIP LOCKED)",
        )
        .bind(account_id)
        .bind(f64::from(AUTHORIZATION_CODE_SECS))
        .execute(&mut *tx)
        .await?;
        delete_old_tokens(&mut tx, account_id).await?;
        sqlx::query(
            "INSERT INTO authorization_codes (code_hash, account_id, application_id, session_id, \
             callback, code_challenge, nonce, scope) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(code_hash.as_slice())
        .bind(account_id)
        .bind(request.application_id)
        .bind(session_id)
        .bind(&request.callback)
        .bind(request.code_challenge.as_slice())
        .bind(request.nonce.as_deref())
        .bind(request.scopes.to_string())
        .execute(&mut *tx)
        .await?;
        sqlx::query("UPDATE sso_sessions SET last_used_at = clock_timestamp() WHERE id = $1")
            .bind(session_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(AuthorizationDecision::Granted)
    }
}
