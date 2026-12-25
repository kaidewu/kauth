use uuid::Uuid;

use super::account::actor_refusal;
use super::{DependencyError, PostgresStore, audit};
use crate::domain::{
    ActiveSession, Application, ApplicationName, ApplicationRejection, AuditActor, AuditEvent,
    AuditOperation, AuditOutcome, AuditReason, Callbacks, Group, GroupName,
};

type ChangeOutcome = Result<Result<bool, ApplicationRejection>, DependencyError>;

#[derive(Clone, Copy)]
enum AssignmentChange {
    Add,
    Remove,
}

impl AssignmentChange {
    fn operation(self) -> AuditOperation {
        match self {
            Self::Add => AuditOperation::ApplicationGroupAdd,
            Self::Remove => AuditOperation::ApplicationGroupRemove,
        }
    }

    fn statement(self) -> &'static str {
        match self {
            Self::Add => {
                "INSERT INTO application_groups (application_id, group_id) VALUES ($1, $2) \
                 ON CONFLICT DO NOTHING"
            }
            Self::Remove => {
                "DELETE FROM application_groups WHERE application_id = $1 AND group_id = $2"
            }
        }
    }
}

fn application_from_row(
    id: Uuid,
    name: &str,
    callbacks: &[String],
) -> Result<Application, DependencyError> {
    Ok(Application {
        id,
        name: ApplicationName::parse(name).map_err(|_| DependencyError::Other)?,
        callbacks: Callbacks::parse(callbacks).map_err(|_| DependencyError::Other)?,
    })
}

impl PostgresStore {
    pub async fn applications(&self) -> Result<Vec<Application>, DependencyError> {
        let rows: Vec<(Uuid, String, Vec<String>)> =
            sqlx::query_as("SELECT id, name, callbacks FROM applications ORDER BY name")
                .fetch_all(&self.pool)
                .await?;
        rows.into_iter()
            .map(|(id, name, callbacks)| application_from_row(id, &name, &callbacks))
            .collect()
    }

    pub async fn register_application(
        &self,
        actor: &ActiveSession,
        name: &ApplicationName,
        callbacks: &Callbacks,
        secret_hash: &[u8; 32],
    ) -> Result<Result<Application, ApplicationRejection>, DependencyError> {
        let mut tx = self.pool.begin().await?;
        let refused = actor_refusal(&mut tx, actor).await?;
        let (application_id, outcome) = if let Some(rejection) = refused {
            (None, Err(ApplicationRejection::Account(rejection)))
        } else {
            let created: Option<Uuid> = sqlx::query_scalar(
                "INSERT INTO applications (name, callbacks, secret_hash) VALUES ($1, $2, $3) \
                 ON CONFLICT (name) DO NOTHING RETURNING id",
            )
            .bind(name.as_str())
            .bind(callbacks.iter().collect::<Vec<_>>())
            .bind(secret_hash.as_slice())
            .fetch_optional(&mut *tx)
            .await?;
            match created {
                Some(id) => {
                    let application = Application {
                        id,
                        name: name.clone(),
                        callbacks: callbacks.clone(),
                    };
                    (Some(id), Ok(application))
                }
                None => {
                    let holder: Uuid =
                        sqlx::query_scalar("SELECT id FROM applications WHERE name = $1")
                            .bind(name.as_str())
                            .fetch_one(&mut *tx)
                            .await?;
                    (Some(holder), Err(ApplicationRejection::NameTaken))
                }
            }
        };
        let event = AuditEvent {
            operation: AuditOperation::ApplicationRegister,
            actor: AuditActor::Account(actor.account_id),
            target: None,
            outcome: match outcome {
                Ok(_) => AuditOutcome::Success,
                Err(rejection) => AuditOutcome::Denied(AuditReason::Application(rejection)),
            },
        };
        audit::record_for_application(&mut tx, event, application_id, None).await?;
        tx.commit().await?;
        Ok(outcome)
    }

    /// The groups allowed on the application, by name; `None` for an unknown application.
    pub async fn application_groups(
        &self,
        application: Uuid,
    ) -> Result<Option<Vec<Group>>, DependencyError> {
        let known: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM applications WHERE id = $1)")
                .bind(application)
                .fetch_one(&self.pool)
                .await?;
        if !known {
            return Ok(None);
        }
        let rows: Vec<(Uuid, String)> = sqlx::query_as(
            "SELECT g.id, g.name FROM application_groups a JOIN groups g ON g.id = a.group_id \
             WHERE a.application_id = $1 ORDER BY g.name",
        )
        .bind(application)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|(id, name)| {
                let name = GroupName::parse(&name).map_err(|_| DependencyError::Other)?;
                Ok(Group { id, name })
            })
            .collect::<Result<_, _>>()
            .map(Some)
    }

    /// Returns whether an assignment was added.
    pub async fn add_application_group(
        &self,
        actor: &ActiveSession,
        application: Uuid,
        group: Uuid,
    ) -> ChangeOutcome {
        self.change_assignment(AssignmentChange::Add, actor, application, group)
            .await
    }

    /// Returns whether an assignment was removed.
    pub async fn remove_application_group(
        &self,
        actor: &ActiveSession,
        application: Uuid,
        group: Uuid,
    ) -> ChangeOutcome {
        self.change_assignment(AssignmentChange::Remove, actor, application, group)
            .await
    }

    /// A change that touches no row is not audited.
    async fn change_assignment(
        &self,
        change: AssignmentChange,
        actor: &ActiveSession,
        application: Uuid,
        group: Uuid,
    ) -> ChangeOutcome {
        let mut tx = self.pool.begin().await?;
        let actor_refused = actor_refusal(&mut tx, actor).await?;
        // `FOR UPDATE` waits for decisions in flight, which a `DELETE` alone would not.
        let application_id: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM applications WHERE id = $1 FOR UPDATE")
                .bind(application)
                .fetch_optional(&mut *tx)
                .await?;
        let group_id: Option<Uuid> = sqlx::query_scalar("SELECT id FROM groups WHERE id = $1")
            .bind(group)
            .fetch_optional(&mut *tx)
            .await?;
        let refused = if let Some(rejection) = actor_refused {
            Some(ApplicationRejection::Account(rejection))
        } else if application_id.is_none() {
            Some(ApplicationRejection::UnknownApplication)
        } else if group_id.is_none() {
            Some(ApplicationRejection::UnknownGroup)
        } else {
            None
        };
        if refused.is_none() {
            let done = sqlx::query(change.statement())
                .bind(application)
                .bind(group)
                .execute(&mut *tx)
                .await?;
            if done.rows_affected() == 0 {
                return Ok(Ok(false));
            }
        }
        let event = AuditEvent {
            operation: change.operation(),
            actor: AuditActor::Account(actor.account_id),
            target: None,
            outcome: match refused {
                None => AuditOutcome::Success,
                Some(rejection) => AuditOutcome::Denied(AuditReason::Application(rejection)),
            },
        };
        audit::record_for_application(&mut tx, event, application_id, group_id).await?;
        tx.commit().await?;
        Ok(refused.map_or(Ok(true), Err))
    }
}
