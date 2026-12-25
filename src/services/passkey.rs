use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use webauthn_rs::Webauthn;
use webauthn_rs::prelude::{
    AuthenticationResult, Passkey, PasskeyAuthentication, PasskeyRegistration, PublicKeyCredential,
    RegisterPublicKeyCredential, WebauthnError,
};

use crate::domain::{
    ActiveSession, AuditOperation, PasskeyRecord, PasskeyRejection, SignInRejection,
};
use crate::schemas::{BeginEnrollmentResponse, PasskeyVerificationResponse};
use crate::storage::{Dependencies, DependencyError, SharedDependencies};

const CEREMONY_TTL: Duration = Duration::from_secs(300);
const VERIFICATION_PREFIX: &str = "kauth:passkey:verification:";
const REGISTRATION_PREFIX: &str = "kauth:passkey:registration:";

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PasskeyError {
    #[error("rejected: {0}")]
    Rejected(PasskeyRejection),
    #[error("unavailable: {0}")]
    Unavailable(DependencyError),
    #[error("internal")]
    Internal,
}

/// What an accepted verification may be spent on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Purpose {
    Add,
    Remove { passkey_id: Uuid },
}

impl Purpose {
    fn operation(self) -> AuditOperation {
        match self {
            Self::Add => AuditOperation::PasskeyAdd,
            Self::Remove { .. } => AuditOperation::PasskeyRemove,
        }
    }

    fn target(self) -> Option<Uuid> {
        match self {
            Self::Add => None,
            Self::Remove { passkey_id } => Some(passkey_id),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Verification {
    purpose: Purpose,
    authentication: PasskeyAuthentication,
}

#[derive(Serialize, Deserialize)]
struct Registration {
    verified_by: Uuid,
    registration: PasskeyRegistration,
}

pub struct PasskeyService {
    dependencies: SharedDependencies,
    webauthn: Webauthn,
}

impl PasskeyService {
    pub fn new(dependencies: SharedDependencies, webauthn: Webauthn) -> Self {
        Self {
            dependencies,
            webauthn,
        }
    }

    pub async fn list(&self, account_id: Uuid) -> Result<Vec<PasskeyRecord>, PasskeyError> {
        self.dependencies()?
            .postgres
            .passkeys(account_id)
            .await
            .map_err(unavailable("postgres"))
    }

    /// Opens the fresh verification for one operation. A removal cannot be confirmed with its
    /// target, so the target is left out.
    pub async fn begin_verification(
        &self,
        session: &ActiveSession,
        purpose: Purpose,
    ) -> Result<PasskeyVerificationResponse, PasskeyError> {
        let deps = self.dependencies()?;
        let mut stored = deps
            .postgres
            .passkey_credentials(session.account_id)
            .await
            .map_err(unavailable("postgres"))?;
        if let Some(target) = purpose.target() {
            let rejection = if !stored.iter().any(|(id, _)| *id == target) {
                Some(PasskeyRejection::UnknownPasskey)
            } else {
                (stored.len() == 1).then_some(PasskeyRejection::LastPasskey)
            };
            if let Some(rejection) = rejection {
                return Err(refuse(deps, session, purpose, rejection).await);
            }
            stored.retain(|(id, _)| *id != target);
        }
        if stored.is_empty() {
            let rejection = PasskeyRejection::Verification(SignInRejection::NoPasskey);
            return Err(refuse(deps, session, purpose, rejection).await);
        }
        let passkeys: Vec<Passkey> = stored.into_iter().map(|(_, passkey)| passkey).collect();
        let (options, authentication) = self
            .webauthn
            .start_passkey_authentication(&passkeys)
            .map_err(|_| internal())?;
        let ceremony_id = Uuid::new_v4();
        let ceremony = Verification {
            purpose,
            authentication,
        };
        put(deps, VERIFICATION_PREFIX, session, ceremony_id, &ceremony).await?;
        Ok(PasskeyVerificationResponse {
            ceremony_id,
            options,
        })
    }

    /// Spends an add verification and opens the registration it allows.
    pub async fn begin_registration(
        &self,
        session: &ActiveSession,
        ceremony_id: Uuid,
        credential: &PublicKeyCredential,
    ) -> Result<BeginEnrollmentResponse, PasskeyError> {
        let deps = self.dependencies()?;
        let result = self
            .verify(deps, session, Purpose::Add, ceremony_id, credential)
            .await?;
        let verified_by = deps
            .postgres
            .accept_verification(session, &result)
            .await
            .map_err(unavailable("postgres"))?
            .map_err(|rejection| denied(session, Purpose::Add, rejection))?;
        let exclude = deps
            .postgres
            .passkey_credentials(session.account_id)
            .await
            .map_err(unavailable("postgres"))?
            .into_iter()
            .map(|(_, passkey)| passkey.cred_id().clone())
            .collect();
        let name = session.username.as_str();
        let (options, registration) = self
            .webauthn
            .start_passkey_registration(session.account_id, name, name, Some(exclude))
            .map_err(|_| internal())?;
        let ceremony_id = Uuid::new_v4();
        let ceremony = Registration {
            verified_by,
            registration,
        };
        put(deps, REGISTRATION_PREFIX, session, ceremony_id, &ceremony).await?;
        Ok(BeginEnrollmentResponse {
            ceremony_id,
            options,
        })
    }

    /// Spends the registration whatever the outcome.
    pub async fn add(
        &self,
        session: &ActiveSession,
        ceremony_id: Uuid,
        credential: &RegisterPublicKeyCredential,
    ) -> Result<PasskeyRecord, PasskeyError> {
        let deps = self.dependencies()?;
        let ceremony: Registration = take(
            deps,
            REGISTRATION_PREFIX,
            session,
            Purpose::Add,
            ceremony_id,
        )
        .await?;
        let Ok(passkey) = self
            .webauthn
            .finish_passkey_registration(credential, &ceremony.registration)
        else {
            let rejection = PasskeyRejection::RegistrationInvalid;
            return Err(refuse(deps, session, Purpose::Add, rejection).await);
        };
        let added = deps
            .postgres
            .add_passkey(session, ceremony.verified_by, &passkey)
            .await
            .map_err(unavailable("postgres"))?
            .map_err(|rejection| denied(session, Purpose::Add, rejection))?;
        tracing::info!(
            event = "passkey_added",
            account_id = %session.account_id,
            passkey_id = %added.id
        );
        Ok(added)
    }

    /// Spends the verification whatever the outcome.
    pub async fn remove(
        &self,
        session: &ActiveSession,
        target: Uuid,
        ceremony_id: Uuid,
        credential: &PublicKeyCredential,
    ) -> Result<(), PasskeyError> {
        let deps = self.dependencies()?;
        let purpose = Purpose::Remove { passkey_id: target };
        let result = self
            .verify(deps, session, purpose, ceremony_id, credential)
            .await?;
        deps.postgres
            .remove_passkey(session, target, &result)
            .await
            .map_err(unavailable("postgres"))?
            .map_err(|rejection| denied(session, purpose, rejection))?;
        tracing::info!(
            event = "passkey_removed",
            account_id = %session.account_id,
            passkey_id = %target
        );
        Ok(())
    }

    async fn verify(
        &self,
        deps: &Dependencies,
        session: &ActiveSession,
        expected: Purpose,
        ceremony_id: Uuid,
        credential: &PublicKeyCredential,
    ) -> Result<AuthenticationResult, PasskeyError> {
        let ceremony: Verification =
            take(deps, VERIFICATION_PREFIX, session, expected, ceremony_id).await?;
        if ceremony.purpose != expected {
            let rejection = PasskeyRejection::PurposeMismatch;
            return Err(refuse(deps, session, expected, rejection).await);
        }
        let verified = self
            .webauthn
            .finish_passkey_authentication(credential, &ceremony.authentication)
            .map_err(|error| match error {
                WebauthnError::CredentialPossibleCompromise => SignInRejection::CounterRegressed,
                _ => SignInRejection::PasskeyInvalid,
            });
        match verified {
            Ok(result) => Ok(result),
            Err(rejection) => {
                let rejection = PasskeyRejection::Verification(rejection);
                Err(refuse(deps, session, expected, rejection).await)
            }
        }
    }

    fn dependencies(&self) -> Result<&Dependencies, PasskeyError> {
        self.dependencies
            .get()
            .ok_or_else(|| unavailable("startup")(DependencyError::Other))
    }
}

/// The session id is part of the key, so another session finds nothing and cannot spend it.
fn key(prefix: &str, session: &ActiveSession, ceremony_id: Uuid) -> String {
    format!("{prefix}{}:{ceremony_id}", session.id)
}

async fn put<T: Serialize>(
    deps: &Dependencies,
    prefix: &str,
    session: &ActiveSession,
    ceremony_id: Uuid,
    ceremony: &T,
) -> Result<(), PasskeyError> {
    let state = serde_json::to_string(ceremony).map_err(|_| internal())?;
    let key = key(prefix, session, ceremony_id);
    let stored = deps
        .redis
        .put_new_with_ttl(&key, &state, CEREMONY_TTL)
        .await
        .map_err(unavailable("redis"))?;
    if !stored {
        return Err(internal());
    }
    Ok(())
}

async fn take<T: DeserializeOwned>(
    deps: &Dependencies,
    prefix: &str,
    session: &ActiveSession,
    purpose: Purpose,
    ceremony_id: Uuid,
) -> Result<T, PasskeyError> {
    let state = deps
        .redis
        .take(&key(prefix, session, ceremony_id))
        .await
        .map_err(unavailable("redis"))?;
    let Some(state) = state else {
        let rejection = PasskeyRejection::Verification(SignInRejection::CeremonyMissing);
        return Err(refuse(deps, session, purpose, rejection).await);
    };
    serde_json::from_str(&state).map_err(|_| internal())
}

/// Audits a denial decided outside storage. Only an id of the session's own account reaches the
/// row. The request is denied even if the lookup or the write fails.
async fn refuse(
    deps: &Dependencies,
    session: &ActiveSession,
    purpose: Purpose,
    rejection: PasskeyRejection,
) -> PasskeyError {
    let owned = match purpose.target() {
        Some(target) => deps
            .postgres
            .passkeys(session.account_id)
            .await
            .map_err(unavailable("postgres"))
            .ok()
            .and_then(|records| records.iter().any(|r| r.id == target).then_some(target)),
        None => None,
    };
    let _ = deps
        .postgres
        .record_passkey_denial(session, purpose.operation(), owned, rejection)
        .await
        .map_err(unavailable("postgres"));
    denied(session, purpose, rejection)
}

fn denied(session: &ActiveSession, purpose: Purpose, rejection: PasskeyRejection) -> PasskeyError {
    tracing::info!(
        event = "passkey_change_denied",
        operation = purpose.operation().as_str(),
        reason = rejection.as_str(),
        account_id = %session.account_id
    );
    PasskeyError::Rejected(rejection)
}

fn unavailable(dependency: &'static str) -> impl Fn(DependencyError) -> PasskeyError {
    move |error| {
        tracing::warn!(
            event = "passkey_unavailable",
            dependency,
            kind = error.as_str()
        );
        PasskeyError::Unavailable(error)
    }
}

fn internal() -> PasskeyError {
    tracing::error!(event = "passkey_failed");
    PasskeyError::Internal
}
