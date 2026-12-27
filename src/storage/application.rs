use sqlx::PgConnection;
use uuid::Uuid;

use super::account::{APPLICATION_NAME_CLAIM_LOCK, actor_refusal, claim_names};
use super::audit::DeletedKind;
use super::{DependencyError, PostgresStore, audit};
use crate::domain::{
    ActiveSession, Application, ApplicationName, ApplicationRejection, AuditActor, AuditEvent,
    AuditOperation, AuditOutcome, AuditReason, Callbacks, Group, GroupName, SignOutAddresses,
};

type ChangeOutcome = Result<Result<bool, ApplicationRejection>, DependencyError>;

/// The application after an edit, and what the edit changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditedApplication {
    pub application: Application,
    pub name_changed: bool,
    pub callbacks_changed: bool,
    pub sign_out_addresses_changed: bool,
}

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
    sign_out_addresses: &[String],
) -> Result<Application, DependencyError> {
    Ok(Application {
        id,
        name: ApplicationName::parse(name).map_err(|_| DependencyError::Other)?,
        callbacks: Callbacks::parse(callbacks).map_err(|_| DependencyError::Other)?,
        sign_out_addresses: SignOutAddresses::parse(sign_out_addresses)
            .map_err(|_| DependencyError::Other)?,
    })
}

/// Locks the application row. Exchanges and renewals that hold it finish first.
async fn lock_application(
    conn: &mut PgConnection,
    application: Uuid,
) -> Result<Option<Application>, DependencyError> {
    let row: Option<(String, Vec<String>, Vec<String>)> = sqlx::query_as(
        "SELECT name, callbacks, sign_out_addresses FROM applications WHERE id = $1 FOR UPDATE",
    )
    .bind(application)
    .fetch_optional(conn)
    .await?;
    row.map(|(name, callbacks, sign_out)| {
        application_from_row(application, &name, &callbacks, &sign_out)
    })
    .transpose()
}

impl PostgresStore {
    pub async fn applications(&self) -> Result<Vec<Application>, DependencyError> {
        let rows: Vec<(Uuid, String, Vec<String>, Vec<String>)> = sqlx::query_as(
            "SELECT id, name, callbacks, sign_out_addresses FROM applications ORDER BY name",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|(id, name, callbacks, sign_out)| {
                application_from_row(id, &name, &callbacks, &sign_out)
            })
            .collect()
    }

    pub async fn register_application(
        &self,
        actor: &ActiveSession,
        name: &ApplicationName,
        callbacks: &Callbacks,
        sign_out_addresses: &SignOutAddresses,
        secret_hash: &[u8; 32],
    ) -> Result<Result<Application, ApplicationRejection>, DependencyError> {
        let mut tx = self.pool.begin().await?;
        claim_names(&mut tx, APPLICATION_NAME_CLAIM_LOCK).await?;
        let refused = actor_refusal(&mut tx, actor).await?;
        let (application_id, outcome) = if let Some(rejection) = refused {
            (None, Err(ApplicationRejection::Account(rejection)))
        } else {
            let created: Option<Uuid> = sqlx::query_scalar(
                "INSERT INTO applications (name, callbacks, secret_hash, sign_out_addresses) \
                 VALUES ($1, $2, $3, $4) ON CONFLICT (name) DO NOTHING RETURNING id",
            )
            .bind(name.as_str())
            .bind(callbacks.iter().collect::<Vec<_>>())
            .bind(secret_hash.as_slice())
            .bind(sign_out_addresses.iter().collect::<Vec<_>>())
            .fetch_optional(&mut *tx)
            .await?;
            match created {
                Some(id) => {
                    let application = Application {
                        id,
                        name: name.clone(),
                        callbacks: callbacks.clone(),
                        sign_out_addresses: sign_out_addresses.clone(),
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

    /// Replaces the name and both address lists. An edit that changes nothing is not audited.
    pub async fn edit_application(
        &self,
        actor: &ActiveSession,
        application: Uuid,
        name: &ApplicationName,
        callbacks: &Callbacks,
        sign_out_addresses: &SignOutAddresses,
    ) -> Result<Result<EditedApplication, ApplicationRejection>, DependencyError> {
        let mut tx = self.pool.begin().await?;
        claim_names(&mut tx, APPLICATION_NAME_CLAIM_LOCK).await?;
        let refused = actor_refusal(&mut tx, actor).await?;
        let current = lock_application(&mut tx, application).await?;
        let mut edited = EditedApplication {
            application: Application {
                id: application,
                name: name.clone(),
                callbacks: callbacks.clone(),
                sign_out_addresses: sign_out_addresses.clone(),
            },
            name_changed: false,
            callbacks_changed: false,
            sign_out_addresses_changed: false,
        };
        let rejection = match (refused, &current) {
            (Some(rejection), _) => Some(ApplicationRejection::Account(rejection)),
            (None, None) => Some(ApplicationRejection::UnknownApplication),
            (None, Some(current)) => {
                edited.name_changed = current.name != *name;
                edited.callbacks_changed = current.callbacks != *callbacks;
                edited.sign_out_addresses_changed =
                    current.sign_out_addresses != *sign_out_addresses;
                if !edited.name_changed
                    && !edited.callbacks_changed
                    && !edited.sign_out_addresses_changed
                {
                    return Ok(Ok(edited));
                }
                let taken: bool = sqlx::query_scalar(
                    "SELECT EXISTS (SELECT 1 FROM applications WHERE name = $1 AND id <> $2)",
                )
                .bind(name.as_str())
                .bind(application)
                .fetch_one(&mut *tx)
                .await?;
                if !taken {
                    sqlx::query(
                        "UPDATE applications SET name = $2, callbacks = $3, \
                         sign_out_addresses = $4 WHERE id = $1",
                    )
                    .bind(application)
                    .bind(name.as_str())
                    .bind(callbacks.iter().collect::<Vec<_>>())
                    .bind(sign_out_addresses.iter().collect::<Vec<_>>())
                    .execute(&mut *tx)
                    .await?;
                }
                taken.then_some(ApplicationRejection::NameTaken)
            }
        };
        let event = AuditEvent {
            operation: AuditOperation::ApplicationEdit,
            actor: AuditActor::Account(actor.account_id),
            target: None,
            outcome: match rejection {
                None => AuditOutcome::Success,
                Some(rejection) => AuditOutcome::Denied(AuditReason::Application(rejection)),
            },
        };
        let application_id = current.map(|current| current.id);
        audit::record_for_application(&mut tx, event, application_id, None).await?;
        tx.commit().await?;
        Ok(rejection.map_or(Ok(edited), Err))
    }

    /// Deletes the application with its allowed groups, codes and refresh tokens.
    pub async fn delete_application(
        &self,
        actor: &ActiveSession,
        application: Uuid,
    ) -> Result<Result<(), ApplicationRejection>, DependencyError> {
        let mut tx = self.pool.begin().await?;
        claim_names(&mut tx, APPLICATION_NAME_CLAIM_LOCK).await?;
        let refused = actor_refusal(&mut tx, actor).await?;
        let current = lock_application(&mut tx, application).await?;
        let rejection = match (refused, &current) {
            (Some(rejection), _) => Some(ApplicationRejection::Account(rejection)),
            (None, None) => Some(ApplicationRejection::UnknownApplication),
            (None, Some(current)) => {
                // Each its own statement: the snapshot must follow the wait for the lock.
                for statement in [
                    "DELETE FROM application_groups WHERE application_id = $1",
                    "DELETE FROM authorization_codes WHERE application_id = $1",
                    "DELETE FROM refresh_tokens WHERE application_id = $1",
                ] {
                    sqlx::query(statement)
                        .bind(application)
                        .execute(&mut *tx)
                        .await?;
                }
                let name = current.name.as_str();
                audit::keep_deleted_name(&mut tx, DeletedKind::Application, application, name)
                    .await?;
                sqlx::query("DELETE FROM applications WHERE id = $1")
                    .bind(application)
                    .execute(&mut *tx)
                    .await?;
                None
            }
        };
        let event = AuditEvent {
            operation: AuditOperation::ApplicationDelete,
            actor: AuditActor::Account(actor.account_id),
            target: None,
            outcome: match rejection {
                None => AuditOutcome::Success,
                Some(rejection) => AuditOutcome::Denied(AuditReason::Application(rejection)),
            },
        };
        let application_id = current.map(|current| current.id);
        audit::record_for_application(&mut tx, event, application_id, None).await?;
        tx.commit().await?;
        Ok(rejection.map_or(Ok(()), Err))
    }

    /// The old secret stops working at the commit. Codes and refresh tokens stay.
    pub async fn renew_application_secret(
        &self,
        actor: &ActiveSession,
        application: Uuid,
        secret_hash: &[u8; 32],
    ) -> Result<Result<Application, ApplicationRejection>, DependencyError> {
        let mut tx = self.pool.begin().await?;
        let refused = actor_refusal(&mut tx, actor).await?;
        let current = lock_application(&mut tx, application).await?;
        let application_id = current.as_ref().map(|current| current.id);
        let outcome = match (refused, current) {
            (Some(rejection), _) => Err(ApplicationRejection::Account(rejection)),
            (None, None) => Err(ApplicationRejection::UnknownApplication),
            (None, Some(current)) => {
                sqlx::query("UPDATE applications SET secret_hash = $2 WHERE id = $1")
                    .bind(application)
                    .bind(secret_hash.as_slice())
                    .execute(&mut *tx)
                    .await?;
                Ok(current)
            }
        };
        let event = AuditEvent {
            operation: AuditOperation::ApplicationSecretRenew,
            actor: AuditActor::Account(actor.account_id),
            target: None,
            outcome: match &outcome {
                Ok(_) => AuditOutcome::Success,
                Err(rejection) => AuditOutcome::Denied(AuditReason::Application(*rejection)),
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

    /// The applications that allow the group, by name; `None` for an unknown group.
    pub async fn group_applications(
        &self,
        group: Uuid,
    ) -> Result<Option<Vec<Application>>, DependencyError> {
        let known: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM groups WHERE id = $1)")
            .bind(group)
            .fetch_one(&self.pool)
            .await?;
        if !known {
            return Ok(None);
        }
        let rows: Vec<(Uuid, String, Vec<String>, Vec<String>)> = sqlx::query_as(
            "SELECT p.id, p.name, p.callbacks, p.sign_out_addresses FROM application_groups a \
             JOIN applications p ON p.id = a.application_id \
             WHERE a.group_id = $1 ORDER BY p.name",
        )
        .bind(group)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|(id, name, callbacks, sign_out)| {
                application_from_row(id, &name, &callbacks, &sign_out)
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
        // `KEY SHARE` waits for a rename or a delete of the group.
        let group_id: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM groups WHERE id = $1 FOR KEY SHARE")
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
