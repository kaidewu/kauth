use uuid::Uuid;

use crate::domain::{
    ActiveSession, Application, ApplicationName, ApplicationRejection, BrowserToken, Callbacks,
    Group, SignOutAddresses, TokenPurpose,
};
use crate::storage::{Dependencies, DependencyError, SharedDependencies};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ApplicationError {
    #[error("rejected: {}", .0.as_str())]
    Rejected(ApplicationRejection),
    #[error("unavailable: {0}")]
    Unavailable(DependencyError),
    #[error("internal")]
    Internal,
}

pub struct ApplicationService {
    dependencies: SharedDependencies,
}

impl ApplicationService {
    pub fn new(dependencies: SharedDependencies) -> Self {
        Self { dependencies }
    }

    pub async fn list(&self) -> Result<Vec<Application>, ApplicationError> {
        self.dependencies()?
            .postgres
            .applications()
            .await
            .map_err(unavailable("postgres"))
    }

    /// The secret is returned here only; storage gets its hash.
    pub async fn register(
        &self,
        actor: &ActiveSession,
        name: &ApplicationName,
        callbacks: &Callbacks,
        sign_out_addresses: &SignOutAddresses,
    ) -> Result<(Application, BrowserToken), ApplicationError> {
        let dependencies = self.dependencies()?;
        let (secret, hash) = client_secret()?;
        let application = dependencies
            .postgres
            .register_application(actor, name, callbacks, sign_out_addresses, &hash)
            .await
            .map_err(unavailable("postgres"))?
            .map_err(|rejection| denied(rejection, actor.account_id, None, None))?;
        tracing::info!(
            event = "application_registered",
            actor_id = %actor.account_id,
            application_id = %application.id
        );
        Ok((application, secret))
    }

    pub async fn edit(
        &self,
        actor: &ActiveSession,
        application: Uuid,
        name: &ApplicationName,
        callbacks: &Callbacks,
        sign_out_addresses: &SignOutAddresses,
    ) -> Result<Application, ApplicationError> {
        let edited = self
            .dependencies()?
            .postgres
            .edit_application(actor, application, name, callbacks, sign_out_addresses)
            .await
            .map_err(unavailable("postgres"))?
            .map_err(|r| denied(r, actor.account_id, Some(application), None))?;
        if edited.name_changed || edited.callbacks_changed || edited.sign_out_addresses_changed {
            tracing::info!(
                event = "application_edited",
                actor_id = %actor.account_id,
                application_id = %application,
                name_changed = edited.name_changed,
                callbacks_changed = edited.callbacks_changed,
                sign_out_addresses_changed = edited.sign_out_addresses_changed
            );
        }
        Ok(edited.application)
    }

    /// The new secret is returned here only; storage gets its hash.
    pub async fn renew_secret(
        &self,
        actor: &ActiveSession,
        application: Uuid,
    ) -> Result<(Application, BrowserToken), ApplicationError> {
        let dependencies = self.dependencies()?;
        let (secret, hash) = client_secret()?;
        let renewed = dependencies
            .postgres
            .renew_application_secret(actor, application, &hash)
            .await
            .map_err(unavailable("postgres"))?
            .map_err(|r| denied(r, actor.account_id, Some(application), None))?;
        tracing::info!(
            event = "application_secret_renewed",
            actor_id = %actor.account_id,
            application_id = %application
        );
        Ok((renewed, secret))
    }

    pub async fn delete(
        &self,
        actor: &ActiveSession,
        application: Uuid,
    ) -> Result<(), ApplicationError> {
        self.dependencies()?
            .postgres
            .delete_application(actor, application)
            .await
            .map_err(unavailable("postgres"))?
            .map_err(|r| denied(r, actor.account_id, Some(application), None))?;
        tracing::info!(
            event = "application_deleted",
            actor_id = %actor.account_id,
            application_id = %application
        );
        Ok(())
    }

    pub async fn groups(
        &self,
        actor: Uuid,
        application: Uuid,
    ) -> Result<Vec<Group>, ApplicationError> {
        self.dependencies()?
            .postgres
            .application_groups(application)
            .await
            .map_err(unavailable("postgres"))?
            .ok_or_else(|| {
                let rejection = ApplicationRejection::UnknownApplication;
                denied(rejection, actor, Some(application), None)
            })
    }

    pub async fn add_group(
        &self,
        actor: &ActiveSession,
        application: Uuid,
        group: Uuid,
    ) -> Result<(), ApplicationError> {
        let added = self
            .dependencies()?
            .postgres
            .add_application_group(actor, application, group)
            .await
            .map_err(unavailable("postgres"))?
            .map_err(|r| denied(r, actor.account_id, Some(application), Some(group)))?;
        if added {
            tracing::info!(
                event = "application_group_added",
                actor_id = %actor.account_id,
                application_id = %application,
                group_id = %group
            );
        }
        Ok(())
    }

    pub async fn remove_group(
        &self,
        actor: &ActiveSession,
        application: Uuid,
        group: Uuid,
    ) -> Result<(), ApplicationError> {
        let removed = self
            .dependencies()?
            .postgres
            .remove_application_group(actor, application, group)
            .await
            .map_err(unavailable("postgres"))?
            .map_err(|r| denied(r, actor.account_id, Some(application), Some(group)))?;
        if removed {
            tracing::info!(
                event = "application_group_removed",
                actor_id = %actor.account_id,
                application_id = %application,
                group_id = %group
            );
        }
        Ok(())
    }

    fn dependencies(&self) -> Result<&Dependencies, ApplicationError> {
        self.dependencies
            .get()
            .ok_or_else(|| unavailable("startup")(DependencyError::Other))
    }
}

/// A new client secret and the hash that is stored.
fn client_secret() -> Result<(BrowserToken, [u8; 32]), ApplicationError> {
    let secret = BrowserToken::generate().map_err(|_| {
        tracing::error!(event = "application_secret_failed");
        ApplicationError::Internal
    })?;
    let hash = secret.hash(TokenPurpose::ClientSecret);
    Ok((secret, hash))
}

fn denied(
    rejection: ApplicationRejection,
    actor: Uuid,
    application_id: Option<Uuid>,
    group_id: Option<Uuid>,
) -> ApplicationError {
    tracing::info!(
        event = "application_request_denied",
        reason = rejection.as_str(),
        actor_id = %actor,
        application_id = application_id.map(tracing::field::display),
        group_id = group_id.map(tracing::field::display)
    );
    ApplicationError::Rejected(rejection)
}

fn unavailable(dependency: &'static str) -> impl Fn(DependencyError) -> ApplicationError {
    move |error| {
        tracing::warn!(
            event = "application_unavailable",
            dependency,
            kind = error.as_str()
        );
        ApplicationError::Unavailable(error)
    }
}
