use std::fmt;

use uuid::Uuid;

use super::AccountRejection;
use super::account::normalize_name;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("invalid group name")]
pub struct GroupNameError;

#[derive(Clone, PartialEq, Eq)]
pub struct GroupName(String);

impl fmt::Debug for GroupName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

impl GroupName {
    pub fn parse(raw: &str) -> Result<Self, GroupNameError> {
        normalize_name(raw).map(Self).ok_or(GroupNameError)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub id: Uuid,
    pub name: GroupName,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupRejection {
    NameTaken,
    UnknownGroup,
    /// An application allows the group, so it cannot be deleted.
    InUse,
    Account(AccountRejection),
}

impl GroupRejection {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NameTaken => "group_name_taken",
            Self::UnknownGroup => "unknown_group",
            Self::InUse => "group_in_use",
            Self::Account(rejection) => rejection.as_str(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_the_username_rule() {
        let name = GroupName::parse("  Test-Group.1_x \n").unwrap();
        assert_eq!(name.as_str(), "test-group.1_x");
        assert_eq!(format!("{name:?}"), "[redacted]");
        for raw in ["", "ab", "-abc", "a b c", "abç", &"a".repeat(65)] {
            assert!(GroupName::parse(raw).is_err(), "{raw}");
        }
    }
}
