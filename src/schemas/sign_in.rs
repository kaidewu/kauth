use std::fmt;

use serde::{Deserialize, Serialize};
use webauthn_rs::prelude::{PublicKeyCredential, RequestChallengeResponse};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BeginSignInRequest {
    pub username: String,
}

impl fmt::Debug for BeginSignInRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("BeginSignInRequest([redacted])")
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct BeginSignInResponse {
    pub options: RequestChallengeResponse,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FinishSignInRequest {
    pub credential: PublicKeyCredential,
}

impl fmt::Debug for FinishSignInRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("FinishSignInRequest([redacted])")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_debug_is_redacted() {
        let begin: BeginSignInRequest =
            serde_json::from_str(r#"{"username":"test-admin"}"#).unwrap();
        let finish: FinishSignInRequest = serde_json::from_str(
            r#"{"credential":{"id":"canary","rawId":"AAAA","type":"public-key","response":
                {"authenticatorData":"AAAA","clientDataJSON":"AAAA","signature":"AAAA"}}}"#,
        )
        .unwrap();
        assert_eq!(format!("{begin:?}"), "BeginSignInRequest([redacted])");
        assert_eq!(format!("{finish:?}"), "FinishSignInRequest([redacted])");
    }
}
