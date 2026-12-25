use std::fmt;

use serde::{Deserialize, Serialize};
use uuid::Uuid;
use webauthn_rs::prelude::{CreationChallengeResponse, RegisterPublicKeyCredential};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BeginEnrollmentRequest {
    pub username: String,
    pub code: String,
}

impl fmt::Debug for BeginEnrollmentRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("BeginEnrollmentRequest([redacted])")
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct BeginEnrollmentResponse {
    pub ceremony_id: Uuid,
    pub options: CreationChallengeResponse,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FinishEnrollmentRequest {
    pub ceremony_id: Uuid,
    pub credential: RegisterPublicKeyCredential,
}

impl fmt::Debug for FinishEnrollmentRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("FinishEnrollmentRequest([redacted])")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_debug_is_redacted() {
        let begin: BeginEnrollmentRequest =
            serde_json::from_str(r#"{"username":"test-admin","code":"canary"}"#).unwrap();
        let finish: FinishEnrollmentRequest = serde_json::from_str(
            r#"{"ceremony_id":"00000000-0000-0000-0000-000000000001","credential":{
                "id":"canary","rawId":"AAAA","type":"public-key",
                "response":{"attestationObject":"AAAA","clientDataJSON":"AAAA"}}}"#,
        )
        .unwrap();
        assert_eq!(format!("{begin:?}"), "BeginEnrollmentRequest([redacted])");
        assert_eq!(format!("{finish:?}"), "FinishEnrollmentRequest([redacted])");
    }
}
