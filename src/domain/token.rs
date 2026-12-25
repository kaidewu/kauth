use std::fmt;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use sha2::{Digest, Sha256};
use url::form_urlencoded;
use uuid::Uuid;

use super::BrowserToken;

/// Lifetime of an ID token, counted from the authorization decision.
pub const APPLICATION_ACCESS_SECS: u32 = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExchangeRejection {
    UnknownCode,
    CodeUsed,
    CodeExpired,
    CallbackMismatch,
    VerifierMismatch,
    SessionEnded,
}

impl ExchangeRejection {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UnknownCode => "unknown_code",
            Self::CodeUsed => "code_used",
            Self::CodeExpired => "code_expired",
            Self::CallbackMismatch => "callback_mismatch",
            Self::VerifierMismatch => "verifier_mismatch",
            Self::SessionEnded => "session_ended",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenError {
    InvalidRequest,
    InvalidClient,
    InvalidGrant,
    UnsupportedGrantType,
}

impl TokenError {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidRequest => "invalid_request",
            Self::InvalidClient => "invalid_client",
            Self::InvalidGrant => "invalid_grant",
            Self::UnsupportedGrantType => "unsupported_grant_type",
        }
    }
}

/// Parameters that must not appear twice.
const SINGLE: [&str; 6] = [
    "grant_type",
    "code",
    "redirect_uri",
    "code_verifier",
    "client_id",
    "client_secret",
];

/// A well-formed `authorization_code` request. An empty value counts as absent.
pub struct TokenRequest {
    /// `None` when a code is present but malformed.
    pub code: Option<BrowserToken>,
    pub callback: String,
    pub challenge: [u8; 32],
}

impl TokenRequest {
    /// `application_id` is the authenticated client.
    pub fn parse(body: &[u8], application_id: Uuid) -> Result<Self, TokenError> {
        let pairs: Vec<(String, String)> = form_urlencoded::parse(body)
            .into_owned()
            .filter(|(_, value)| !value.is_empty())
            .collect();
        let get = |name: &str| {
            pairs
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.as_str())
        };
        let repeated = |name: &&str| pairs.iter().filter(|(key, _)| key == name).count() > 1;
        let foreign = |id: &str| id != application_id.to_string();
        if SINGLE.iter().any(repeated)
            || get("client_secret").is_some()
            || get("client_id").is_some_and(foreign)
        {
            return Err(TokenError::InvalidRequest);
        }
        match get("grant_type") {
            None => return Err(TokenError::InvalidRequest),
            Some("authorization_code") => {}
            Some(_) => return Err(TokenError::UnsupportedGrantType),
        }
        let required = |name| get(name).ok_or(TokenError::InvalidRequest);
        Ok(Self {
            code: BrowserToken::parse(required("code")?),
            callback: required("redirect_uri")?.to_owned(),
            challenge: Sha256::digest(required("code_verifier")?.as_bytes()).into(),
        })
    }
}

impl fmt::Debug for TokenRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TokenRequest { .. }")
    }
}

/// What an ID token states. Times are Unix seconds of the database clock.
#[derive(Clone, PartialEq, Eq)]
pub struct IdentityGrant {
    pub account_id: Uuid,
    pub nonce: Option<String>,
    pub issued_at: i64,
    pub expires_at: i64,
    pub auth_time: i64,
}

impl fmt::Debug for IdentityGrant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IdentityGrant")
            .field("account_id", &self.account_id)
            .finish_non_exhaustive()
    }
}

/// `client_secret_basic` credentials.
pub struct ClientCredentials {
    pub application_id: Uuid,
    pub secret: BrowserToken,
}

impl ClientCredentials {
    /// Parses the value of an `Authorization` header.
    pub fn parse(header: &str) -> Option<Self> {
        let (scheme, encoded) = header.split_once(' ')?;
        if !scheme.eq_ignore_ascii_case("basic") {
            return None;
        }
        let decoded = String::from_utf8(STANDARD.decode(encoded.trim_matches(' ')).ok()?).ok()?;
        let (id, secret) = decoded.split_once(':')?;
        let id = form_decode(id)?;
        let application_id = Uuid::parse_str(&id).ok()?;
        if application_id.to_string() != id {
            return None;
        }
        let secret = BrowserToken::parse(&form_decode(secret)?)?;
        Some(Self {
            application_id,
            secret,
        })
    }
}

/// Refuses `=` and `&`, which would end the value early.
fn form_decode(half: &str) -> Option<String> {
    if half.contains(['=', '&']) {
        return None;
    }
    let (value, _) = form_urlencoded::parse(half.as_bytes()).next()?;
    Some(value.into_owned())
}

impl fmt::Debug for ClientCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientCredentials")
            .field("application_id", &self.application_id)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLIENT: &str = "0f000000-0000-4000-8000-00000000000a";

    fn client() -> Uuid {
        Uuid::parse_str(CLIENT).unwrap()
    }

    fn basic(pair: &str) -> String {
        format!("Basic {}", STANDARD.encode(pair))
    }

    #[test]
    fn credentials_are_form_decoded_after_base64() {
        let secret = "ab".repeat(32);
        let encoded_id = CLIENT.replace('-', "%2D");
        for header in [
            basic(&format!("{CLIENT}:{secret}")),
            basic(&format!("{encoded_id}:{secret}")),
            basic(&format!("{CLIENT}:{secret}")).replace("Basic", "bASIC"),
        ] {
            let parsed = ClientCredentials::parse(&header).unwrap();
            assert_eq!(parsed.application_id, client());
            assert_eq!(parsed.secret.expose(), secret);
            assert!(!format!("{parsed:?}").contains(&secret));
        }
        let upper = CLIENT.to_uppercase();
        for bad in [
            String::new(),
            "Basic ***".to_owned(),
            basic(&format!("{CLIENT}:{secret}")).replace("Basic", "Bearer"),
            basic(CLIENT),
            basic(&format!("{upper}:{secret}")),
            basic(&format!("{CLIENT}:{}", &secret[1..])),
            basic(&format!("{CLIENT}:{secret}&x")),
            basic(&format!("{CLIENT}=:{secret}")),
            basic(&format!(":{secret}")),
            basic(&format!("{CLIENT}:")),
        ] {
            assert!(ClientCredentials::parse(&bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn a_token_request_is_checked_in_order() {
        use TokenError as E;

        let code = "cd".repeat(32);
        let valid = format!(
            "grant_type=authorization_code&code={code}&redirect_uri=https%3A%2F%2Fa.test%2Fcb\
             &code_verifier=test-verifier&client_id={CLIENT}&client_id=&extra=1&extra=2"
        );
        let parse = |body: &str| TokenRequest::parse(body.as_bytes(), client());
        let request = parse(&valid).unwrap();
        assert_eq!(request.code.as_ref().map(BrowserToken::expose), Some(code));
        assert_eq!(request.callback, "https://a.test/cb");
        assert_eq!(
            request.challenge,
            <[u8; 32]>::from(Sha256::digest("test-verifier"))
        );
        let malformed = "grant_type=authorization_code&code=x&redirect_uri=a&code_verifier=b";
        assert!(parse(malformed).unwrap().code.is_none());

        let other = Uuid::nil();
        for (body, error) in [
            (format!("{valid}&code=x"), E::InvalidRequest),
            (format!("{valid}&grant_type=password"), E::InvalidRequest),
            (format!("{valid}&client_secret=x"), E::InvalidRequest),
            (
                format!("client_id={other}&grant_type=password"),
                E::InvalidRequest,
            ),
            (String::new(), E::InvalidRequest),
            ("grant_type=password".to_owned(), E::UnsupportedGrantType),
            (malformed.replace("code=x", "code="), E::InvalidRequest),
            (malformed.replace("redirect_uri=a", ""), E::InvalidRequest),
            (malformed.replace("code_verifier=b", ""), E::InvalidRequest),
        ] {
            assert_eq!(parse(&body).err(), Some(error), "{body}");
        }
    }
}
