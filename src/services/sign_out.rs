use std::sync::Arc;

use uuid::Uuid;

use crate::domain::{
    BrowserToken, IdTokenHint, PublicOrigin, SignOutClaim, SignOutDecision, SignOutRequest,
    SigningKey, TokenPurpose, Username,
};
use crate::schemas::IdTokenHintClaims;
use crate::storage::{Dependencies, DependencyError, SharedDependencies};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SignOutFailure {
    #[error("unavailable: {0}")]
    Unavailable(DependencyError),
}

/// No `Debug`: the return address carries the `state` of the application.
pub enum SignOutAnswer {
    Confirm { username: Username },
    SignedOut { return_to: Option<String> },
}

pub struct SignOutService {
    dependencies: SharedDependencies,
    origin: PublicOrigin,
    signing_key: Arc<SigningKey>,
}

impl SignOutService {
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

    /// `raw` is the request of the application, as its query or form body carried it.
    pub async fn sign_out(
        &self,
        raw: &[u8],
        session: Option<&BrowserToken>,
        confirmed: bool,
    ) -> Result<SignOutAnswer, SignOutFailure> {
        let request = SignOutRequest::parse(raw);
        let hint = request.id_token.as_deref().and_then(|t| self.id_token(t));
        let claim = request.resolve(hint);
        let token_hash = session.map(|token| token.hash(TokenPurpose::Session));
        let decision = self
            .dependencies()?
            .postgres
            .sign_out(token_hash.as_ref(), &claim, confirmed)
            .await
            .map_err(unavailable("postgres"))?;
        Ok(match decision {
            SignOutDecision::Confirm { username } => {
                tracing::info!(event = "sign_out_asked", reason = asked(&request, &claim));
                SignOutAnswer::Confirm { username }
            }
            SignOutDecision::SignedOut {
                ended,
                proven,
                return_to,
            } => {
                tracing::info!(event = "sign_out_by_application", ended, proven);
                let return_to =
                    return_to.and_then(|address| address.with_state(request.state()).ok());
                SignOutAnswer::SignedOut { return_to }
            }
        })
    }

    /// What an ID token of this issuer proves. Its expiry is not read: it only counts together
    /// with the live session it names.
    fn id_token(&self, token: &str) -> Option<IdTokenHint> {
        let payload = self.signing_key.verify_id_token(token)?;
        let claims: IdTokenHintClaims = serde_json::from_slice(&payload).ok()?;
        if claims.iss != self.origin.issuer() {
            return None;
        }
        let id = |raw: &str| Uuid::parse_str(raw).ok();
        Some(IdTokenHint {
            application_id: id(&claims.aud)?,
            account_id: id(&claims.sub)?,
            session_id: id(&claims.sid)?,
        })
    }

    fn dependencies(&self) -> Result<&Dependencies, SignOutFailure> {
        self.dependencies
            .get()
            .ok_or_else(|| unavailable("startup")(DependencyError::Other))
    }
}

/// Why the person is asked. It goes to the log only: the answer does not tell.
fn asked(request: &SignOutRequest, claim: &SignOutClaim) -> &'static str {
    if claim.hint.is_some() {
        "other_session_or_unknown_application"
    } else if request.id_token.is_some() {
        "id_token_not_usable"
    } else {
        "no_id_token"
    }
}

fn unavailable(dependency: &'static str) -> impl Fn(DependencyError) -> SignOutFailure {
    move |error| {
        tracing::warn!(
            event = "sign_out_unavailable",
            dependency,
            kind = error.as_str()
        );
        SignOutFailure::Unavailable(error)
    }
}
