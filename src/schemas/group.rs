use std::fmt;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::AccountResponse;
use crate::domain::Group;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateGroupRequest {
    pub name: String,
}

impl fmt::Debug for CreateGroupRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CreateGroupRequest([redacted])")
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenameGroupRequest {
    pub name: String,
}

impl fmt::Debug for RenameGroupRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RenameGroupRequest([redacted])")
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct GroupResponse {
    pub id: Uuid,
    pub name: String,
}

impl From<Group> for GroupResponse {
    fn from(group: Group) -> Self {
        Self {
            id: group.id,
            name: group.name.as_str().to_owned(),
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct GroupListResponse {
    pub groups: Vec<GroupResponse>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct GroupMemberListResponse {
    pub members: Vec<AccountResponse>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_is_redacted() {
        let request: CreateGroupRequest = serde_json::from_str(r#"{"name":"canary"}"#).unwrap();
        assert!(!format!("{request:?}").contains("canary"));
        let request: RenameGroupRequest = serde_json::from_str(r#"{"name":"canary"}"#).unwrap();
        assert!(!format!("{request:?}").contains("canary"));
    }
}
