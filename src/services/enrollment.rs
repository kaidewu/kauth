use std::time::Duration;

use serde::{Deserialize, Serialize};
use uuid::Uuid;
use webauthn_rs::Webauthn;
use webauthn_rs::prelude::{PasskeyRegistration, RegisterPublicKeyCredential};

use crate::domain::{EnrollmentCode, EnrollmentRejection, Username};
use crate::schemas::BeginEnrollmentResponse;
use crate::storage::{Dependencies, DependencyError, SharedDependencies};

const CEREMONY_TTL: Duration = Duration::from_secs(300);
const CEREMONY_PREFIX: &str = "kauth:enrollment:ceremony:";

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum EnrollmentError {
    #[error("rejected: {0}")]
    Rejected(EnrollmentRejection),
    #[error("unavailable: {0}")]
    Unavailable(DependencyError),
    #[error("internal")]
    Internal,
}

#[derive(Serialize, Deserialize)]
struct Ceremony {
    account_id: Uuid,
    code_id: Uuid,
    registration: PasskeyRegistration,
}

pub struct EnrollmentService {
    dependencies: SharedDependencies,
    webauthn: Webauthn,
}

impl EnrollmentService {
    pub fn new(dependencies: SharedDependencies, webauthn: Webauthn) -> Self {
        Self {
            dependencies,
            webauthn,
        }
    }

    /// Verifies the code and opens a ceremony. Consumes nothing.
    pub async fn begin(
        &self,
        username: &str,
        code: &str,
    ) -> Result<BeginEnrollmentResponse, EnrollmentError> {
        let deps = self.dependencies()?;
        let username = Username::parse(username)
            .map_err(|_| denied(EnrollmentRejection::UnknownAccount, None))?;
        let code = EnrollmentCode::parse(code)
            .ok_or_else(|| denied(EnrollmentRejection::WrongCode, None))?;
        let verified = deps
            .postgres
            .verify_code(&username, &code)
            .await
            .map_err(unavailable("postgres"))?
            .map_err(|rejection| denied(rejection, None))?;
        let name = username.as_str();
        let (options, registration) = self
            .webauthn
            .start_passkey_registration(verified.account_id, name, name, None)
            .map_err(|_| internal())?;
        let ceremony_id = Uuid::new_v4();
        let state = serde_json::to_string(&Ceremony {
            account_id: verified.account_id,
            code_id: verified.code_id,
            registration,
        })
        .map_err(|_| internal())?;
        let ttl = CEREMONY_TTL.min(verified.remaining);
        let stored = deps
            .redis
            .put_new_with_ttl(&ceremony_key(ceremony_id), &state, ttl)
            .await
            .map_err(unavailable("redis"))?;
        if !stored {
            return Err(internal());
        }
        Ok(BeginEnrollmentResponse {
            ceremony_id,
            options,
        })
    }

    /// Spends the ceremony whatever the outcome.
    pub async fn finish(
        &self,
        ceremony_id: Uuid,
        credential: &RegisterPublicKeyCredential,
    ) -> Result<(), EnrollmentError> {
        let deps = self.dependencies()?;
        let state = deps
            .redis
            .take(&ceremony_key(ceremony_id))
            .await
            .map_err(unavailable("redis"))?
            .ok_or_else(|| denied(EnrollmentRejection::CeremonyMissing, None))?;
        let ceremony: Ceremony = serde_json::from_str(&state).map_err(|_| internal())?;
        let account_id = ceremony.account_id;
        let Ok(passkey) = self
            .webauthn
            .finish_passkey_registration(credential, &ceremony.registration)
        else {
            let rejection = EnrollmentRejection::PasskeyInvalid;
            // The request is denied even if this audit write fails.
            let _ = deps
                .postgres
                .record_enrollment_denial(account_id, rejection)
                .await
                .map_err(unavailable("postgres"));
            return Err(denied(rejection, Some(account_id)));
        };
        deps.postgres
            .complete_enrollment(account_id, ceremony.code_id, &passkey)
            .await
            .map_err(unavailable("postgres"))?
            .map_err(|rejection| denied(rejection, Some(account_id)))?;
        tracing::info!(event = "enrollment_completed", account_id = %account_id);
        Ok(())
    }

    fn dependencies(&self) -> Result<&Dependencies, EnrollmentError> {
        self.dependencies
            .get()
            .ok_or_else(|| unavailable("startup")(DependencyError::Other))
    }
}

fn ceremony_key(ceremony_id: Uuid) -> String {
    format!("{CEREMONY_PREFIX}{ceremony_id}")
}

fn denied(rejection: EnrollmentRejection, account_id: Option<Uuid>) -> EnrollmentError {
    tracing::info!(
        event = "enrollment_denied",
        reason = rejection.as_str(),
        account_id = account_id.map(tracing::field::display)
    );
    EnrollmentError::Rejected(rejection)
}

fn unavailable(dependency: &'static str) -> impl Fn(DependencyError) -> EnrollmentError {
    move |error| {
        tracing::warn!(
            event = "enrollment_unavailable",
            dependency,
            kind = error.as_str()
        );
        EnrollmentError::Unavailable(error)
    }
}

fn internal() -> EnrollmentError {
    tracing::error!(event = "enrollment_failed");
    EnrollmentError::Internal
}
