//! Synthetic `fmt: none` attestation. It carries no signature, so each server check can be
//! broken on its own.

use sha2::{Digest, Sha256};
use uuid::Uuid;
use webauthn_rs::Webauthn;
use webauthn_rs::prelude::Passkey;
use webauthn_rs_proto::{AuthenticatorAttestationResponseRaw, RegisterPublicKeyCredential};

use super::http::{ORIGIN, RP_ID};

/// A stored-form passkey, registered through the library.
pub fn register(webauthn: &Webauthn, account_id: Uuid, credential_id: &[u8]) -> Passkey {
    let (options, state) = webauthn
        .start_passkey_registration(account_id, "synthetic", "synthetic", None)
        .expect("start registration");
    let options = serde_json::to_value(options).expect("options");
    let credential = Attestation {
        challenge: options["publicKey"]["challenge"]
            .as_str()
            .expect("challenge"),
        origin: ORIGIN,
        rp_id: RP_ID,
        flags: USER_PRESENT_AND_VERIFIED,
        credential_id,
    }
    .build();
    webauthn
        .finish_passkey_registration(&credential, &state)
        .expect("finish registration")
}

pub const USER_PRESENT_AND_VERIFIED: u8 = 0x45;
pub const USER_PRESENT_ONLY: u8 = 0x41;

// The P-256 generator point, a valid public key.
const X: &str = "6B17D1F2E12C4247F8BCE6E563A440F277037D812DEB33A0F4A13945D898C296";
const Y: &str = "4FE342E2FE1A7F9B8EE7EB4A7C0F9E162BCE33576B315ECECBB6406837BF51F5";

pub struct Attestation<'a> {
    pub challenge: &'a str,
    pub origin: &'a str,
    pub rp_id: &'a str,
    pub flags: u8,
    pub credential_id: &'a [u8],
}

impl Attestation<'_> {
    pub fn build(&self) -> RegisterPublicKeyCredential {
        let client_data = serde_json::json!({
            "type": "webauthn.create",
            "challenge": self.challenge,
            "origin": self.origin,
            "crossOrigin": false,
        });
        RegisterPublicKeyCredential {
            id: "synthetic".to_owned(),
            raw_id: self.credential_id.to_vec(),
            response: AuthenticatorAttestationResponseRaw {
                attestation_object: self.attestation_object(),
                client_data_json: client_data.to_string().into_bytes(),
                transports: None,
            },
            type_: "public-key".to_owned(),
            extensions: Default::default(),
        }
    }

    fn attestation_object(&self) -> Vec<u8> {
        let auth_data = self.auth_data();
        let mut cbor = vec![0xA3];
        text(&mut cbor, "fmt");
        text(&mut cbor, "none");
        text(&mut cbor, "attStmt");
        cbor.push(0xA0);
        text(&mut cbor, "authData");
        cbor.extend([
            0x58,
            u8::try_from(auth_data.len()).expect("short auth data"),
        ]);
        cbor.extend(auth_data);
        cbor
    }

    fn auth_data(&self) -> Vec<u8> {
        let mut data = Sha256::digest(self.rp_id).to_vec();
        data.push(self.flags);
        data.extend([0; 4]); // signature counter
        data.extend([0; 16]); // AAGUID
        let id_len = u16::try_from(self.credential_id.len()).expect("short id");
        data.extend(id_len.to_be_bytes());
        data.extend(self.credential_id);
        // COSE EC2 key: kty 2, alg ES256, crv P-256, x, y.
        data.extend([0xA5, 0x01, 0x02, 0x03, 0x26, 0x20, 0x01]);
        for (label, coordinate) in [(0x21, X), (0x22, Y)] {
            data.extend([label, 0x58, 0x20]);
            data.extend(unhex(coordinate));
        }
        data
    }
}

fn text(cbor: &mut Vec<u8>, value: &str) {
    cbor.push(0x60 | u8::try_from(value.len()).expect("short text"));
    cbor.extend(value.as_bytes());
}

fn unhex(hex: &str) -> impl Iterator<Item = u8> {
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex"))
}
