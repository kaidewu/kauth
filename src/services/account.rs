use uuid::Uuid;

use crate::domain::{
    Account, AccountRejection, ActiveSession, Email, EnrollmentCode, Group, SessionRecord, Username,
};
use crate::storage::{Dependencies, DependencyError, SharedDependencies};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AccountError {
    #[error("rejected: {}", .0.as_str())]
    Rejected(AccountRejection),
    #[error("unavailable: {0}")]
    Unavailable(DependencyError),
}

pub struct AccountService {
    dependencies: SharedDependencies,
}

impl AccountService {
    pub fn new(dependencies: SharedDependencies) -> Self {
        Self { dependencies }
    }

    pub async fn list(&self) -> Result<Vec<Account>, AccountError> {
        self.dependencies()?
            .postgres
            .accounts()
            .await
            .map_err(unavailable("postgres"))
    }

    pub async fn create(
        &self,
        actor: Uuid,
        username: &Username,
    ) -> Result<(Account, EnrollmentCode), AccountError> {
        let (account, code) = self
            .dependencies()?
            .postgres
            .create_account(actor, username)
            .await
            .map_err(unavailable("postgres"))?
            .map_err(|rejection| denied(rejection, actor, None))?;
        tracing::info!(event = "account_created", actor_id = %actor, account_id = %account.id);
        issued(actor, account.id);
        Ok((account, code))
    }

    pub async fn reissue(
        &self,
        actor: &ActiveSession,
        target: Uuid,
    ) -> Result<(Account, EnrollmentCode), AccountError> {
        let (account, code) = self
            .dependencies()?
            .postgres
            .reissue_activation_code(actor, target)
            .await
            .map_err(unavailable("postgres"))?
            .map_err(|rejection| denied(rejection, actor.account_id, Some(target)))?;
        issued(actor.account_id, account.id);
        Ok((account, code))
    }

    pub async fn rename(
        &self,
        actor: Uuid,
        target: Uuid,
        username: &Username,
    ) -> Result<Account, AccountError> {
        let account = self
            .dependencies()?
            .postgres
            .rename_account(actor, target, username)
            .await
            .map_err(unavailable("postgres"))?
            .map_err(|rejection| denied(rejection, actor, Some(target)))?;
        tracing::info!(event = "account_renamed", actor_id = %actor, account_id = %account.id);
        Ok(account)
    }

    /// `None` removes it.
    pub async fn set_email(
        &self,
        actor: &ActiveSession,
        target: Uuid,
        email: Option<&Email>,
    ) -> Result<Account, AccountError> {
        let account = self
            .dependencies()?
            .postgres
            .set_account_email(actor, target, email)
            .await
            .map_err(unavailable("postgres"))?
            .map_err(|rejection| denied(rejection, actor.account_id, Some(target)))?;
        tracing::info!(
            event = "account_email_set",
            actor_id = %actor.account_id,
            account_id = %account.id,
            present = email.is_some()
        );
        Ok(account)
    }

    pub async fn disable(&self, actor: Uuid, target: Uuid) -> Result<Account, AccountError> {
        let account = self
            .dependencies()?
            .postgres
            .disable_account(actor, target)
            .await
            .map_err(unavailable("postgres"))?
            .map_err(|rejection| denied(rejection, actor, Some(target)))?;
        tracing::info!(event = "account_disabled", actor_id = %actor, account_id = %account.id);
        Ok(account)
    }

    pub async fn set_administrator(
        &self,
        actor: &ActiveSession,
        target: Uuid,
        administrator: bool,
    ) -> Result<Account, AccountError> {
        let account = self
            .dependencies()?
            .postgres
            .set_administrator(actor, target, administrator)
            .await
            .map_err(unavailable("postgres"))?
            .map_err(|rejection| denied(rejection, actor.account_id, Some(target)))?;
        tracing::info!(
            event = "administrator_role_set",
            actor_id = %actor.account_id,
            account_id = %account.id,
            administrator
        );
        Ok(account)
    }

    pub async fn reactivate(
        &self,
        actor: &ActiveSession,
        target: Uuid,
    ) -> Result<Account, AccountError> {
        let account = self
            .dependencies()?
            .postgres
            .reactivate_account(actor, target)
            .await
            .map_err(unavailable("postgres"))?
            .map_err(|rejection| denied(rejection, actor.account_id, Some(target)))?;
        // The role returns without a grant event, so the line says it.
        tracing::info!(
            event = "account_reactivated",
            actor_id = %actor.account_id,
            account_id = %account.id,
            status = ?account.status,
            administrator = account.is_administrator
        );
        Ok(account)
    }

    pub async fn groups(&self, actor: Uuid, target: Uuid) -> Result<Vec<Group>, AccountError> {
        self.dependencies()?
            .postgres
            .account_groups(target)
            .await
            .map_err(unavailable("postgres"))?
            .ok_or_else(|| denied(AccountRejection::UnknownAccount, actor, Some(target)))
    }

    pub async fn sessions(
        &self,
        actor: Uuid,
        target: Uuid,
    ) -> Result<Vec<SessionRecord>, AccountError> {
        self.dependencies()?
            .postgres
            .account_sessions(target)
            .await
            .map_err(unavailable("postgres"))?
            .ok_or_else(|| denied(AccountRejection::UnknownAccount, actor, Some(target)))
    }

    pub async fn revoke_session(
        &self,
        actor: &ActiveSession,
        target: Uuid,
        session_id: Uuid,
    ) -> Result<(), AccountError> {
        self.dependencies()?
            .postgres
            .revoke_session(actor, target, session_id)
            .await
            .map_err(unavailable("postgres"))?
            .map_err(|rejection| denied(rejection, actor.account_id, Some(target)))?;
        tracing::info!(
            event = "session_revoked",
            actor_id = %actor.account_id,
            account_id = %target,
            session_id = %session_id
        );
        Ok(())
    }

    pub async fn recover(
        &self,
        actor: &ActiveSession,
        target: Uuid,
    ) -> Result<(Account, EnrollmentCode), AccountError> {
        let (account, code) = self
            .dependencies()?
            .postgres
            .recover_account(actor, target)
            .await
            .map_err(unavailable("postgres"))?
            .map_err(|rejection| denied(rejection, actor.account_id, Some(target)))?;
        tracing::info!(event = "account_recovered", actor_id = %actor.account_id, account_id = %account.id);
        issued(actor.account_id, account.id);
        Ok((account, code))
    }

    fn dependencies(&self) -> Result<&Dependencies, AccountError> {
        self.dependencies
            .get()
            .ok_or_else(|| unavailable("startup")(DependencyError::Other))
    }
}

fn issued(actor: Uuid, account_id: Uuid) {
    tracing::info!(event = "activation_code_issued", actor_id = %actor, account_id = %account_id);
}

fn denied(rejection: AccountRejection, actor: Uuid, account_id: Option<Uuid>) -> AccountError {
    tracing::info!(
        event = "account_request_denied",
        reason = rejection.as_str(),
        actor_id = %actor,
        account_id = account_id.map(tracing::field::display)
    );
    AccountError::Rejected(rejection)
}

fn unavailable(dependency: &'static str) -> impl Fn(DependencyError) -> AccountError {
    move |error| {
        tracing::warn!(
            event = "account_unavailable",
            dependency,
            kind = error.as_str()
        );
        AccountError::Unavailable(error)
    }
}
