use std::fmt;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::rand::SystemRandom;
use ring::rsa::{KeyPair, PublicKeyComponents};
use ring::signature::{RSA_PKCS1_2048_8192_SHA256, RSA_PKCS1_SHA256, UnparsedPublicKey};
use rustls_pki_types::PrivatePkcs8KeyDer;
use rustls_pki_types::pem::PemObject;
use sha2::{Digest, Sha256};

/// Carries no source error: a PEM error can quote a line of the key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SigningKeyError {
    #[error("not_one_pkcs8_pem")]
    Pem,
    #[error("key_rejected")]
    Rejected,
}

impl SigningKeyError {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pem => "not_one_pkcs8_pem",
            Self::Rejected => "key_rejected",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("signing_failed")]
pub struct SigningError;

/// The RS256 identity of the issuer. Deliberately neither `Clone` nor `Serialize`.
pub struct SigningKey {
    pair: KeyPair,
    kid: String,
    n: String,
    e: String,
}

impl SigningKey {
    pub fn from_pem(pem: &str) -> Result<Self, SigningKeyError> {
        // The parser skips sections of other kinds, so every marker is counted first.
        if pem.matches("-----BEGIN ").count() != 1 {
            return Err(SigningKeyError::Pem);
        }
        let der =
            PrivatePkcs8KeyDer::from_pem_slice(pem.as_bytes()).map_err(|_| SigningKeyError::Pem)?;
        let pair =
            KeyPair::from_pkcs8(der.secret_pkcs8_der()).map_err(|_| SigningKeyError::Rejected)?;
        let public = PublicKeyComponents::<Vec<u8>>::from(pair.public());
        let n = URL_SAFE_NO_PAD.encode(public.n);
        let e = URL_SAFE_NO_PAD.encode(public.e);
        let kid = thumbprint(&n, &e);
        let key = Self { pair, kid, n, e };
        // `ring` checks the CRT values only while signing.
        key.signature(b"").map_err(|_| SigningKeyError::Rejected)?;
        Ok(key)
    }

    pub fn kid(&self) -> &str {
        &self.kid
    }

    pub fn modulus(&self) -> &str {
        &self.n
    }

    pub fn exponent(&self) -> &str {
        &self.e
    }

    /// Compact JWS over the payload bytes.
    pub fn sign(&self, payload: &[u8]) -> Result<String, SigningError> {
        self.compact(self.id_token_header(), payload)
    }

    /// Typed `at+jwt` (RFC 9068), so that an ID token never passes as an access token.
    pub fn sign_access_token(&self, payload: &[u8]) -> Result<String, SigningError> {
        self.compact(self.access_token_header(), payload)
    }

    /// The payload of an access token this key signed. Expiry and claims are the caller's.
    pub fn verify_access_token(&self, token: &str) -> Option<Vec<u8>> {
        self.verify(token, &self.access_token_header())
    }

    /// The payload of an ID token this key signed. Expiry and claims are the caller's.
    pub fn verify_id_token(&self, token: &str) -> Option<Vec<u8>> {
        self.verify(token, &self.id_token_header())
    }

    fn verify(&self, token: &str, expected: &str) -> Option<Vec<u8>> {
        let (input, signature) = token.rsplit_once('.')?;
        let (header, payload) = input.split_once('.')?;
        if header != URL_SAFE_NO_PAD.encode(expected) {
            return None;
        }
        let signature = URL_SAFE_NO_PAD.decode(signature).ok()?;
        UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, self.pair.public().as_ref())
            .verify(input.as_bytes(), &signature)
            .ok()?;
        URL_SAFE_NO_PAD.decode(payload).ok()
    }

    fn access_token_header(&self) -> String {
        format!(r#"{{"alg":"RS256","kid":"{}","typ":"at+jwt"}}"#, self.kid)
    }

    fn id_token_header(&self) -> String {
        format!(r#"{{"alg":"RS256","kid":"{}"}}"#, self.kid)
    }

    fn compact(&self, header: String, payload: &[u8]) -> Result<String, SigningError> {
        let input = format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(header),
            URL_SAFE_NO_PAD.encode(payload)
        );
        let signature = self.signature(input.as_bytes())?;
        Ok(format!("{input}.{}", URL_SAFE_NO_PAD.encode(signature)))
    }

    fn signature(&self, message: &[u8]) -> Result<Vec<u8>, SigningError> {
        let mut signature = vec![0; self.pair.public().modulus_len()];
        self.pair
            .sign(
                &RSA_PKCS1_SHA256,
                &SystemRandom::new(),
                message,
                &mut signature,
            )
            .map_err(|_| SigningError)?;
        Ok(signature)
    }
}

impl fmt::Debug for SigningKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SigningKey")
            .field("kid", &self.kid)
            .finish_non_exhaustive()
    }
}

/// RFC 7638: SHA-256 over the required members, in this order and without spaces.
fn thumbprint(n: &str, e: &str) -> String {
    let members = format!(r#"{{"e":"{e}","kty":"RSA","n":"{n}"}}"#);
    URL_SAFE_NO_PAD.encode(Sha256::digest(members))
}

#[cfg(test)]
mod tests {
    use ring::signature::{RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents};

    use super::*;
    use crate::test_signing_key::*;

    fn load(pem: &str) -> SigningKey {
        SigningKey::from_pem(pem).expect("test key")
    }

    #[test]
    fn kid_is_stable_per_key() {
        let first = load(signing_key_pem());
        assert_eq!(first.kid(), load(signing_key_pem().trim_end()).kid());
        assert_ne!(first.kid(), load(&rsa_pem(2048)).kid());
        assert_eq!(first.kid(), thumbprint(first.modulus(), first.exponent()));
    }

    #[test]
    fn thumbprint_matches_rfc_7638_section_3_1() {
        let n = concat!(
            "0vx7agoebGcQSuuPiLJXZptN9nndrQmbXEps2aiAFbWhM78LhWx4cbbfAAt",
            "VT86zwu1RK7aPFFxuhDR1L6tSoc_BJECPebWKRXjBZCiFV4n3oknjhMstn6",
            "4tZ_2W-5JsGY4Hc5n9yBXArwl93lqt7_RN5w6Cf0h4QyQ5v-65YGjQR0_FD",
            "W2QvzqY368QQMicAtaSqzs8KJZgnYb9c7d0zgdAZHzu6qMQvRL5hajrn1n9",
            "1CbOpbISD08qNLyrdkt-bFTWhAI4vMQFh6WeZu0fM4lFd2NcRwr3XPksINH",
            "aQ-G_xBniIqbw0Ls1jF44-csFCur-kEgU8awapJzKnqDKgw",
        );
        assert_eq!(
            thumbprint(n, "AQAB"),
            "NzbLsXh8uDCcd-6MNwXF4W_7noWXFZAfHkxZsRGC9Xs"
        );
    }

    #[test]
    fn signature_verifies_with_the_published_parts() {
        let key = load(signing_key_pem());
        let token = key.sign(b"payload").expect("sign");
        let (input, signature) = token.rsplit_once('.').expect("compact form");
        let (header, payload) = input.split_once('.').expect("compact form");
        let decode = |part: &str| URL_SAFE_NO_PAD.decode(part).expect("base64url");
        let public = RsaPublicKeyComponents {
            n: decode(key.modulus()),
            e: decode(key.exponent()),
        };
        public
            .verify(
                &RSA_PKCS1_2048_8192_SHA256,
                input.as_bytes(),
                &decode(signature),
            )
            .expect("valid signature");
        assert_eq!(
            decode(header),
            format!(r#"{{"alg":"RS256","kid":"{}"}}"#, key.kid()).into_bytes()
        );
        assert_eq!(decode(payload), b"payload");
    }

    #[test]
    fn only_its_own_untouched_access_tokens_verify() {
        let key = load(signing_key_pem());
        let token = key.sign_access_token(b"payload").expect("sign");
        assert_eq!(key.verify_access_token(&token), Some(b"payload".to_vec()));
        let id_token = key.sign(b"payload").expect("sign");
        let other = load(&rsa_pem(2048))
            .sign_access_token(b"payload")
            .expect("sign");
        let (input, signature) = token.rsplit_once('.').expect("compact form");
        let tampered = format!("{input}x.{signature}");
        for refused in [id_token.as_str(), &other, &tampered, "a.b.c", ""] {
            assert_eq!(key.verify_access_token(refused), None, "{refused}");
        }
    }

    #[test]
    fn only_its_own_untouched_id_tokens_verify() {
        let key = load(signing_key_pem());
        let token = key.sign(b"payload").expect("sign");
        assert_eq!(key.verify_id_token(&token), Some(b"payload".to_vec()));
        let access = key.sign_access_token(b"payload").expect("sign");
        let other = load(&rsa_pem(2048)).sign(b"payload").expect("sign");
        let (input, signature) = token.rsplit_once('.').expect("compact form");
        let (header, payload) = input.split_once('.').expect("compact form");
        let tampered = format!("{input}x.{signature}");
        let none = URL_SAFE_NO_PAD.encode(r#"{"alg":"none"}"#);
        let unsigned = format!("{none}.{payload}.");
        let hs256 = URL_SAFE_NO_PAD.encode(format!(r#"{{"alg":"HS256","kid":"{}"}}"#, key.kid()));
        let downgraded = format!("{hs256}.{payload}.{signature}");
        let stripped = format!("{header}.{payload}.");
        for refused in [
            access.as_str(),
            &other,
            &tampered,
            &unsigned,
            &downgraded,
            &stripped,
            "",
        ] {
            assert_eq!(key.verify_id_token(refused), None, "{refused}");
        }
    }

    #[test]
    fn refuses_anything_but_one_rsa_pkcs8_pem() {
        use SigningKeyError::{Pem, Rejected};
        let good = signing_key_pem();
        let other_label = "-----BEGIN NOTE-----\nAAAA\n-----END NOTE-----\n";
        let cases = [
            ("not a pem".to_owned(), Pem),
            (pkcs1_pem(), Pem),
            (public_pem(), Pem),
            (format!("{good}{}", rsa_pem(2048)), Pem),
            (format!("{good}{}", pkcs1_pem()), Pem),
            (format!("{good}{other_label}"), Pem),
            (ec_pem(), Rejected),
            (rsa_pem(1024), Rejected),
        ];
        for (index, (pem, expected)) in cases.iter().enumerate() {
            assert_eq!(
                SigningKey::from_pem(pem).err(),
                Some(*expected),
                "case {index}"
            );
        }
    }

    #[test]
    fn debug_shows_only_the_kid() {
        let key = load(signing_key_pem());
        assert_eq!(
            format!("{key:?}"),
            format!("SigningKey {{ kid: {:?}, .. }}", key.kid())
        );
    }
}
