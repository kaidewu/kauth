use std::sync::Arc;

use uuid::Uuid;

use crate::domain::{
    AuditReason, BrowserToken, ClientCredentials, Email, GrantRequest, IdentityGrant, PublicOrigin,
    RenewalRejection, SigningKey, TokenError, TokenPurpose,
};
use crate::schemas::{IdTokenClaims, TokenResponse};
use crate::storage::{Dependencies, DependencyError, ExchangeDecision, SharedDependencies};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TokenFailure {
    #[error("refused: {}", .0.as_str())]
    Refused(TokenError),
    #[error("unavailable: {0}")]
    Unavailable(DependencyError),
    #[error("internal")]
    Internal,
}

pub struct TokenService {
    dependencies: SharedDependencies,
    origin: PublicOrigin,
    signing_key: Arc<SigningKey>,
}

impl TokenService {
    pub fn new(
        dependencies: SharedDependencies,
        origin: PublicOrigin,
        signing_key: Arc<SigningKey>,
    ) -> Self {
        Self {
            dependencies,
            origin,
            signing_key,
        }
    }

    /// The client is authenticated before the request is looked at. `form` is the body of a
    /// form-encoded request, `None` for anything else.
    pub async fn exchange(
        &self,
        credentials: Option<ClientCredentials>,
        form: Option<&[u8]>,
    ) -> Result<TokenResponse, TokenFailure> {
        let Some(credentials) = credentials else {
            return Err(client_refused());
        };
        let deps = self.dependencies()?;
        let application_id = credentials.application_id;
        let known = deps
            .postgres
            .authenticate_application(
                application_id,
                &credentials.secret.hash(TokenPurpose::ClientSecret),
            )
            .await
            .map_err(unavailable("postgres"))?;
        if !known {
            return Err(client_refused());
        }
        let request = form
            .ok_or(TokenError::InvalidRequest)
            .and_then(|body| GrantRequest::parse(body, &credentials))
            .map_err(|error| {
                tracing::info!(event = "token_request_invalid", error = error.as_str());
                TokenFailure::Refused(error)
            })?;
        // Before the exchange, so that a failure does not spend the code.
        let access_token = BrowserToken::generate().map_err(|_| internal())?;
        let (grant_type, decision, refresh_token) = match request {
            GrantRequest::Code(request) => {
                let refresh_token = BrowserToken::generate().map_err(|_| internal())?;
                let code_hash = request
                    .code
                    .as_ref()
                    .map(|code| code.hash(TokenPurpose::AuthorizationCode));
                let decision = deps
                    .postgres
                    .exchange_code(
                        application_id,
                        code_hash.as_ref(),
                        &request,
                        &refresh_token.hash(TokenPurpose::RefreshToken),
                    )
                    .await;
                ("authorization_code", decision, Some(refresh_token))
            }
            GrantRequest::Renewal(request) => {
                let token_hash = request
                    .token
                    .as_ref()
                    .map(|token| token.hash(TokenPurpose::RefreshToken));
                let scope = request.scope.as_deref();
                let decision = deps
                    .postgres
                    .renew(application_id, token_hash.as_ref(), scope)
                    .await;
                ("refresh_token", decision, None)
            }
        };
        let decision = decision.map_err(unavailable("postgres"))?;
        let grant = match decision {
            ExchangeDecision::Granted(grant) => grant,
            ExchangeDecision::Refused { account_id, reason } => {
                tracing::info!(
                    event = "token_refused",
                    grant_type,
                    reason = reason.as_str(),
                    account_id = account_id.map(tracing::field::display),
                    application_id = %application_id
                );
                let error = match reason {
                    AuditReason::Renewal(RenewalRejection::ScopeNotGranted) => {
                        TokenError::InvalidScope
                    }
                    _ => TokenError::InvalidGrant,
                };
                return Err(TokenFailure::Refused(error));
            }
        };
        let id_token = self.id_token(application_id, &grant)?;
        tracing::info!(
            event = "token_issued",
            grant_type,
            account_id = %grant.account_id,
            application_id = %application_id
        );
        Ok(TokenResponse {
            access_token: access_token.expose(),
            token_type: "Bearer",
            expires_in: grant.expires_at - grant.issued_at,
            id_token,
            scope: grant.scopes.to_string(),
            refresh_token: refresh_token
                .filter(|_| grant.scopes.offline_access)
                .map(|token| token.expose()),
        })
    }

    fn id_token(
        &self,
        application_id: Uuid,
        grant: &IdentityGrant,
    ) -> Result<String, TokenFailure> {
        let username = grant.scopes.profile.then(|| grant.username.as_str());
        let email = grant.email.as_ref().filter(|_| grant.scopes.email);
        let claims = IdTokenClaims {
            iss: self.origin.issuer(),
            sub: grant.account_id.to_string(),
            aud: application_id.to_string(),
            exp: grant.expires_at,
            iat: grant.issued_at,
            auth_time: grant.auth_time,
            nonce: grant.nonce.as_deref(),
            sid: grant.session_id.to_string(),
            preferred_username: username,
            name: username,
            email: email.map(Email::as_str),
            email_verified: email.map(|_| true),
            groups: grant
                .scopes
                .groups
                .then(|| grant.groups.iter().map(|group| group.as_str()).collect()),
        };
        serde_json::to_vec(&claims)
            .ok()
            .and_then(|payload| self.signing_key.sign(&payload).ok())
            .ok_or_else(internal)
    }

    fn dependencies(&self) -> Result<&Dependencies, TokenFailure> {
        self.dependencies
            .get()
            .ok_or_else(|| unavailable("startup")(DependencyError::Other))
    }
}

fn client_refused() -> TokenFailure {
    tracing::info!(event = "token_client_refused");
    TokenFailure::Refused(TokenError::InvalidClient)
}

fn unavailable(dependency: &'static str) -> impl Fn(DependencyError) -> TokenFailure {
    move |error| {
        tracing::warn!(
            event = "token_unavailable",
            dependency,
            kind = error.as_str()
        );
        TokenFailure::Unavailable(error)
    }
}

fn internal() -> TokenFailure {
    tracing::error!(event = "token_failed");
    TokenFailure::Internal
}
