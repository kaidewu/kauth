use std::fmt;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

const MIN_LEN: usize = 3;
const MAX_LEN: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("invalid username")]
pub struct UsernameError;

#[derive(Clone, PartialEq, Eq)]
pub struct Username(String);

impl fmt::Debug for Username {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

impl Username {
    pub fn parse(raw: &str) -> Result<Self, UsernameError> {
        normalize_name(raw).map(Self).ok_or(UsernameError)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The naming rule of usernames and group names.
pub(super) fn normalize_name(raw: &str) -> Option<String> {
    let name = raw.trim().to_ascii_lowercase();
    let alphanumeric = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    let valid = (MIN_LEN..=MAX_LEN).contains(&name.len())
        && name.bytes().next().is_some_and(alphanumeric)
        && name
            .bytes()
            .all(|b| alphanumeric(b) || matches!(b, b'.' | b'_' | b'-'));
    valid.then_some(name)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountStatus {
    Pending,
    Active,
    Disabled,
}

impl AccountStatus {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "pending" => Some(Self::Pending),
            "active" => Some(Self::Active),
            "disabled" => Some(Self::Disabled),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub id: Uuid,
    pub username: Username,
    pub status: AccountStatus,
    pub is_administrator: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountRejection {
    UsernameTaken,
    UnknownAccount,
    NotPending,
    SelfDisable,
    ActorNotAdministrator,
    SessionNotActive,
    ActorSessionEnded,
    SelfRecovery,
    NotActive,
}

impl AccountRejection {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UsernameTaken => "username_taken",
            Self::UnknownAccount => "unknown_account",
            Self::NotPending => "not_pending",
            Self::SelfDisable => "self_disable",
            Self::ActorNotAdministrator => "actor_not_administrator",
            Self::SessionNotActive => "session_not_active",
            Self::ActorSessionEnded => "session_ended",
            Self::SelfRecovery => "self_recovery",
            Self::NotActive => "not_active",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_and_accepts_the_pattern() {
        let name = Username::parse("  Test-Admin.1_x \n").unwrap();
        assert_eq!(name.as_str(), "test-admin.1_x");
        assert!(Username::parse("abc").is_ok());
        assert!(Username::parse(&"a".repeat(64)).is_ok());
    }

    #[test]
    fn rejects_everything_else() {
        let long = "a".repeat(65);
        for raw in ["", "ab", ".abc", "-abc", "_abc", "a b c", "abç", &long] {
            assert!(Username::parse(raw).is_err(), "{raw}");
        }
    }
}
