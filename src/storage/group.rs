use sqlx::PgConnection;
use uuid::Uuid;

use super::account::{
    AccountRow, GROUP_NAME_CLAIM_LOCK, actor_refusal, claim_names, lock_actor_and_target,
};
use super::audit::DeletedKind;
use super::{DependencyError, PostgresStore, audit, session};
use crate::domain::{
    Account, AccountRejection, ActiveSession, AuditActor, AuditEvent, AuditOperation, AuditOutcome,
    AuditReason, Group, GroupName, GroupRejection,
};

type ChangeOutcome = Result<Result<bool, GroupRejection>, DependencyError>;

#[derive(Clone, Copy)]
enum MemberChange {
    Add,
    Remove,
}

impl MemberChange {
    fn operation(self) -> AuditOperation {
        match self {
            Self::Add => AuditOperation::GroupMemberAdd,
            Self::Remove => AuditOperation::GroupMemberRemove,
        }
    }

    fn statement(self) -> &'static str {
        match self {
            Self::Add => {
                "INSERT INTO group_members (group_id, account_id) VALUES ($1, $2) \
                 ON CONFLICT DO NOTHING"
            }
            Self::Remove => "DELETE FROM group_members WHERE group_id = $1 AND account_id = $2",
        }
    }
}

async fn audit_group(
    conn: &mut PgConnection,
    operation: AuditOperation,
    actor: Uuid,
    target: Option<Uuid>,
    group_id: Option<Uuid>,
    rejection: Option<GroupRejection>,
) -> Result<(), DependencyError> {
    let outcome = match rejection {
        None => AuditOutcome::Success,
        Some(rejection) => AuditOutcome::Denied(AuditReason::Group(rejection)),
    };
    let event = AuditEvent {
        operation,
        actor: AuditActor::Account(actor),
        target,
        outcome,
    };
    audit::record_for_group(conn, event, group_id).await
}

/// Locks the group for a rename or a delete and returns its name; `None` for an unknown group.
async fn lock_group(
    conn: &mut PgConnection,
    group: Uuid,
) -> Result<Option<String>, DependencyError> {
    sqlx::query_scalar("SELECT name FROM groups WHERE id = $1 FOR UPDATE")
        .bind(group)
        .fetch_optional(conn)
        .await
        .map_err(Into::into)
}

fn to_group((id, name): (Uuid, String)) -> Result<Group, DependencyError> {
    let name = GroupName::parse(&name).map_err(|_| DependencyError::Other)?;
    Ok(Group { id, name })
}

impl PostgresStore {
    pub async fn groups(&self) -> Result<Vec<Group>, DependencyError> {
        let rows: Vec<(Uuid, String)> = sqlx::query_as("SELECT id, name FROM groups ORDER BY name")
            .fetch_all(&self.pool)
            .await?;
        rows.into_iter().map(to_group).collect()
    }

    /// `None` for an unknown account.
    pub async fn account_groups(
        &self,
        account: Uuid,
    ) -> Result<Option<Vec<Group>>, DependencyError> {
        let known: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM accounts WHERE id = $1)")
                .bind(account)
                .fetch_one(&self.pool)
                .await?;
        if !known {
            return Ok(None);
        }
        let rows: Vec<(Uuid, String)> = sqlx::query_as(
            "SELECT g.id, g.name FROM group_members m JOIN groups g ON g.id = m.group_id \
             WHERE m.account_id = $1 ORDER BY g.name",
        )
        .bind(account)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(to_group)
            .collect::<Result<_, _>>()
            .map(Some)
    }

    /// `None` for an unknown group.
    pub async fn group_members(
        &self,
        group: Uuid,
    ) -> Result<Option<Vec<Account>>, DependencyError> {
        let known: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM groups WHERE id = $1)")
            .bind(group)
            .fetch_one(&self.pool)
            .await?;
        if !known {
            return Ok(None);
        }
        let rows: Vec<AccountRow> = sqlx::query_as(
            "SELECT a.id, a.username, a.email, a.status, a.is_administrator \
             FROM group_members m JOIN accounts a ON a.id = m.account_id \
             WHERE m.group_id = $1 ORDER BY a.username",
        )
        .bind(group)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(Account::try_from)
            .collect::<Result<_, _>>()
            .map(Some)
    }

    pub async fn create_group(
        &self,
        actor: &ActiveSession,
        name: &GroupName,
    ) -> Result<Result<Group, GroupRejection>, DependencyError> {
        let mut tx = self.pool.begin().await?;
        claim_names(&mut tx, GROUP_NAME_CLAIM_LOCK).await?;
        let refused = actor_refusal(&mut tx, actor).await?;
        let (group_id, outcome) = if let Some(rejection) = refused {
            (None, Err(GroupRejection::Account(rejection)))
        } else {
            let created: Option<Uuid> = sqlx::query_scalar(
                "INSERT INTO groups (name) VALUES ($1) ON CONFLICT (name) DO NOTHING RETURNING id",
            )
            .bind(name.as_str())
            .fetch_optional(&mut *tx)
            .await?;
            match created {
                Some(id) => {
                    let group = Group {
                        id,
                        name: name.clone(),
                    };
                    (Some(id), Ok(group))
                }
                None => {
                    let holder: Uuid = sqlx::query_scalar("SELECT id FROM groups WHERE name = $1")
                        .bind(name.as_str())
                        .fetch_one(&mut *tx)
                        .await?;
                    (Some(holder), Err(GroupRejection::NameTaken))
                }
            }
        };
        let rejection = outcome.as_ref().err().copied();
        let operation = AuditOperation::GroupCreate;
        audit_group(
            &mut tx,
            operation,
            actor.account_id,
            None,
            group_id,
            rejection,
        )
        .await?;
        tx.commit().await?;
        Ok(outcome)
    }

    /// Returns the group and whether its name changed. Members and allowed applications refer to
    /// the id, so they are not touched.
    pub async fn rename_group(
        &self,
        actor: &ActiveSession,
        group: Uuid,
        name: &GroupName,
    ) -> Result<Result<(Group, bool), GroupRejection>, DependencyError> {
        let mut tx = self.pool.begin().await?;
        claim_names(&mut tx, GROUP_NAME_CLAIM_LOCK).await?;
        let refused = actor_refusal(&mut tx, actor).await?;
        let current = lock_group(&mut tx, group).await?;
        let renamed = Group {
            id: group,
            name: name.clone(),
        };
        let rejection = match (refused, &current) {
            (Some(rejection), _) => Some(GroupRejection::Account(rejection)),
            (None, None) => Some(GroupRejection::UnknownGroup),
            (None, Some(current)) if current == name.as_str() => return Ok(Ok((renamed, false))),
            (None, Some(_)) => {
                let taken: bool =
                    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM groups WHERE name = $1)")
                        .bind(name.as_str())
                        .fetch_one(&mut *tx)
                        .await?;
                if !taken {
                    sqlx::query("UPDATE groups SET name = $2 WHERE id = $1")
                        .bind(group)
                        .bind(name.as_str())
                        .execute(&mut *tx)
                        .await?;
                }
                taken.then_some(GroupRejection::NameTaken)
            }
        };
        let operation = AuditOperation::GroupRename;
        let group_id = current.map(|_| group);
        audit_group(
            &mut tx,
            operation,
            actor.account_id,
            None,
            group_id,
            rejection,
        )
        .await?;
        tx.commit().await?;
        Ok(rejection.map_or(Ok((renamed, true)), Err))
    }

    /// Removes the memberships and keeps the name for the security events. Refused while an
    /// application allows the group.
    pub async fn delete_group(
        &self,
        actor: &ActiveSession,
        group: Uuid,
    ) -> Result<Result<(), GroupRejection>, DependencyError> {
        let mut tx = self.pool.begin().await?;
        claim_names(&mut tx, GROUP_NAME_CLAIM_LOCK).await?;
        let refused = actor_refusal(&mut tx, actor).await?;
        let current = lock_group(&mut tx, group).await?;
        let rejection = match (refused, &current) {
            (Some(rejection), _) => Some(GroupRejection::Account(rejection)),
            (None, None) => Some(GroupRejection::UnknownGroup),
            (None, Some(name)) => {
                // Its own statement: the snapshot must follow the wait for the group lock.
                let in_use: bool = sqlx::query_scalar(
                    "SELECT EXISTS (SELECT 1 FROM application_groups WHERE group_id = $1)",
                )
                .bind(group)
                .fetch_one(&mut *tx)
                .await?;
                if !in_use {
                    sqlx::query("DELETE FROM group_members WHERE group_id = $1")
                        .bind(group)
                        .execute(&mut *tx)
                        .await?;
                    audit::keep_deleted_name(&mut tx, DeletedKind::Group, group, name).await?;
                    sqlx::query("DELETE FROM groups WHERE id = $1")
                        .bind(group)
                        .execute(&mut *tx)
                        .await?;
                }
                in_use.then_some(GroupRejection::InUse)
            }
        };
        let operation = AuditOperation::GroupDelete;
        let group_id = current.map(|_| group);
        audit_group(
            &mut tx,
            operation,
            actor.account_id,
            None,
            group_id,
            rejection,
        )
        .await?;
        tx.commit().await?;
        Ok(rejection.map_or(Ok(()), Err))
    }

    /// Returns whether a membership was added.
    pub async fn add_group_member(
        &self,
        actor: &ActiveSession,
        group: Uuid,
        account: Uuid,
    ) -> ChangeOutcome {
        self.change_member(MemberChange::Add, actor, group, account)
            .await
    }

    /// Returns whether a membership was removed.
    pub async fn remove_group_member(
        &self,
        actor: &ActiveSession,
        group: Uuid,
        account: Uuid,
    ) -> ChangeOutcome {
        self.change_member(MemberChange::Remove, actor, group, account)
            .await
    }

    /// A change that touches no row is not audited.
    async fn change_member(
        &self,
        change: MemberChange,
        actor: &ActiveSession,
        group: Uuid,
        account: Uuid,
    ) -> ChangeOutcome {
        let audit_actor = AuditActor::Account(actor.account_id);
        let mut tx = self.pool.begin().await?;
        // Accounts first: the membership's foreign key would otherwise lock one out of id order.
        let locked = lock_actor_and_target(&mut tx, audit_actor, Some(account), None).await?;
        // `KEY SHARE` waits for a rename or a delete, not for another member.
        let group_id: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM groups WHERE id = $1 FOR KEY SHARE")
                .bind(group)
                .fetch_optional(&mut *tx)
                .await?;
        let (target, refused) = match locked {
            Err(rejection) => (None, Some(GroupRejection::Account(rejection))),
            Ok(found) => {
                let target = found.map(|locked| locked.account.id);
                let refused = if !session::is_live(&mut tx, actor.id, actor.account_id).await? {
                    Some(GroupRejection::Account(AccountRejection::ActorSessionEnded))
                } else if target.is_none() {
                    Some(GroupRejection::Account(AccountRejection::UnknownAccount))
                } else if group_id.is_none() {
                    Some(GroupRejection::UnknownGroup)
                } else {
                    None
                };
                (target, refused)
            }
        };
        if refused.is_none() {
            let done = sqlx::query(change.statement())
                .bind(group)
                .bind(account)
                .execute(&mut *tx)
                .await?;
            if done.rows_affected() == 0 {
                return Ok(Ok(false));
            }
        }
        let operation = change.operation();
        audit_group(
            &mut tx,
            operation,
            actor.account_id,
            target,
            group_id,
            refused,
        )
        .await?;
        tx.commit().await?;
        Ok(refused.map_or(Ok(true), Err))
    }
}
