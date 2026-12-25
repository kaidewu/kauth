use url::Url;
use webauthn_rs::{Webauthn, WebauthnBuilder};

use super::PublicOrigin;

const RP_NAME: &str = "Kauth";

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("relying party configuration rejected")]
pub struct RelyingPartyError;

/// Exact origin only: no subdomains, other ports or extra origins.
pub fn relying_party(origin: &PublicOrigin) -> Result<Webauthn, RelyingPartyError> {
    let url = Url::parse(origin.webauthn_origin()).map_err(|_| RelyingPartyError)?;
    WebauthnBuilder::new(origin.rp_id(), &url)
        .and_then(|builder| builder.rp_name(RP_NAME).build())
        .map_err(|_| RelyingPartyError)
}
