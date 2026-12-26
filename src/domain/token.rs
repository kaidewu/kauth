use std::fmt;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use sha2::{Digest, Sha256};
use url::form_urlencoded;
use uuid::Uuid;

use super::{BrowserToken, Email, GroupName, SESSION_ABSOLUTE_SECS, Scopes, Username};

/// Lifetime of an ID token, counted from the decision.
pub const APPLICATION_ACCESS_SECS: u32 = 300;

/// Twice the absolute age: a refusal after the session ended still finds its account.
pub const REFRESH_TOKEN_KEPT_SECS: u32 = 2 * SESSION_ABSOLUTE_SECS;

/// At most one event for unknown refresh tokens of one application in this time.
pub const UNKNOWN_TOKEN_EVENT_SECS: u32 = 60 * 60;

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
pub enum RenewalRejection {
    UnknownToken,
    SessionEnded,
    ScopeNotGranted,
}

impl RenewalRejection {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UnknownToken => "unknown_token",
            Self::SessionEnded => "session_ended",
            Self::ScopeNotGranted => "scope_not_granted",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenError {
    InvalidRequest,
    InvalidClient,
    InvalidGrant,
    InvalidScope,
    UnsupportedGrantType,
}

impl TokenError {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidRequest => "invalid_request",
            Self::InvalidClient => "invalid_client",
            Self::InvalidGrant => "invalid_grant",
            Self::InvalidScope => "invalid_scope",
            Self::UnsupportedGrantType => "unsupported_grant_type",
        }
    }
}

/// Parameters that must not appear twice.
const SINGLE: [&str; 8] = [
    "grant_type",
    "code",
    "redirect_uri",
    "code_verifier",
    "refresh_token",
    "scope",
    "client_id",
    "client_secret",
];

/// A well-formed request of either grant. An empty value counts as absent, and the parameters of
/// the other grant are ignored.
#[derive(Debug)]
pub enum GrantRequest {
    Code(TokenRequest),
    Renewal(RenewalRequest),
}

/// A well-formed `authorization_code` request.
pub struct TokenRequest {
    /// `None` when a code is present but malformed.
    pub code: Option<BrowserToken>,
    pub callback: String,
    pub challenge: [u8; 32],
}

/// A well-formed `refresh_token` request.
pub struct RenewalRequest {
    /// `None` when a token is present but malformed.
    pub token: Option<BrowserToken>,
    pub scope: Option<String>,
}

impl fmt::Debug for RenewalRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RenewalRequest { .. }")
    }
}

impl GrantRequest {
    /// `client` is already authenticated.
    pub fn parse(body: &[u8], client: &ClientCredentials) -> Result<Self, TokenError> {
        let pairs = form_pairs(body);
        let get = |name: &str| {
            pairs
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.as_str())
        };
        let repeated = |name: &&str| pairs.iter().filter(|(key, _)| key == name).count() > 1;
        let foreign = |id: &str| id != client.application_id.to_string();
        let two_methods =
            client.method == ClientAuthentication::Basic && get("client_secret").is_some();
        if SINGLE.iter().any(repeated) || two_methods || get("client_id").is_some_and(foreign) {
            return Err(TokenError::InvalidRequest);
        }
        let required = |name| get(name).ok_or(TokenError::InvalidRequest);
        match get("grant_type") {
            None => Err(TokenError::InvalidRequest),
            Some("authorization_code") => Ok(Self::Code(TokenRequest {
                code: BrowserToken::parse(required("code")?),
                callback: required("redirect_uri")?.to_owned(),
                challenge: Sha256::digest(required("code_verifier")?.as_bytes()).into(),
            })),
            Some("refresh_token") => Ok(Self::Renewal(RenewalRequest {
                token: BrowserToken::parse(required("refresh_token")?),
                scope: get("scope").map(str::to_owned),
            })),
            Some(_) => Err(TokenError::UnsupportedGrantType),
        }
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
    pub session_id: Uuid,
    pub scopes: Scopes,
    pub username: Username,
    pub email: Option<Email>,
    pub groups: Vec<GroupName>,
}

impl fmt::Debug for IdentityGrant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IdentityGrant")
            .field("account_id", &self.account_id)
            .finish_non_exhaustive()
    }
}

/// How the client sent its secret. A request must use only one method.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientAuthentication {
    Basic,
    Post,
}

pub struct ClientCredentials {
    pub application_id: Uuid,
    pub secret: BrowserToken,
    pub method: ClientAuthentication,
}

impl ClientCredentials {
    /// `client_secret_basic`: the value of an `Authorization` header.
    pub fn from_header(header: &str) -> Option<Self> {
        let (scheme, encoded) = header.split_once(' ')?;
        if !scheme.eq_ignore_ascii_case("basic") {
            return None;
        }
        let decoded = String::from_utf8(STANDARD.decode(encoded.trim_matches(' ')).ok()?).ok()?;
        let (id, secret) = decoded.split_once(':')?;
        Self::new(
            &form_decode(id)?,
            &form_decode(secret)?,
            ClientAuthentication::Basic,
        )
    }

    /// `client_secret_post`: `client_id` and `client_secret`, once each, in a form body.
    pub fn from_form(body: &[u8]) -> Option<Self> {
        let pairs = form_pairs(body);
        let once = |name: &str| {
            let mut values = pairs.iter().filter(|(key, _)| key == name);
            match (values.next(), values.next()) {
                (Some((_, value)), None) => Some(value.as_str()),
                _ => None,
            }
        };
        Self::new(
            once("client_id")?,
            once("client_secret")?,
            ClientAuthentication::Post,
        )
    }

    fn new(id: &str, secret: &str, method: ClientAuthentication) -> Option<Self> {
        let application_id = Uuid::parse_str(id).ok()?;
        if application_id.to_string() != id {
            return None;
        }
        Some(Self {
            application_id,
            secret: BrowserToken::parse(secret)?,
            method,
        })
    }
}

/// An empty value counts as absent.
fn form_pairs(body: &[u8]) -> Vec<(String, String)> {
    form_urlencoded::parse(body)
        .into_owned()
        .filter(|(_, value)| !value.is_empty())
        .collect()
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
            .field("method", &self.method)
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
            let parsed = ClientCredentials::from_header(&header).unwrap();
            assert_eq!(parsed.application_id, client());
            assert_eq!(parsed.method, ClientAuthentication::Basic);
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
            assert!(ClientCredentials::from_header(&bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn form_credentials_need_one_id_and_one_secret() {
        let secret = "ab".repeat(32);
        let valid = format!("client_id={CLIENT}&client_secret={secret}");
        for body in [valid.clone(), format!("{valid}&client_secret=&code=x")] {
            let parsed = ClientCredentials::from_form(body.as_bytes()).unwrap();
            assert_eq!(parsed.application_id, client());
            assert_eq!(parsed.secret.expose(), secret);
            assert_eq!(parsed.method, ClientAuthentication::Post);
            assert!(!format!("{parsed:?}").contains(&secret));
        }
        for bad in [
            String::new(),
            format!("client_id={CLIENT}"),
            format!("client_secret={secret}"),
            format!("{valid}&client_id={CLIENT}"),
            format!("{valid}&client_secret={secret}"),
            valid.replace(CLIENT, &CLIENT.to_uppercase()),
            valid.replace(&secret, &secret[1..]),
        ] {
            assert!(
                ClientCredentials::from_form(bad.as_bytes()).is_none(),
                "{bad}"
            );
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
        let secret = "ab".repeat(32);
        let by_header =
            ClientCredentials::from_header(&basic(&format!("{CLIENT}:{secret}"))).unwrap();
        let parse = |body: &str| GrantRequest::parse(body.as_bytes(), &by_header);
        let code_request = |body: &str| match parse(body).unwrap() {
            GrantRequest::Code(request) => request,
            GrantRequest::Renewal(request) => panic!("{request:?}"),
        };
        let request = code_request(&valid);
        assert_eq!(request.code.as_ref().map(BrowserToken::expose), Some(code));
        assert_eq!(request.callback, "https://a.test/cb");
        assert_eq!(
            request.challenge,
            <[u8; 32]>::from(Sha256::digest("test-verifier"))
        );
        let malformed = "grant_type=authorization_code&code=x&redirect_uri=a&code_verifier=b";
        assert!(code_request(malformed).code.is_none());

        let posted = format!("{valid}&client_secret={secret}");
        let by_form = ClientCredentials::from_form(posted.as_bytes()).unwrap();
        assert!(GrantRequest::parse(posted.as_bytes(), &by_form).is_ok());

        let token = "ef".repeat(32);
        let renewal = |body: &str| match parse(body).unwrap() {
            GrantRequest::Renewal(request) => request,
            GrantRequest::Code(request) => panic!("{request:?}"),
        };
        let valid_renewal =
            format!("grant_type=refresh_token&refresh_token={token}&scope=openid+canary-scope");
        let request = renewal(&valid_renewal);
        assert_eq!(
            request.token.as_ref().map(BrowserToken::expose),
            Some(token.clone())
        );
        assert_eq!(request.scope.as_deref(), Some("openid canary-scope"));
        let printed = format!("{:?}", parse(&valid_renewal).unwrap());
        assert!(
            !printed.contains(&token) && !printed.contains("canary"),
            "{printed}"
        );
        let plain = renewal("grant_type=refresh_token&refresh_token=x&scope=&code=y");
        assert!(plain.token.is_none() && plain.scope.is_none());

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
            (format!("{valid}&scope=a&scope=a"), E::InvalidRequest),
            (
                format!("{valid}&refresh_token=a&refresh_token=a"),
                E::InvalidRequest,
            ),
            ("grant_type=refresh_token".to_owned(), E::InvalidRequest),
            (
                "grant_type=refresh_token&refresh_token=".to_owned(),
                E::InvalidRequest,
            ),
            ("refresh_token=a".to_owned(), E::InvalidRequest),
            (
                format!("{valid_renewal}&refresh_token={token}"),
                E::InvalidRequest,
            ),
            (format!("{valid_renewal}&scope=openid"), E::InvalidRequest),
            (format!("{valid_renewal}&code=a&code=a"), E::InvalidRequest),
            (
                format!("{valid_renewal}&redirect_uri=a&redirect_uri=a"),
                E::InvalidRequest,
            ),
        ] {
            assert_eq!(parse(&body).err(), Some(error), "{body}");
        }
    }
}
