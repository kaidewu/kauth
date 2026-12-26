use std::fmt;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::domain::enrollment::CODE_LIFETIME_MS;
use crate::domain::{Account, AccountStatus, EnrollmentCode, SessionRecord};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateAccountRequest {
    pub username: String,
}

impl fmt::Debug for CreateAccountRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CreateAccountRequest([redacted])")
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenameAccountRequest {
    pub username: String,
}

impl fmt::Debug for RenameAccountRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RenameAccountRequest([redacted])")
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetEmailRequest {
    pub email: String,
}

impl fmt::Debug for SetEmailRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SetEmailRequest([redacted])")
    }
}

#[derive(Serialize, Deserialize)]
pub struct AccountResponse {
    pub id: Uuid,
    pub username: String,
    pub email: Option<String>,
    pub status: AccountStatus,
    pub is_administrator: bool,
}

/// The list, activation and member answers nest this one.
impl fmt::Debug for AccountResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AccountResponse")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl From<Account> for AccountResponse {
    fn from(account: Account) -> Self {
        Self {
            id: account.id,
            username: account.username.as_str().to_owned(),
            email: account.email.map(|email| email.as_str().to_owned()),
            status: account.status,
            is_administrator: account.is_administrator,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct AccountListResponse {
    pub accounts: Vec<AccountResponse>,
}

#[derive(Serialize, Deserialize)]
pub struct ActivationCodeResponse {
    pub code: String,
    pub expires_in_seconds: u32,
}

impl fmt::Debug for ActivationCodeResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ActivationCodeResponse([redacted])")
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct AccountActivationResponse {
    pub account: AccountResponse,
    pub activation: ActivationCodeResponse,
}

impl From<(Account, EnrollmentCode)> for AccountActivationResponse {
    fn from((account, code): (Account, EnrollmentCode)) -> Self {
        Self {
            account: account.into(),
            activation: ActivationCodeResponse {
                code: code.expose(),
                expires_in_seconds: (CODE_LIFETIME_MS / 1000) as u32,
            },
        }
    }
}

/// `id` is a reference to the session, never a credential.
#[derive(Debug, Serialize, Deserialize)]
pub struct AccountSessionResponse {
    pub id: Uuid,
    pub client: String,
    pub signed_in_at: String,
    pub last_used_at: String,
    pub current: bool,
}

impl AccountSessionResponse {
    pub fn new(record: SessionRecord, current_session: Uuid) -> Self {
        Self {
            current: record.id == current_session,
            id: record.id,
            client: record
                .client
                .unwrap_or_else(|| "Unknown browser".to_owned()),
            signed_in_at: record.signed_in_at,
            last_used_at: record.last_used_at,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct AccountSessionListResponse {
    pub sessions: Vec<AccountSessionResponse>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_is_redacted() {
        let request: CreateAccountRequest =
            serde_json::from_str(r#"{"username":"canary"}"#).unwrap();
        let rename: RenameAccountRequest =
            serde_json::from_str(r#"{"username":"canary"}"#).unwrap();
        assert!(!format!("{rename:?}").contains("canary"));
        let response: AccountActivationResponse = serde_json::from_str(
            r#"{"account":{"id":"00000000-0000-0000-0000-000000000002","username":"test-member",
                "status":"pending","is_administrator":false},
                "activation":{"code":"canary","expires_in_seconds":600}}"#,
        )
        .unwrap();
        assert!(!format!("{request:?}").contains("canary"));
        assert!(!format!("{response:?}").contains("canary"));
    }

    #[test]
    fn no_debug_output_holds_an_email() {
        let email = "canary@example.com";
        let request: SetEmailRequest =
            serde_json::from_str(r#"{"email":"canary@example.com"}"#).unwrap();
        let account = || -> AccountResponse {
            serde_json::from_value(serde_json::json!({
                "id": "00000000-0000-0000-0000-000000000002", "username": "test-member",
                "email": email, "status": "pending", "is_administrator": false
            }))
            .unwrap()
        };
        assert_eq!(account().email.as_deref(), Some(email));
        let list = AccountListResponse {
            accounts: vec![account()],
        };
        let activation = AccountActivationResponse {
            account: account(),
            activation: ActivationCodeResponse {
                code: String::new(),
                expires_in_seconds: 600,
            },
        };
        let members = crate::schemas::GroupMemberListResponse {
            members: vec![account()],
        };
        for text in [
            format!("{request:?}"),
            format!("{:?}", account()),
            format!("{list:?}"),
            format!("{activation:?}"),
            format!("{members:?}"),
        ] {
            assert!(!text.contains("canary"), "{text}");
        }
    }
}
