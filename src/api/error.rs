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
    #[error("theme_name_taken")]
    ThemeNameTaken,
    #[error("theme_limit_reached")]
    ThemeLimitReached,
    #[error("theme_built_in")]
    ThemeBuiltIn,
    #[error("theme_not_published")]
    ThemeNotPublished,
    #[error("theme_changed")]
    ThemeChanged,
    #[error("theme_in_use")]
    ThemeInUse,
    #[error("theme_too_large")]
    ThemeTooLarge,
    #[error("file_too_large")]
    FileTooLarge,
    #[error("theme_faulty")]
    ThemeFaulty,
    #[error("theme_too_many_files")]
    ThemeTooManyFiles,
    #[error("file_name_refused")]
    FileNameRefused,
    #[error("file_type_refused")]
    FileTypeRefused,
    #[error("file_content_refused")]
    FileContentRefused,
    #[error("theme_json_malformed")]
    ThemeJsonMalformed,
    #[error("theme_json_refused")]
    ThemeJsonRefused,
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
            Self::ThemeNameTaken => (StatusCode::CONFLICT, ErrorCode::ThemeNameTaken),
            Self::ThemeLimitReached => (StatusCode::CONFLICT, ErrorCode::ThemeLimitReached),
            Self::ThemeBuiltIn => (StatusCode::CONFLICT, ErrorCode::ThemeBuiltIn),
            Self::ThemeNotPublished => (StatusCode::CONFLICT, ErrorCode::ThemeNotPublished),
            Self::ThemeChanged => (StatusCode::CONFLICT, ErrorCode::ThemeChanged),
            Self::ThemeInUse => (StatusCode::CONFLICT, ErrorCode::ThemeInUse),
            Self::ThemeTooLarge => (StatusCode::PAYLOAD_TOO_LARGE, ErrorCode::ThemeTooLarge),
            Self::FileTooLarge => (StatusCode::PAYLOAD_TOO_LARGE, ErrorCode::FileTooLarge),
            Self::ThemeFaulty => (StatusCode::UNPROCESSABLE_ENTITY, ErrorCode::ThemeFaulty),
            Self::ThemeTooManyFiles => {
                (StatusCode::PAYLOAD_TOO_LARGE, ErrorCode::ThemeTooManyFiles)
            }
            Self::FileNameRefused => (StatusCode::UNPROCESSABLE_ENTITY, ErrorCode::FileNameRefused),
            Self::FileTypeRefused => (StatusCode::UNPROCESSABLE_ENTITY, ErrorCode::FileTypeRefused),
            Self::FileContentRefused => (
                StatusCode::UNPROCESSABLE_ENTITY,
                ErrorCode::FileContentRefused,
            ),
            Self::ThemeJsonMalformed => (
                StatusCode::UNPROCESSABLE_ENTITY,
                ErrorCode::ThemeJsonMalformed,
            ),
            Self::ThemeJsonRefused => (
                StatusCode::UNPROCESSABLE_ENTITY,
                ErrorCode::ThemeJsonRefused,
            ),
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
