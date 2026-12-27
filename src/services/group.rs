use uuid::Uuid;

use crate::domain::{Account, ActiveSession, Application, Group, GroupName, GroupRejection};
use crate::storage::{Dependencies, DependencyError, SharedDependencies};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum GroupError {
    #[error("rejected: {}", .0.as_str())]
    Rejected(GroupRejection),
    #[error("unavailable: {0}")]
    Unavailable(DependencyError),
}

pub struct GroupService {
    dependencies: SharedDependencies,
}

impl GroupService {
    pub fn new(dependencies: SharedDependencies) -> Self {
        Self { dependencies }
    }

    pub async fn list(&self) -> Result<Vec<Group>, GroupError> {
        self.dependencies()?
            .postgres
            .groups()
            .await
            .map_err(unavailable("postgres"))
    }

    pub async fn members(&self, actor: Uuid, group: Uuid) -> Result<Vec<Account>, GroupError> {
        self.dependencies()?
            .postgres
            .group_members(group)
            .await
            .map_err(unavailable("postgres"))?
            .ok_or_else(|| denied(GroupRejection::UnknownGroup, actor, Some(group), None))
    }

    pub async fn create(
        &self,
        actor: &ActiveSession,
        name: &GroupName,
    ) -> Result<Group, GroupError> {
        let group = self
            .dependencies()?
            .postgres
            .create_group(actor, name)
            .await
            .map_err(unavailable("postgres"))?
            .map_err(|rejection| denied(rejection, actor.account_id, None, None))?;
        tracing::info!(event = "group_created", actor_id = %actor.account_id, group_id = %group.id);
        Ok(group)
    }

    pub async fn rename(
        &self,
        actor: &ActiveSession,
        group: Uuid,
        name: &GroupName,
    ) -> Result<Group, GroupError> {
        let (renamed, changed) = self
            .dependencies()?
            .postgres
            .rename_group(actor, group, name)
            .await
            .map_err(unavailable("postgres"))?
            .map_err(|r| denied(r, actor.account_id, Some(group), None))?;
        if changed {
            tracing::info!(event = "group_renamed", actor_id = %actor.account_id, group_id = %group);
        }
        Ok(renamed)
    }

    pub async fn delete(&self, actor: &ActiveSession, group: Uuid) -> Result<(), GroupError> {
        self.dependencies()?
            .postgres
            .delete_group(actor, group)
            .await
            .map_err(unavailable("postgres"))?
            .map_err(|r| denied(r, actor.account_id, Some(group), None))?;
        tracing::info!(event = "group_deleted", actor_id = %actor.account_id, group_id = %group);
        Ok(())
    }

    pub async fn applications(
        &self,
        actor: Uuid,
        group: Uuid,
    ) -> Result<Vec<Application>, GroupError> {
        self.dependencies()?
            .postgres
            .group_applications(group)
            .await
            .map_err(unavailable("postgres"))?
            .ok_or_else(|| denied(GroupRejection::UnknownGroup, actor, Some(group), None))
    }

    pub async fn add_member(
        &self,
        actor: &ActiveSession,
        group: Uuid,
        account: Uuid,
    ) -> Result<(), GroupError> {
        let added = self
            .dependencies()?
            .postgres
            .add_group_member(actor, group, account)
            .await
            .map_err(unavailable("postgres"))?
            .map_err(|r| denied(r, actor.account_id, Some(group), Some(account)))?;
        if added {
            tracing::info!(
                event = "group_member_added",
                actor_id = %actor.account_id,
                group_id = %group,
                account_id = %account
            );
        }
        Ok(())
    }

    pub async fn remove_member(
        &self,
        actor: &ActiveSession,
        group: Uuid,
        account: Uuid,
    ) -> Result<(), GroupError> {
        let removed = self
            .dependencies()?
            .postgres
            .remove_group_member(actor, group, account)
            .await
            .map_err(unavailable("postgres"))?
            .map_err(|r| denied(r, actor.account_id, Some(group), Some(account)))?;
        if removed {
            tracing::info!(
                event = "group_member_removed",
                actor_id = %actor.account_id,
                group_id = %group,
                account_id = %account
            );
        }
        Ok(())
    }

    fn dependencies(&self) -> Result<&Dependencies, GroupError> {
        self.dependencies
            .get()
            .ok_or_else(|| unavailable("startup")(DependencyError::Other))
    }
}

fn denied(
    rejection: GroupRejection,
    actor: Uuid,
    group_id: Option<Uuid>,
    account_id: Option<Uuid>,
) -> GroupError {
    tracing::info!(
        event = "group_request_denied",
        reason = rejection.as_str(),
        actor_id = %actor,
        group_id = group_id.map(tracing::field::display),
        account_id = account_id.map(tracing::field::display)
    );
    GroupError::Rejected(rejection)
}

fn unavailable(dependency: &'static str) -> impl Fn(DependencyError) -> GroupError {
    move |error| {
        tracing::warn!(
            event = "group_unavailable",
            dependency,
            kind = error.as_str()
        );
        GroupError::Unavailable(error)
    }
}
