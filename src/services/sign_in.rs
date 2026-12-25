use std::time::Duration;

use serde::{Deserialize, Serialize};
use uuid::Uuid;
use webauthn_rs::Webauthn;
use webauthn_rs::prelude::{PasskeyAuthentication, PublicKeyCredential, WebauthnError};

use crate::domain::{BrowserToken, ClientLabel, SignInRejection, TokenPurpose, Username};
use crate::schemas::{BeginSignInResponse, SessionResponse};
use crate::storage::{Dependencies, DependencyError, SharedDependencies};

const CEREMONY_TTL: Duration = Duration::from_secs(300);
const CEREMONY_PREFIX: &str = "kauth:sign_in:ceremony:";

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SignInError {
    #[error("rejected: {0}")]
    Rejected(SignInRejection),
    #[error("unavailable: {0}")]
    Unavailable(DependencyError),
    #[error("internal")]
    Internal,
}

#[derive(Serialize, Deserialize)]
struct Ceremony {
    account_id: Uuid,
    authentication: PasskeyAuthentication,
}

#[derive(Debug)]
pub struct OpenedCeremony {
    pub token: BrowserToken,
    pub response: BeginSignInResponse,
}

#[derive(Debug)]
pub struct SignedIn {
    pub token: BrowserToken,
    pub response: SessionResponse,
}

pub struct SignInService {
    dependencies: SharedDependencies,
    webauthn: Webauthn,
}

impl SignInService {
    pub fn new(dependencies: SharedDependencies, webauthn: Webauthn) -> Self {
        Self {
            dependencies,
            webauthn,
        }
    }

    pub async fn begin(&self, username: &str) -> Result<OpenedCeremony, SignInError> {
        let deps = self.dependencies()?;
        let username =
            Username::parse(username).map_err(|_| denied(SignInRejection::UnknownAccount, None))?;
        let candidate = deps
            .postgres
            .passkeys_for_sign_in(&username)
            .await
            .map_err(unavailable("postgres"))?
            .map_err(|rejection| denied(rejection, None))?;
        let (options, authentication) = self
            .webauthn
            .start_passkey_authentication(&candidate.passkeys)
            .map_err(|_| internal())?;
        let token = BrowserToken::generate().map_err(|_| internal())?;
        let state = serde_json::to_string(&Ceremony {
            account_id: candidate.account_id,
            authentication,
        })
        .map_err(|_| internal())?;
        let stored = deps
            .redis
            .put_new_with_ttl(&ceremony_key(&token), &state, CEREMONY_TTL)
            .await
            .map_err(unavailable("redis"))?;
        if !stored {
            return Err(internal());
        }
        Ok(OpenedCeremony {
            token,
            response: BeginSignInResponse { options },
        })
    }

    /// Spends the ceremony whatever the outcome.
    pub async fn finish(
        &self,
        ceremony_token: Option<&BrowserToken>,
        credential: &PublicKeyCredential,
        replaced: Option<&BrowserToken>,
        client: Option<&ClientLabel>,
    ) -> Result<SignedIn, SignInError> {
        let deps = self.dependencies()?;
        let missing = || denied(SignInRejection::CeremonyMissing, None);
        let ceremony_token = ceremony_token.ok_or_else(missing)?;
        let state = deps
            .redis
            .take(&ceremony_key(ceremony_token))
            .await
            .map_err(unavailable("redis"))?
            .ok_or_else(missing)?;
        let ceremony: Ceremony = serde_json::from_str(&state).map_err(|_| internal())?;
        let account_id = ceremony.account_id;
        let verified = self
            .webauthn
            .finish_passkey_authentication(credential, &ceremony.authentication)
            .map_err(|error| match error {
                WebauthnError::CredentialPossibleCompromise => SignInRejection::CounterRegressed,
                _ => SignInRejection::PasskeyInvalid,
            });
        let result = match verified {
            Ok(result) => result,
            Err(rejection) => {
                // The request is denied even if this audit write fails.
                let _ = deps
                    .postgres
                    .record_sign_in_denial(account_id, rejection)
                    .await
                    .map_err(unavailable("postgres"));
                return Err(denied(rejection, Some(account_id)));
            }
        };
        let token = BrowserToken::generate().map_err(|_| internal())?;
        let replaced = replaced.map(|token| token.hash(TokenPurpose::Session));
        let session = deps
            .postgres
            .complete_sign_in(
                account_id,
                &result,
                &token.hash(TokenPurpose::Session),
                replaced.as_ref(),
                client,
            )
            .await
            .map_err(unavailable("postgres"))?
            .map_err(|rejection| denied(rejection, Some(account_id)))?;
        tracing::info!(event = "sign_in_completed", account_id = %account_id);
        Ok(SignedIn {
            token,
            response: SessionResponse {
                username: session.username.as_str().to_owned(),
                is_administrator: session.is_administrator,
            },
        })
    }

    fn dependencies(&self) -> Result<&Dependencies, SignInError> {
        self.dependencies
            .get()
            .ok_or_else(|| unavailable("startup")(DependencyError::Other))
    }
}

fn ceremony_key(token: &BrowserToken) -> String {
    let hash = token.hash(TokenPurpose::SignInCeremony);
    let hex: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{CEREMONY_PREFIX}{hex}")
}

fn denied(rejection: SignInRejection, account_id: Option<Uuid>) -> SignInError {
    tracing::info!(
        event = "sign_in_denied",
        reason = rejection.as_str(),
        account_id = account_id.map(tracing::field::display)
    );
    SignInError::Rejected(rejection)
}

fn unavailable(dependency: &'static str) -> impl Fn(DependencyError) -> SignInError {
    move |error| {
        tracing::warn!(
            event = "sign_in_unavailable",
            dependency,
            kind = error.as_str()
        );
        SignInError::Unavailable(error)
    }
}

fn internal() -> SignInError {
    tracing::error!(event = "sign_in_failed");
    SignInError::Internal
}
