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

#[derive(Debug, Serialize, Deserialize)]
pub struct AccountResponse {
    pub id: Uuid,
    pub username: String,
    pub status: AccountStatus,
    pub is_administrator: bool,
}

impl From<Account> for AccountResponse {
    fn from(account: Account) -> Self {
        Self {
            id: account.id,
            username: account.username.as_str().to_owned(),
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
}
