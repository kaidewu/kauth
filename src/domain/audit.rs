use std::time::Duration;

use url::form_urlencoded;
use uuid::Uuid;

use super::{
    AccessDenial, AccountRejection, ApplicationRejection, EnrollmentRejection, ExchangeRejection,
    GroupRejection, PasskeyRejection, RenewalRejection, SignInRejection, ThemeRejection,
};

/// How long a security event is kept after it happened.
pub const AUDIT_RETENTION: Duration = Duration::from_secs(365 * 24 * 60 * 60);

/// The one person, group or application a page is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditSubject {
    /// The account acted or was affected.
    Account(Uuid),
    Group(Uuid),
    Application(Uuid),
}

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
    GroupRename,
    GroupDelete,
    ApplicationEdit,
    ApplicationSecretRenew,
    ApplicationDelete,
    AccountReactivate,
    ApplicationThemeChange,
    DefaultThemeChange,
    ThemeCreate,
    ThemePublish,
    ThemeDelete,
    ThemeRename,
}

impl AuditOperation {
    pub const ALL: [Self; 37] = [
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
        Self::GroupRename,
        Self::GroupDelete,
        Self::ApplicationEdit,
        Self::ApplicationSecretRenew,
        Self::ApplicationDelete,
        Self::AccountReactivate,
        Self::ApplicationThemeChange,
        Self::DefaultThemeChange,
        Self::ThemeCreate,
        Self::ThemePublish,
        Self::ThemeDelete,
        Self::ThemeRename,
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
            Self::GroupRename => "group_rename",
            Self::GroupDelete => "group_delete",
            Self::ApplicationEdit => "application_edit",
            Self::ApplicationSecretRenew => "application_secret_renew",
            Self::ApplicationDelete => "application_delete",
            Self::AccountReactivate => "account_reactivate",
            Self::ApplicationThemeChange => "application_theme_change",
            Self::DefaultThemeChange => "default_theme_change",
            Self::ThemeCreate => "theme_create",
            Self::ThemePublish => "theme_publish",
            Self::ThemeDelete => "theme_delete",
            Self::ThemeRename => "theme_rename",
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
    Theme(ThemeRejection),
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
            Self::Theme(rejection) => rejection.as_str(),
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
    pub subject: Option<AuditSubject>,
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
                name @ ("account_id" | "group_id" | "application_id")
                    if parsed.subject.is_none() =>
                {
                    let id = Uuid::parse_str(&value).map_err(|_| AuditQueryError)?;
                    parsed.subject = Some(match name {
                        "account_id" => AuditSubject::Account(id),
                        "group_id" => AuditSubject::Group(id),
                        _ => AuditSubject::Application(id),
                    });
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
    /// `group_name` is then the name the group had when it was deleted.
    pub group_deleted: bool,
    pub application_id: Option<Uuid>,
    pub application_name: Option<String>,
    /// `application_name` is then the name the application had when it was deleted.
    pub application_deleted: bool,
    pub passkey_id: Option<Uuid>,
    pub session_id: Option<Uuid>,
    pub theme_id: Option<Uuid>,
    pub theme_name: Option<String>,
    /// `theme_name` is then the name the theme had when it was deleted.
    pub theme_deleted: bool,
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
                subject: None,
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

    #[test]
    fn a_query_takes_one_subject() {
        let id = Uuid::from_u128(7);
        let subjects = [
            ("account_id", AuditSubject::Account(id)),
            ("group_id", AuditSubject::Group(id)),
            ("application_id", AuditSubject::Application(id)),
        ];
        for (name, subject) in subjects {
            let alone = AuditQuery {
                subject: Some(subject),
                ..AuditQuery::default()
            };
            let query = format!("{name}={id}");
            assert_eq!(AuditQuery::parse(Some(&query)), Ok(alone));
            let all = AuditQuery {
                before: Some(9),
                operation: Some(AuditOperation::SignIn),
                subject: Some(subject),
            };
            for query in [
                format!("{name}={id}&operation=sign_in&before=9"),
                format!("before=9&operation=sign_in&{name}={id}"),
            ] {
                assert_eq!(AuditQuery::parse(Some(&query)), Ok(all));
            }
            let mut refused = vec![
                name.to_owned(),
                format!("{name}="),
                format!("{name}=test"),
                format!("{name}={id}0"),
            ];
            for (other, _) in subjects {
                refused.push(format!("{name}={id}&{other}={id}"));
            }
            for query in refused {
                let parsed = AuditQuery::parse(Some(&query));
                assert_eq!(parsed, Err(AuditQueryError), "{query}");
            }
        }
    }
}
