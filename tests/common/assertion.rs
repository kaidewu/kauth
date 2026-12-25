//! Synthetic assertion with a real ES256 signature, matching the key in `attestation`.

use p256::ecdsa::signature::Signer;
use p256::ecdsa::{Signature, SigningKey};
use sha2::{Digest, Sha256};
use webauthn_rs_proto::{AuthenticatorAssertionResponseRaw, PublicKeyCredential};

pub const USER_PRESENT_AND_VERIFIED: u8 = 0x05;
pub const USER_PRESENT_ONLY: u8 = 0x01;

pub struct Assertion<'a> {
    pub challenge: &'a str,
    pub origin: &'a str,
    pub rp_id: &'a str,
    pub flags: u8,
    pub counter: u32,
    pub credential_id: &'a [u8],
}

impl Assertion<'_> {
    pub fn build(&self) -> PublicKeyCredential {
        let client_data = serde_json::json!({
            "type": "webauthn.get",
            "challenge": self.challenge,
            "origin": self.origin,
            "crossOrigin": false,
        })
        .to_string()
        .into_bytes();
        let mut authenticator_data = Sha256::digest(self.rp_id).to_vec();
        authenticator_data.push(self.flags);
        authenticator_data.extend(self.counter.to_be_bytes());

        // The private key is 1, so the public key is the generator point.
        let mut scalar = [0u8; 32];
        scalar[31] = 1;
        let key = SigningKey::from_slice(&scalar).expect("signing key");
        let mut message = authenticator_data.clone();
        message.extend(Sha256::digest(&client_data));
        let signature: Signature = key.sign(&message);

        PublicKeyCredential {
            id: "synthetic".to_owned(),
            raw_id: self.credential_id.to_vec(),
            response: AuthenticatorAssertionResponseRaw {
                authenticator_data,
                client_data_json: client_data,
                signature: signature.to_der().as_bytes().to_vec(),
                user_handle: None,
            },
            type_: "public-key".to_owned(),
            extensions: Default::default(),
        }
    }
}
