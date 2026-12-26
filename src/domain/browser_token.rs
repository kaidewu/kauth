use std::fmt;

use sha2::{Digest, Sha256};

const LEN: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenPurpose {
    Session,
    SignInCeremony,
    ClientSecret,
    AuthorizationCode,
    RefreshToken,
}

impl TokenPurpose {
    fn label(self) -> &'static [u8] {
        match self {
            Self::Session => b"kauth-session-token-v1",
            Self::SignInCeremony => b"kauth-sign-in-ceremony-token-v1",
            Self::ClientSecret => b"kauth-client-secret-v1",
            Self::AuthorizationCode => b"kauth-authorization-code-v1",
            Self::RefreshToken => b"kauth-refresh-token-v1",
        }
    }
}

/// A secret held by a browser in a cookie or by an application backend. Only its hash is stored.
pub struct BrowserToken([u8; LEN]);

impl BrowserToken {
    pub fn generate() -> Result<Self, getrandom::Error> {
        let mut bytes = [0u8; LEN];
        getrandom::fill(&mut bytes)?;
        Ok(Self(bytes))
    }

    pub fn parse(raw: &str) -> Option<Self> {
        let digit = |c: u8| match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            _ => None,
        };
        if raw.len() != LEN * 2 {
            return None;
        }
        let mut bytes = [0u8; LEN];
        for (byte, pair) in bytes.iter_mut().zip(raw.as_bytes().as_chunks::<2>().0) {
            *byte = digit(pair[0])? << 4 | digit(pair[1])?;
        }
        Some(Self(bytes))
    }

    pub fn expose(&self) -> String {
        self.0.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    pub fn hash(&self, purpose: TokenPurpose) -> [u8; 32] {
        Sha256::new()
            .chain_update(purpose.label())
            .chain_update(self.0)
            .finalize()
            .into()
    }
}

impl fmt::Debug for BrowserToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_differs() {
        let first = BrowserToken::generate().unwrap();
        let second = BrowserToken::generate().unwrap();
        assert_eq!(first.expose().len(), 64);
        assert_ne!(first.expose(), second.expose());
        let parsed = BrowserToken::parse(&first.expose()).unwrap();
        assert_eq!(parsed.expose(), first.expose());
    }

    #[test]
    fn accepts_only_64_lowercase_hex_characters() {
        let valid = "0f".repeat(32);
        assert_eq!(BrowserToken::parse(&valid).unwrap().expose(), valid);
        for bad in [
            "",
            &valid[1..],
            &format!("{valid}0"),
            &valid.to_uppercase(),
            &format!("+f{}", &valid[2..]),
            &format!("é{}", &valid[2..]),
        ] {
            assert!(BrowserToken::parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn purpose_separates_hashes_and_debug_is_redacted() {
        let token = BrowserToken::parse(&"ab".repeat(32)).unwrap();
        let hashes = [
            TokenPurpose::Session,
            TokenPurpose::SignInCeremony,
            TokenPurpose::ClientSecret,
            TokenPurpose::AuthorizationCode,
            TokenPurpose::RefreshToken,
        ]
        .map(|purpose| token.hash(purpose));
        for (index, hash) in hashes.iter().enumerate() {
            assert!(!hashes[index + 1..].contains(hash));
        }
        assert_eq!(format!("{token:?}"), "[redacted]");
    }
}
