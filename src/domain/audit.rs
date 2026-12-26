use url::form_urlencoded;
use uuid::Uuid;

use super::{
    AccessDenial, AccountRejection, ApplicationRejection, EnrollmentRejection, ExchangeRejection,
    GroupRejection, PasskeyRejection, RenewalRejection, SignInRejection,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditOperation {
    AdministratorBootstrap,
    EnrollmentCodeIssue,
    EnrollmentCodeVerify,
    EnrollmentComplete,
    SignIn,
    SessionEnd,
    AccountCreate,
    AccountRename,
    AccountDisable,
    PasskeyAdd,
    PasskeyRemove,
    SessionRevoke,
    AccountRecover,
    GroupCreate,
    GroupMemberAdd,
    GroupMemberRemove,
    ApplicationRegister,
    ApplicationGroupAdd,
    ApplicationGroupRemove,
    ApplicationAccess,
    TokenExchange,
    AdministratorGrant,
    AdministratorRevoke,
    AccountEmailChange,
    TokenRenewal,
}

impl AuditOperation {
    pub const ALL: [Self; 25] = [
        Self::AdministratorBootstrap,
        Self::EnrollmentCodeIssue,
        Self::EnrollmentCodeVerify,
        Self::EnrollmentComplete,
        Self::SignIn,
        Self::SessionEnd,
        Self::AccountCreate,
        Self::AccountRename,
        Self::AccountDisable,
        Self::PasskeyAdd,
        Self::PasskeyRemove,
        Self::SessionRevoke,
        Self::AccountRecover,
        Self::GroupCreate,
        Self::GroupMemberAdd,
        Self::GroupMemberRemove,
        Self::ApplicationRegister,
        Self::ApplicationGroupAdd,
        Self::ApplicationGroupRemove,
        Self::ApplicationAccess,
        Self::TokenExchange,
        Self::AdministratorGrant,
        Self::AdministratorRevoke,
        Self::AccountEmailChange,
        Self::TokenRenewal,
    ];

    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|operation| operation.as_str() == raw)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::AdministratorBootstrap => "administrator_bootstrap",
            Self::EnrollmentCodeIssue => "enrollment_code_issue",
            Self::EnrollmentCodeVerify => "enrollment_code_verify",
            Self::EnrollmentComplete => "enrollment_complete",
            Self::SignIn => "sign_in",
            Self::SessionEnd => "session_end",
            Self::AccountCreate => "account_create",
            Self::AccountRename => "account_rename",
            Self::AccountDisable => "account_disable",
            Self::PasskeyAdd => "passkey_add",
            Self::PasskeyRemove => "passkey_remove",
            Self::SessionRevoke => "session_revoke",
            Self::AccountRecover => "account_recover",
            Self::GroupCreate => "group_create",
            Self::GroupMemberAdd => "group_member_add",
            Self::GroupMemberRemove => "group_member_remove",
            Self::ApplicationRegister => "application_register",
            Self::ApplicationGroupAdd => "application_group_add",
            Self::ApplicationGroupRemove => "application_group_remove",
            Self::ApplicationAccess => "application_access",
            Self::TokenExchange => "token_exchange",
            Self::AdministratorGrant => "administrator_grant",
            Self::AdministratorRevoke => "administrator_revoke",
            Self::AccountEmailChange => "account_email_change",
            Self::TokenRenewal => "token_renewal",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditActor {
    Operator,
    Unauthenticated,
    Account(Uuid),
}

impl AuditActor {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Operator => "operator",
            Self::Unauthenticated => "unauthenticated",
            Self::Account(_) => "account",
        }
    }

    pub fn account_id(self) -> Option<Uuid> {
        match self {
            Self::Account(id) => Some(id),
            Self::Operator | Self::Unauthenticated => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditReason {
    AlreadyInitialized,
    NotInitialized,
    Enrollment(EnrollmentRejection),
    SignIn(SignInRejection),
    Account(AccountRejection),
    Passkey(PasskeyRejection),
    Group(GroupRejection),
    Application(ApplicationRejection),
    Access(AccessDenial),
    Exchange(ExchangeRejection),
    Renewal(RenewalRejection),
}

impl AuditReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AlreadyInitialized => "already_initialized",
            Self::NotInitialized => "not_initialized",
            Self::Enrollment(rejection) => rejection.as_str(),
            Self::SignIn(rejection) => rejection.as_str(),
            Self::Account(rejection) => rejection.as_str(),
            Self::Passkey(rejection) => rejection.as_str(),
            Self::Group(rejection) => rejection.as_str(),
            Self::Application(rejection) => rejection.as_str(),
            Self::Access(denial) => denial.as_str(),
            Self::Exchange(rejection) => rejection.as_str(),
            Self::Renewal(rejection) => rejection.as_str(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditOutcome {
    Success,
    Denied(AuditReason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuditEvent {
    pub operation: AuditOperation,
    pub actor: AuditActor,
    pub target: Option<Uuid>,
    pub outcome: AuditOutcome,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("invalid audit query")]
pub struct AuditQueryError;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AuditQuery {
    /// Only events with a smaller id.
    pub before: Option<i64>,
    pub operation: Option<AuditOperation>,
}

impl AuditQuery {
    pub fn parse(query: Option<&str>) -> Result<Self, AuditQueryError> {
        let mut parsed = Self::default();
        for (name, value) in form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
            match name.as_ref() {
                "before" if parsed.before.is_none() => {
                    let digits = value.bytes().all(|byte| byte.is_ascii_digit());
                    let id = value.parse().ok().filter(|id| digits && *id >= 1);
                    parsed.before = Some(id.ok_or(AuditQueryError)?);
                }
                "operation" if parsed.operation.is_none() => {
                    let operation = AuditOperation::parse(&value);
                    parsed.operation = Some(operation.ok_or(AuditQueryError)?);
                }
                _ => return Err(AuditQueryError),
            }
        }
        Ok(parsed)
    }
}

/// A stored event with the current names of what it refers to.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct AuditRecord {
    pub id: i64,
    pub occurred_at: String,
    pub operation: String,
    pub outcome: String,
    pub reason: Option<String>,
    pub actor_kind: String,
    pub actor_id: Option<Uuid>,
    pub actor_username: Option<String>,
    pub target_account_id: Option<Uuid>,
    pub target_username: Option<String>,
    pub group_id: Option<Uuid>,
    pub group_name: Option<String>,
    pub application_id: Option<Uuid>,
    pub application_name: Option<String>,
    pub passkey_id: Option<Uuid>,
    pub session_id: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditPage {
    pub events: Vec<AuditRecord>,
    /// The `before` of the next page; `None` on the last one.
    pub next_before: Option<i64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_query_takes_each_filter_once() {
        for empty in [None, Some("")] {
            assert_eq!(AuditQuery::parse(empty), Ok(AuditQuery::default()));
        }
        for operation in AuditOperation::ALL {
            let query = format!("before=1&operation={}", operation.as_str());
            let expected = AuditQuery {
                before: Some(1),
                operation: Some(operation),
            };
            assert_eq!(AuditQuery::parse(Some(&query)), Ok(expected));
        }
        for refused in [
            "user=x",
            "before",
            "before=",
            "before=0",
            "before=-1",
            "before=%2B5",
            "before=1.5",
            "before=9223372036854775808",
            "before=1&before=2",
            "operation=",
            "operation=unknown",
            "operation=SIGN_IN",
            "operation=sign_in&operation=sign_in",
        ] {
            assert_eq!(AuditQuery::parse(Some(refused)), Err(AuditQueryError));
        }
    }
}
