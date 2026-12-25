use std::fmt;

use serde::{Deserialize, Serialize};
use uuid::Uuid;
use webauthn_rs::prelude::{PublicKeyCredential, RequestChallengeResponse};

use crate::domain::PasskeyRecord;

/// Never carries the credential id, public key, counter or transports.
#[derive(Debug, Serialize, Deserialize)]
pub struct PasskeyResponse {
    pub id: Uuid,
    pub created_at: String,
    pub last_used_at: Option<String>,
}

impl From<PasskeyRecord> for PasskeyResponse {
    fn from(record: PasskeyRecord) -> Self {
        Self {
            id: record.id,
            created_at: record.created_at,
            last_used_at: record.last_used_at,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct PasskeyListResponse {
    pub passkeys: Vec<PasskeyResponse>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct PasskeyVerificationResponse {
    pub ceremony_id: Uuid,
    pub options: RequestChallengeResponse,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifyPasskeyRequest {
    pub ceremony_id: Uuid,
    pub credential: PublicKeyCredential,
}

impl fmt::Debug for VerifyPasskeyRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("VerifyPasskeyRequest([redacted])")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_debug_is_redacted() {
        let request: VerifyPasskeyRequest = serde_json::from_str(
            r#"{"ceremony_id":"00000000-0000-0000-0000-000000000001","credential":{
                "id":"canary","rawId":"AAAA","type":"public-key","response":
                {"authenticatorData":"AAAA","clientDataJSON":"AAAA","signature":"AAAA"}}}"#,
        )
        .unwrap();
        assert_eq!(format!("{request:?}"), "VerifyPasskeyRequest([redacted])");
    }
}
