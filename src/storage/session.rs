use sqlx::PgConnection;
use uuid::Uuid;

use super::account::lock_actor_and_target;
use super::{DependencyError, PostgresStore, audit};
use crate::domain::{
    AccountRejection, ActiveSession, AuditActor, AuditEvent, AuditOperation, AuditOutcome,
    AuditReason, SESSION_ABSOLUTE_SECS, SESSION_IDLE_SECS, SessionRecord, SignOutAddresses,
    SignOutClaim, SignOutDecision, Username,
};

/// A live session aliased `s`, with the absolute limit as `$1` and the idle limit as `$2`.
macro_rules! live_conditions {
    () => {
        "s.ended_at IS NULL \
         AND clock_timestamp() - s.authenticated_at < make_interval(secs => $1) \
         AND clock_timestamp() - s.last_used_at < make_interval(secs => $2)"
    };
}

/// Ends a live session and audits it, returning whether one ended. The actor defaults to the
/// session's owner. The caller holds the owner's account row lock.
pub(super) async fn end_and_audit(
    conn: &mut PgConnection,
    token_hash: &[u8; 32],
    actor: Option<Uuid>,
    application_id: Option<Uuid>,
) -> Result<bool, DependencyError> {
    let owner: Option<Uuid> = sqlx::query_scalar(
        "UPDATE sso_sessions SET ended_at = clock_timestamp() \
         WHERE token_hash = $1 AND ended_at IS NULL RETURNING account_id",
    )
    .bind(token_hash.as_slice())
    .fetch_optional(&mut *conn)
    .await?;
    let Some(owner) = owner else {
        return Ok(false);
    };
    let event = AuditEvent {
        operation: AuditOperation::SessionEnd,
        actor: AuditActor::Account(actor.unwrap_or(owner)),
        target: Some(owner),
        outcome: AuditOutcome::Success,
    };
    audit::record_for_application(conn, event, application_id, None).await?;
    Ok(true)
}

/// Ends every live session of an account but `except`, without a `session_end` row for each. The
/// caller holds the account row lock.
pub(super) async fn end_all(
    conn: &mut PgConnection,
    account_id: Uuid,
    except: Option<Uuid>,
) -> Result<(), DependencyError> {
    sqlx::query(
        "UPDATE sso_sessions SET ended_at = clock_timestamp() \
         WHERE account_id = $1 AND id IS DISTINCT FROM $2 AND ended_at IS NULL",
    )
    .bind(account_id)
    .bind(except)
    .execute(conn)
    .await?;
    Ok(())
}

/// The conditions of `use_session`, without recording a use.
pub(super) async fn is_live(
    conn: &mut PgConnection,
    session_id: Uuid,
    account_id: Uuid,
) -> Result<bool, DependencyError> {
    sqlx::query_scalar(concat!(
        "SELECT EXISTS (SELECT 1 FROM sso_sessions s WHERE ",
        live_conditions!(),
        " AND s.id = $3 AND s.account_id = $4)"
    ))
    .bind(f64::from(SESSION_ABSOLUTE_SECS))
    .bind(f64::from(SESSION_IDLE_SECS))
    .bind(session_id)
    .bind(account_id)
    .fetch_one(conn)
    .await
    .map_err(Into::into)
}

/// The times of a recorded use, as Unix seconds of the database clock.
pub(super) struct SessionUse {
    pub(super) used_at: i64,
    pub(super) authenticated_at: i64,
}

/// Records a use if the session is still live. The caller holds the account row lock.
pub(super) async fn record_use(
    conn: &mut PgConnection,
    session_id: Uuid,
    account_id: Uuid,
) -> Result<Option<SessionUse>, DependencyError> {
    let times: Option<(i64, i64)> = sqlx::query_as(concat!(
        "UPDATE sso_sessions s SET last_used_at = clock_timestamp() WHERE ",
        live_conditions!(),
        " AND s.id = $3 AND s.account_id = $4 \
         RETURNING floor(extract(epoch FROM s.last_used_at))::bigint, \
         floor(extract(epoch FROM s.authenticated_at))::bigint"
    ))
    .bind(f64::from(SESSION_ABSOLUTE_SECS))
    .bind(f64::from(SESSION_IDLE_SECS))
    .bind(session_id)
    .bind(account_id)
    .fetch_optional(conn)
    .await?;
    Ok(times.map(|(used_at, authenticated_at)| SessionUse {
        used_at,
        authenticated_at,
    }))
}

impl PostgresStore {
    /// Checks the session and records the use in one statement.
    pub async fn use_session(
        &self,
        token_hash: &[u8; 32],
    ) -> Result<Option<ActiveSession>, DependencyError> {
        let row: Option<(Uuid, Uuid, String, bool)> = sqlx::query_as(concat!(
            "UPDATE sso_sessions s SET last_used_at = clock_timestamp() FROM accounts a WHERE ",
            live_conditions!(),
            " AND s.token_hash = $3 AND a.id = s.account_id AND a.status = 'active' \
             RETURNING s.id, s.account_id, a.username, a.is_administrator"
        ))
        .bind(f64::from(SESSION_ABSOLUTE_SECS))
        .bind(f64::from(SESSION_IDLE_SECS))
        .bind(token_hash.as_slice())
        .fetch_optional(&self.pool)
        .await?;
        row.map(|(id, account_id, username, is_administrator)| {
            let username = Username::parse(&username).map_err(|_| DependencyError::Other)?;
            Ok(ActiveSession::new(
                id,
                account_id,
                username,
                is_administrator,
            ))
        })
        .transpose()
    }

    /// Live sessions of an active account, newest first. `None` for an unknown account. Reading
    /// does not count as a use.
    pub async fn account_sessions(
        &self,
        account_id: Uuid,
    ) -> Result<Option<Vec<SessionRecord>>, DependencyError> {
        let known: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM accounts WHERE id = $1)")
                .bind(account_id)
                .fetch_one(&self.pool)
                .await?;
        if !known {
            return Ok(None);
        }
        let rows: Vec<(Uuid, Option<String>, String, String)> = sqlx::query_as(concat!(
            "SELECT s.id, s.client, \
             to_char(s.authenticated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"'), \
             to_char(s.last_used_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') \
             FROM sso_sessions s JOIN accounts a ON a.id = s.account_id WHERE ",
            live_conditions!(),
            " AND s.account_id = $3 AND a.status = 'active' \
             ORDER BY s.authenticated_at DESC, s.id"
        ))
        .bind(f64::from(SESSION_ABSOLUTE_SECS))
        .bind(f64::from(SESSION_IDLE_SECS))
        .bind(account_id)
        .fetch_all(&self.pool)
        .await?;
        let records = rows
            .into_iter()
            .map(|(id, client, signed_in_at, last_used_at)| SessionRecord {
                id,
                client,
                signed_in_at,
                last_used_at,
            });
        Ok(Some(records.collect()))
    }

    /// Ends one live session of `account_id`. Every outcome is audited.
    pub async fn revoke_session(
        &self,
        actor: &ActiveSession,
        account_id: Uuid,
        session_id: Uuid,
    ) -> Result<Result<(), AccountRejection>, DependencyError> {
        let audit_actor = AuditActor::Account(actor.account_id);
        let mut tx = self.pool.begin().await?;
        let locked = lock_actor_and_target(&mut tx, audit_actor, Some(account_id), None).await?;
        let (target, outcome) = match locked {
            Err(rejection) => (None, Err(rejection)),
            Ok(found) => {
                let target = found.map(|locked| locked.account.id);
                let outcome = if !is_live(&mut tx, actor.id, actor.account_id).await? {
                    Err(AccountRejection::ActorSessionEnded)
                } else if target.is_none() {
                    Err(AccountRejection::UnknownAccount)
                } else {
                    // One statement: `use_session` writes the row without the account lock.
                    let ended: Option<Uuid> = sqlx::query_scalar(concat!(
                        "UPDATE sso_sessions s SET ended_at = clock_timestamp() WHERE ",
                        live_conditions!(),
                        " AND s.id = $3 AND s.account_id = $4 RETURNING s.id"
                    ))
                    .bind(f64::from(SESSION_ABSOLUTE_SECS))
                    .bind(f64::from(SESSION_IDLE_SECS))
                    .bind(session_id)
                    .bind(account_id)
                    .fetch_optional(&mut *tx)
                    .await?;
                    ended.ok_or(AccountRejection::SessionNotActive)
                };
                (target, outcome)
            }
        };
        let event = AuditEvent {
            operation: AuditOperation::SessionRevoke,
            actor: audit_actor,
            target,
            outcome: match outcome {
                Ok(_) => AuditOutcome::Success,
                Err(rejection) => AuditOutcome::Denied(AuditReason::Account(rejection)),
            },
        };
        audit::record_for_session(&mut tx, event, outcome.ok()).await?;
        tx.commit().await?;
        Ok(outcome.map(drop))
    }

    /// Ends expired and inactive-account sessions too.
    pub async fn end_session(&self, token_hash: &[u8; 32]) -> Result<bool, DependencyError> {
        let mut tx = self.pool.begin().await?;
        // Account first: the audit row's foreign key locks it, and every writer takes it first.
        sqlx::query(
            "SELECT id FROM accounts WHERE id = \
             (SELECT account_id FROM sso_sessions WHERE token_hash = $1) FOR UPDATE",
        )
        .bind(token_hash.as_slice())
        .execute(&mut *tx)
        .await?;
        let ended = end_and_audit(&mut tx, token_hash, None, None).await?;
        tx.commit().await?;
        Ok(ended)
    }

    /// Sign-out asked for by an application. Ends the session at once when the claim proves it is
    /// about that session, or when `confirmed`. A live session is otherwise left exactly as it was:
    /// reading it is not a use.
    pub async fn sign_out(
        &self,
        token_hash: Option<&[u8; 32]>,
        claim: &SignOutClaim,
        confirmed: bool,
    ) -> Result<SignOutDecision, DependencyError> {
        let mut tx = self.pool.begin().await?;
        let session = match token_hash {
            Some(hash) => open_session(&mut tx, hash).await?,
            None => None,
        };
        let live = session.as_ref().is_some_and(|session| session.live);
        let of_session = claim.hint.is_some_and(|hint| {
            session.as_ref().is_some_and(|session| {
                session.id == hint.session_id && session.account_id == hint.account_id
            })
        });
        let registered: Option<Vec<String>> = match claim.application_id {
            Some(application) => {
                // Locked only for a live session, so that a delete of the application waits or is
                // seen. Anyone can reach this without one.
                let statement = if live {
                    "SELECT sign_out_addresses FROM applications WHERE id = $1 FOR KEY SHARE"
                } else {
                    "SELECT sign_out_addresses FROM applications WHERE id = $1"
                };
                sqlx::query_scalar(statement)
                    .bind(application)
                    .fetch_optional(&mut *tx)
                    .await?
            }
            None => None,
        };
        let known = registered.is_some();
        let proven = claim.hint.is_some() && known;
        let matches = proven && of_session;
        if let Some(session) = session.as_ref()
            && session.live
            && !matches
            && !confirmed
        {
            let username =
                Username::parse(&session.username).map_err(|_| DependencyError::Other)?;
            return Ok(SignOutDecision::Confirm { username });
        }
        let return_to = match (registered, &claim.return_to) {
            (Some(registered), Some(asked)) => SignOutAddresses::parse(&registered)
                .map_err(|_| DependencyError::Other)?
                .find(asked)
                .cloned(),
            _ => None,
        };
        // A dead session is ended unasked, so only its own token names an application there.
        let named = claim.application_id.filter(|_| matches || (live && known));
        let ended = match token_hash {
            Some(hash) if session.is_some() => end_and_audit(&mut tx, hash, None, named).await?,
            _ => false,
        };
        tx.commit().await?;
        Ok(SignOutDecision::SignedOut {
            ended,
            proven,
            return_to,
        })
    }
}

/// A session that has not been ended, live or not.
struct OpenSession {
    id: Uuid,
    account_id: Uuid,
    username: String,
    /// Within both limits, and of an active account.
    live: bool,
}

/// Locks the owner's account row, then reads the session.
async fn open_session(
    conn: &mut PgConnection,
    token_hash: &[u8; 32],
) -> Result<Option<OpenSession>, DependencyError> {
    sqlx::query(
        "SELECT id FROM accounts WHERE id = \
         (SELECT account_id FROM sso_sessions WHERE token_hash = $1 AND ended_at IS NULL) \
         FOR UPDATE",
    )
    .bind(token_hash.as_slice())
    .execute(&mut *conn)
    .await?;
    // Its own statement: the snapshot must follow the wait for the lock.
    let row: Option<(Uuid, Uuid, String, bool)> = sqlx::query_as(concat!(
        "SELECT s.id, s.account_id, a.username, (",
        live_conditions!(),
        " AND a.status = 'active') FROM sso_sessions s JOIN accounts a ON a.id = s.account_id \
         WHERE s.token_hash = $3 AND s.ended_at IS NULL"
    ))
    .bind(f64::from(SESSION_ABSOLUTE_SECS))
    .bind(f64::from(SESSION_IDLE_SECS))
    .bind(token_hash.as_slice())
    .fetch_optional(conn)
    .await?;
    Ok(row.map(|(id, account_id, username, live)| OpenSession {
        id,
        account_id,
        username,
        live,
    }))
}
