use uuid::Uuid;

use crate::domain::{
    AccessDenial, AuthorizationDecision, AuthorizationError, AuthorizationQuery,
    AuthorizationRefusal, AuthorizationRequest, BrowserToken, CallbackResponse, PublicOrigin,
    ThemeRef, TokenPurpose, UntrustedRequest, callback_url,
};
use crate::storage::{Dependencies, DependencyError, SharedDependencies};

/// What the browser gets.
pub enum AuthorizationAnswer {
    /// To the registered callback, with a code or an error.
    Redirect(String),
    SignInPage {
        theme: ThemeRef,
    },
    DeniedPage {
        theme: ThemeRef,
    },
    InvalidRequestPage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AuthorizationFailure {
    #[error("unavailable: {0}")]
    Unavailable(DependencyError),
    #[error("internal")]
    Internal,
}

pub struct AuthorizationService {
    dependencies: SharedDependencies,
    origin: PublicOrigin,
}

impl AuthorizationService {
    pub fn new(dependencies: SharedDependencies, origin: PublicOrigin) -> Self {
        Self {
            dependencies,
            origin,
        }
    }

    /// The request is checked before the session is looked at.
    pub async fn authorize(
        &self,
        query: &str,
        session: Option<&BrowserToken>,
    ) -> Result<AuthorizationAnswer, AuthorizationFailure> {
        let query = match AuthorizationQuery::parse(query) {
            Ok(query) => query,
            Err(reason) => return Ok(untrusted(reason)),
        };
        let deps = self.dependencies()?;
        let entry = deps
            .postgres
            .application_entry(query.client_id())
            .await
            .map_err(unavailable("postgres"))?;
        let Some(entry) = entry else {
            return Ok(untrusted(UntrustedRequest::UnknownClient));
        };
        match query.validate(&entry.callbacks) {
            Ok(request) => self.decide(deps, &request, entry.theme, session).await,
            Err(AuthorizationRefusal::Untrusted(reason)) => Ok(untrusted(reason)),
            Err(AuthorizationRefusal::Error {
                application_id,
                callback,
                error,
                state,
            }) => {
                refused(application_id, error);
                self.redirect(&callback, CallbackResponse::Error(error), state.as_deref())
            }
        }
    }

    async fn decide(
        &self,
        deps: &Dependencies,
        request: &AuthorizationRequest,
        theme: ThemeRef,
        session: Option<&BrowserToken>,
    ) -> Result<AuthorizationAnswer, AuthorizationFailure> {
        let application_id = request.application_id;
        let code = BrowserToken::generate().map_err(|_| internal())?;
        let decision = match session {
            None => AuthorizationDecision::SignInRequired,
            Some(token) => deps
                .postgres
                .authorize(
                    &token.hash(TokenPurpose::Session),
                    request,
                    &code.hash(TokenPurpose::AuthorizationCode),
                )
                .await
                .map_err(unavailable("postgres"))?,
        };
        let answer_error = |error| {
            self.redirect(
                &request.callback,
                CallbackResponse::Error(error),
                Some(&request.state),
            )
        };
        match decision {
            AuthorizationDecision::Granted => {
                tracing::info!(event = "authorization_granted", application_id = %application_id);
                self.redirect(
                    &request.callback,
                    CallbackResponse::Code(&code.expose()),
                    Some(&request.state),
                )
            }
            AuthorizationDecision::SignInRequired if request.prompt_none => {
                refused(application_id, AuthorizationError::LoginRequired);
                answer_error(AuthorizationError::LoginRequired)
            }
            AuthorizationDecision::SignInRequired => Ok(AuthorizationAnswer::SignInPage { theme }),
            // Deleted since its callbacks were read: never redirect to them.
            AuthorizationDecision::Denied {
                denial: AccessDenial::UnknownApplication,
                ..
            } => Ok(untrusted(UntrustedRequest::UnknownClient)),
            AuthorizationDecision::Denied { account_id, denial } => {
                tracing::info!(
                    event = "authorization_denied",
                    reason = denial.as_str(),
                    account_id = %account_id,
                    application_id = %application_id
                );
                if request.prompt_none {
                    answer_error(AuthorizationError::AccessDenied)
                } else {
                    Ok(AuthorizationAnswer::DeniedPage { theme })
                }
            }
        }
    }

    fn redirect(
        &self,
        callback: &str,
        response: CallbackResponse<'_>,
        state: Option<&str>,
    ) -> Result<AuthorizationAnswer, AuthorizationFailure> {
        callback_url(callback, response, state, self.origin.issuer())
            .map(AuthorizationAnswer::Redirect)
            .map_err(|_| internal())
    }

    fn dependencies(&self) -> Result<&Dependencies, AuthorizationFailure> {
        self.dependencies
            .get()
            .ok_or_else(|| unavailable("startup")(DependencyError::Other))
    }
}

fn untrusted(reason: UntrustedRequest) -> AuthorizationAnswer {
    tracing::info!(event = "authorization_untrusted", reason = reason.as_str());
    AuthorizationAnswer::InvalidRequestPage
}

fn refused(application_id: Uuid, error: AuthorizationError) {
    tracing::info!(
        event = "authorization_refused",
        error = error.as_str(),
        application_id = %application_id
    );
}

fn unavailable(dependency: &'static str) -> impl Fn(DependencyError) -> AuthorizationFailure {
    move |error| {
        tracing::warn!(
            event = "authorization_unavailable",
            dependency,
            kind = error.as_str()
        );
        AuthorizationFailure::Unavailable(error)
    }
}

fn internal() -> AuthorizationFailure {
    tracing::error!(event = "authorization_failed");
    AuthorizationFailure::Internal
}
