use uuid::Uuid;

use super::SignInRejection;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{}", self.as_str())]
pub enum PasskeyRejection {
    Verification(SignInRejection),
    SessionEnded,
    PurposeMismatch,
    UnknownPasskey,
    LastPasskey,
    VerifiedByTarget,
    RegistrationInvalid,
    CredentialInUse,
}

impl PasskeyRejection {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Verification(rejection) => rejection.as_str(),
            Self::SessionEnded => "session_ended",
            Self::PurposeMismatch => "purpose_mismatch",
            Self::UnknownPasskey => "unknown_passkey",
            Self::LastPasskey => "last_passkey",
            Self::VerifiedByTarget => "verified_by_target",
            Self::RegistrationInvalid => "registration_invalid",
            Self::CredentialInUse => "credential_in_use",
        }
    }
}

/// What the owner may see of a passkey. Times are UTC RFC 3339.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasskeyRecord {
    pub id: Uuid,
    pub created_at: String,
    pub last_used_at: Option<String>,
}
