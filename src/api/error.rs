use axum::Json;
use axum::http::{HeaderValue, StatusCode, header::CACHE_CONTROL};
use axum::response::{IntoResponse, Response};

use crate::schemas::{ErrorCode, ErrorResponse};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ApiError {
    #[error("not_found")]
    NotFound,
    #[error("method_not_allowed")]
    MethodNotAllowed,
    #[error("invalid_request")]
    InvalidRequest,
    #[error("enrollment_rejected")]
    EnrollmentRejected,
    #[error("sign_in_rejected")]
    SignInRejected,
    #[error("unauthenticated")]
    Unauthenticated,
    #[error("forbidden")]
    Forbidden,
    #[error("username_taken")]
    UsernameTaken,
    #[error("email_taken")]
    EmailTaken,
    #[error("account_not_pending")]
    AccountNotPending,
    #[error("cannot_disable_self")]
    CannotDisableSelf,
    #[error("account_not_recoverable")]
    AccountNotRecoverable,
    #[error("account_not_active")]
    AccountNotActive,
    #[error("cannot_remove_own_role")]
    CannotRemoveOwnRole,
    #[error("initial_administrator_protected")]
    InitialAdministratorProtected,
    #[error("passkey_rejected")]
    PasskeyRejected,
    #[error("last_passkey")]
    LastPasskey,
    #[error("group_name_taken")]
    GroupNameTaken,
    #[error("group_in_use")]
    GroupInUse,
    #[error("application_name_taken")]
    ApplicationNameTaken,
    #[error("unavailable")]
    Unavailable,
    #[error("internal")]
    Internal,
}

impl ApiError {
    fn parts(self) -> (StatusCode, ErrorCode) {
        match self {
            Self::NotFound => (StatusCode::NOT_FOUND, ErrorCode::NotFound),
            Self::MethodNotAllowed => (StatusCode::METHOD_NOT_ALLOWED, ErrorCode::MethodNotAllowed),
            Self::InvalidRequest => (StatusCode::BAD_REQUEST, ErrorCode::InvalidRequest),
            Self::EnrollmentRejected => (StatusCode::FORBIDDEN, ErrorCode::EnrollmentRejected),
            Self::SignInRejected => (StatusCode::FORBIDDEN, ErrorCode::SignInRejected),
            Self::Unauthenticated => (StatusCode::UNAUTHORIZED, ErrorCode::Unauthenticated),
            Self::Forbidden => (StatusCode::FORBIDDEN, ErrorCode::Forbidden),
            Self::UsernameTaken => (StatusCode::CONFLICT, ErrorCode::UsernameTaken),
            Self::EmailTaken => (StatusCode::CONFLICT, ErrorCode::EmailTaken),
            Self::AccountNotPending => (StatusCode::CONFLICT, ErrorCode::AccountNotPending),
            Self::CannotDisableSelf => (StatusCode::CONFLICT, ErrorCode::CannotDisableSelf),
            Self::AccountNotRecoverable => (StatusCode::CONFLICT, ErrorCode::AccountNotRecoverable),
            Self::AccountNotActive => (StatusCode::CONFLICT, ErrorCode::AccountNotActive),
            Self::CannotRemoveOwnRole => (StatusCode::CONFLICT, ErrorCode::CannotRemoveOwnRole),
            Self::InitialAdministratorProtected => (
                StatusCode::CONFLICT,
                ErrorCode::InitialAdministratorProtected,
            ),
            Self::PasskeyRejected => (StatusCode::FORBIDDEN, ErrorCode::PasskeyRejected),
            Self::LastPasskey => (StatusCode::CONFLICT, ErrorCode::LastPasskey),
            Self::GroupNameTaken => (StatusCode::CONFLICT, ErrorCode::GroupNameTaken),
            Self::GroupInUse => (StatusCode::CONFLICT, ErrorCode::GroupInUse),
            Self::ApplicationNameTaken => (StatusCode::CONFLICT, ErrorCode::ApplicationNameTaken),
            Self::Unavailable => (StatusCode::SERVICE_UNAVAILABLE, ErrorCode::Unavailable),
            Self::Internal => (StatusCode::INTERNAL_SERVER_ERROR, ErrorCode::Internal),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, error) = self.parts();
        let mut response = (status, Json(ErrorResponse { error })).into_response();
        response
            .headers_mut()
            .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
        response
    }
}
