use uuid::Uuid;

use super::Username;

pub const SESSION_IDLE_SECS: u32 = 60 * 60;
pub const SESSION_ABSOLUTE_SECS: u32 = 12 * 60 * 60;

/// A live session as listed to an administrator. `id` is a reference, not a credential.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRecord {
    pub id: Uuid,
    pub client: Option<String>,
    pub signed_in_at: String,
    pub last_used_at: String,
}

/// Built only by the storage session check.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ActiveSession {
    pub id: Uuid,
    pub account_id: Uuid,
    pub username: Username,
    pub is_administrator: bool,
}

impl ActiveSession {
    pub(crate) fn new(
        id: Uuid,
        account_id: Uuid,
        username: Username,
        is_administrator: bool,
    ) -> Self {
        Self {
            id,
            account_id,
            username,
            is_administrator,
        }
    }
}
