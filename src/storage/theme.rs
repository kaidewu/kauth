use sqlx::PgConnection;
use uuid::Uuid;

use super::account::actor_refusal;
use super::{DependencyError, PostgresStore, audit};
use crate::domain::{
    ActiveSession, ApplicationName, AuditActor, AuditEvent, AuditOperation, AuditOutcome,
    AuditReason, NOSTROMO, Theme, ThemeAssignment, ThemeName, ThemeOverview, ThemeRejection,
    ThemeState,
};

/// The default theme, or NOSTROMO when its row is missing: a theme never stops a sign-in.
pub(super) fn default_or_nostromo(stored: Option<Uuid>) -> Uuid {
    stored.unwrap_or_else(|| {
        tracing::warn!(event = "default_theme_missing");
        NOSTROMO
    })
}

/// Waits for a delete of the theme, and makes it wait.
async fn lock_theme(conn: &mut PgConnection, theme: Uuid) -> Result<Option<Uuid>, DependencyError> {
    let found = sqlx::query_scalar("SELECT id FROM themes WHERE id = $1 FOR KEY SHARE")
        .bind(theme)
        .fetch_optional(conn)
        .await?;
    Ok(found)
}

/// Built in or published. Asked after the lock, in its own statement, so that it sees what the
/// previous holder committed.
async fn is_assignable(conn: &mut PgConnection, theme: Uuid) -> Result<bool, DependencyError> {
    let found = sqlx::query_scalar(
        "SELECT built_in OR EXISTS (SELECT 1 FROM theme_versions v \
         WHERE v.theme_id = t.id AND v.state = 'published') FROM themes t WHERE id = $1",
    )
    .bind(theme)
    .fetch_optional(conn)
    .await?;
    Ok(found.unwrap_or(false))
}

/// (id, name, built in, has a draft, has a published version).
pub(super) type ThemeRow = (Uuid, String, bool, bool, bool);

pub(super) fn theme_from_row(row: ThemeRow) -> Result<Theme, DependencyError> {
    let (id, name, built_in, draft, published) = row;
    let name = ThemeName::parse(&name).map_err(|_| DependencyError::Other)?;
    let state = match (built_in, draft, published) {
        (true, _, _) => ThemeState::BuiltIn,
        (false, true, true) => ThemeState::Changed,
        (false, false, true) => ThemeState::Published,
        (false, _, false) => ThemeState::Draft,
    };
    Ok(Theme { id, name, state })
}

pub(super) fn event(
    operation: AuditOperation,
    actor: &ActiveSession,
    rejection: Option<ThemeRejection>,
) -> AuditEvent {
    AuditEvent {
        operation,
        actor: AuditActor::Account(actor.account_id),
        target: None,
        outcome: match rejection {
            None => AuditOutcome::Success,
            Some(rejection) => AuditOutcome::Denied(AuditReason::Theme(rejection)),
        },
    }
}

impl PostgresStore {
    /// Themes, default and assignments as of one moment.
    pub async fn theme_overview(&self) -> Result<ThemeOverview, DependencyError> {
        let mut tx = self
            .pool
            .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .await?;
        let themes: Vec<ThemeRow> = sqlx::query_as(
            "SELECT id, name, built_in, \
             EXISTS (SELECT 1 FROM theme_versions v WHERE v.theme_id = t.id AND v.state = 'draft'), \
             EXISTS (SELECT 1 FROM theme_versions v \
             WHERE v.theme_id = t.id AND v.state = 'published') \
             FROM themes t ORDER BY built_in DESC, CASE WHEN built_in THEN id END, name",
        )
        .fetch_all(&mut *tx)
        .await?;
        let default_theme: Option<Uuid> = sqlx::query_scalar("SELECT theme_id FROM default_theme")
            .fetch_optional(&mut *tx)
            .await?;
        let applications: Vec<(Uuid, String, Option<Uuid>)> =
            sqlx::query_as("SELECT id, name, theme_id FROM applications ORDER BY name")
                .fetch_all(&mut *tx)
                .await?;
        tx.commit().await?;
        let themes = themes.into_iter().map(theme_from_row);
        let applications = applications
            .into_iter()
            .map(|(application_id, name, theme_id)| {
                let name = ApplicationName::parse(&name).map_err(|_| DependencyError::Other)?;
                Ok(ThemeAssignment {
                    application_id,
                    name,
                    theme_id,
                })
            });
        Ok(ThemeOverview {
            themes: themes.collect::<Result<_, DependencyError>>()?,
            default_theme: default_or_nostromo(default_theme),
            applications: applications.collect::<Result<_, DependencyError>>()?,
        })
    }

    /// Gives an application its own theme, or with `None` the default. `false` when it already
    /// had that choice, which is not audited.
    pub async fn set_application_theme(
        &self,
        actor: &ActiveSession,
        application: Uuid,
        theme: Option<Uuid>,
    ) -> Result<Result<bool, ThemeRejection>, DependencyError> {
        let mut tx = self.pool.begin().await?;
        let actor_refused = actor_refusal(&mut tx, actor).await?;
        let current: Option<Option<Uuid>> =
            sqlx::query_scalar("SELECT theme_id FROM applications WHERE id = $1 FOR UPDATE")
                .bind(application)
                .fetch_optional(&mut *tx)
                .await?;
        let theme_id = match theme {
            Some(theme) => lock_theme(&mut tx, theme).await?,
            None => None,
        };
        let unpublished = match theme_id {
            Some(theme) => !is_assignable(&mut tx, theme).await?,
            None => false,
        };
        let refused = if let Some(rejection) = actor_refused {
            Some(ThemeRejection::Account(rejection))
        } else if current.is_none() {
            Some(ThemeRejection::UnknownApplication)
        } else if theme.is_some() && theme_id.is_none() {
            Some(ThemeRejection::UnknownTheme)
        } else if unpublished {
            Some(ThemeRejection::NotPublished)
        } else {
            None
        };
        if refused.is_none() {
            if current == Some(theme) {
                return Ok(Ok(false));
            }
            sqlx::query("UPDATE applications SET theme_id = $2 WHERE id = $1")
                .bind(application)
                .bind(theme)
                .execute(&mut *tx)
                .await?;
        }
        let event = event(AuditOperation::ApplicationThemeChange, actor, refused);
        let application_id = current.map(|_| application);
        audit::record_for_theme(&mut tx, event, application_id, theme_id).await?;
        tx.commit().await?;
        Ok(refused.map_or(Ok(true), Err))
    }

    /// `false` when it already was the default, which is not audited. Without the row of the
    /// default there is nothing to lock, and that is an error.
    pub async fn set_default_theme(
        &self,
        actor: &ActiveSession,
        theme: Uuid,
    ) -> Result<Result<bool, ThemeRejection>, DependencyError> {
        let mut tx = self.pool.begin().await?;
        let actor_refused = actor_refusal(&mut tx, actor).await?;
        let current: Option<Uuid> =
            sqlx::query_scalar("SELECT theme_id FROM default_theme FOR UPDATE")
                .fetch_optional(&mut *tx)
                .await?;
        let Some(current) = current else {
            tracing::warn!(event = "default_theme_missing");
            return Err(DependencyError::Other);
        };
        let theme_id = lock_theme(&mut tx, theme).await?;
        let unpublished = theme_id.is_some() && !is_assignable(&mut tx, theme).await?;
        let refused = actor_refused
            .map(ThemeRejection::Account)
            .or_else(|| theme_id.is_none().then_some(ThemeRejection::UnknownTheme))
            .or_else(|| unpublished.then_some(ThemeRejection::NotPublished));
        if refused.is_none() {
            if current == theme {
                return Ok(Ok(false));
            }
            sqlx::query("UPDATE default_theme SET theme_id = $1")
                .bind(theme)
                .execute(&mut *tx)
                .await?;
        }
        let event = event(AuditOperation::DefaultThemeChange, actor, refused);
        audit::record_for_theme(&mut tx, event, None, theme_id).await?;
        tx.commit().await?;
        Ok(refused.map_or(Ok(true), Err))
    }
}
