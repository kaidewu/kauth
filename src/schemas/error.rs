use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    NotFound,
    MethodNotAllowed,
    InvalidRequest,
    EnrollmentRejected,
    SignInRejected,
    Unauthenticated,
    Forbidden,
    UsernameTaken,
    EmailTaken,
    AccountNotPending,
    CannotDisableSelf,
    AccountNotRecoverable,
    AccountNotActive,
    CannotRemoveOwnRole,
    InitialAdministratorProtected,
    PasskeyRejected,
    LastPasskey,
    GroupNameTaken,
    GroupInUse,
    ApplicationNameTaken,
    Unavailable,
    Internal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorResponse {
    pub error: ErrorCode,
}
