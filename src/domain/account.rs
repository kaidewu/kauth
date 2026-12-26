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

const EMAIL_MAX_LEN: usize = 254;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("invalid email")]
pub struct EmailError;

#[derive(Clone, PartialEq, Eq)]
pub struct Email(String);

impl fmt::Debug for Email {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

impl Email {
    /// ASCII only: Unicode case rules differ between Rust and PostgreSQL.
    pub fn parse(raw: &str) -> Result<Self, EmailError> {
        let email = raw.trim().to_ascii_lowercase();
        let alphanumeric = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
        let atom = |atom: &str| {
            !atom.is_empty()
                && atom
                    .bytes()
                    .all(|b| alphanumeric(b) || b"!#$%&'*+/=?^_`{|}~-".contains(&b))
        };
        let label = |label: &str| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.bytes().all(|b| alphanumeric(b) || b == b'-')
        };
        let valid = email.len() <= EMAIL_MAX_LEN
            && email.split_once('@').is_some_and(|(local, domain)| {
                local.len() <= 64
                    && local.split('.').all(atom)
                    && domain.contains('.')
                    && domain.split('.').all(label)
            });
        valid.then_some(Self(email)).ok_or(EmailError)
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
    pub email: Option<Email>,
    pub status: AccountStatus,
    pub is_administrator: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountRejection {
    UsernameTaken,
    EmailTaken,
    UnknownAccount,
    NotPending,
    SelfDisable,
    ActorNotAdministrator,
    SessionNotActive,
    ActorSessionEnded,
    SelfRecovery,
    NotActive,
    SelfRevoke,
    InitialAdministrator,
}

impl AccountRejection {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UsernameTaken => "username_taken",
            Self::EmailTaken => "email_taken",
            Self::UnknownAccount => "unknown_account",
            Self::NotPending => "not_pending",
            Self::SelfDisable => "self_disable",
            Self::ActorNotAdministrator => "actor_not_administrator",
            Self::SessionNotActive => "session_not_active",
            Self::ActorSessionEnded => "session_ended",
            Self::SelfRecovery => "self_recovery",
            Self::NotActive => "not_active",
            Self::SelfRevoke => "self_revoke",
            Self::InitialAdministrator => "initial_administrator",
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

    /// A local part of 64 bytes and a domain that ends in a label of `last` bytes.
    fn long_address(last: usize) -> String {
        let (a, b, c) = ("b".repeat(63), "c".repeat(63), "d".repeat(last));
        format!("{}@{a}.{b}.{c}", "a".repeat(64))
    }

    #[test]
    fn an_email_is_trimmed_lowercased_and_redacted() {
        let email = Email::parse("  Test.User+x@Example.COM \n").unwrap();
        assert_eq!(email.as_str(), "test.user+x@example.com");
        assert_eq!(format!("{email:?}"), "[redacted]");
        assert_eq!(long_address(61).len(), 254);
        for raw in [
            "!#$%&'*+/=?^_`{|}~-@example.test",
            "a@xn--mnchen-3ya.example",
            &long_address(61),
        ] {
            assert!(Email::parse(raw).is_ok(), "{raw}");
        }
    }

    #[test]
    fn every_other_email_is_refused() {
        let local = format!("{}@example.com", "a".repeat(65));
        let label = format!("a@{}.com", "b".repeat(64));
        for raw in [
            "",
            "a",
            "a@",
            "@example.com",
            "a@b",
            "a@@example.com",
            "a@b@example.com",
            "a b@example.com",
            "a@exa mple.com",
            ".a@example.com",
            "a.@example.com",
            "a..b@example.com",
            "\"a\"@example.com",
            "a@[127.0.0.1]",
            "a@-b.com",
            "a@b-.com",
            "a@b..com",
            "a@example.com.",
            "a@ex_ample.com",
            "é@example.com",
            "a@exämple.com",
            "\u{212a}@example.com",
            &local,
            &label,
            &long_address(62),
        ] {
            assert_eq!(Email::parse(raw), Err(EmailError), "{raw}");
        }
    }

    #[test]
    fn rejects_everything_else() {
        let long = "a".repeat(65);
        for raw in ["", "ab", ".abc", "-abc", "_abc", "a b c", "abç", &long] {
            assert!(Username::parse(raw).is_err(), "{raw}");
        }
    }
}
