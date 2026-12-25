use std::fmt;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use url::{Url, form_urlencoded};
use uuid::Uuid;

use super::{AccessDenial, Callbacks};

pub const AUTHORIZATION_CODE_SECS: u32 = 60;

const MAX_OPAQUE_CHARS: usize = 2048;
const CHALLENGE_CHARS: usize = 43;

/// Parameters that must not appear twice. `client_id` and `redirect_uri` are checked apart.
const SINGLE: [&str; 11] = [
    "request",
    "request_uri",
    "response_type",
    "response_mode",
    "scope",
    "state",
    "nonce",
    "code_challenge_method",
    "code_challenge",
    "prompt",
    "max_age",
];

/// A request that must never be answered with a redirect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UntrustedRequest {
    UnknownClient,
    UnregisteredCallback,
}

impl UntrustedRequest {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UnknownClient => "unknown_client",
            Self::UnregisteredCallback => "unregistered_callback",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthorizationError {
    InvalidRequest,
    RequestNotSupported,
    RequestUriNotSupported,
    UnsupportedResponseType,
    InvalidScope,
    LoginRequired,
    ConsentRequired,
    AccountSelectionRequired,
    AccessDenied,
}

impl AuthorizationError {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidRequest => "invalid_request",
            Self::RequestNotSupported => "request_not_supported",
            Self::RequestUriNotSupported => "request_uri_not_supported",
            Self::UnsupportedResponseType => "unsupported_response_type",
            Self::InvalidScope => "invalid_scope",
            Self::LoginRequired => "login_required",
            Self::ConsentRequired => "consent_required",
            Self::AccountSelectionRequired => "account_selection_required",
            Self::AccessDenied => "access_denied",
        }
    }
}

/// A request that passed every check. `callback` is the registered string.
#[derive(Clone, PartialEq, Eq)]
pub struct AuthorizationRequest {
    pub application_id: Uuid,
    pub callback: String,
    pub state: String,
    pub nonce: Option<String>,
    pub code_challenge: [u8; 32],
    pub prompt_none: bool,
    pub max_age: Option<u32>,
}

impl fmt::Debug for AuthorizationRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthorizationRequest")
            .field("application_id", &self.application_id)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub enum AuthorizationRefusal {
    Untrusted(UntrustedRequest),
    /// Sent to the registered callback.
    Error {
        application_id: Uuid,
        callback: String,
        error: AuthorizationError,
        state: Option<String>,
    },
}

impl fmt::Debug for AuthorizationRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Untrusted(reason) => f.debug_tuple("Untrusted").field(reason).finish(),
            Self::Error {
                application_id,
                error,
                ..
            } => f
                .debug_struct("Error")
                .field("application_id", application_id)
                .field("error", error)
                .finish_non_exhaustive(),
        }
    }
}

/// The raw query of an authorization request. An empty value counts as absent.
pub struct AuthorizationQuery {
    pairs: Vec<(String, String)>,
    client_id: Uuid,
}

impl AuthorizationQuery {
    pub fn parse(raw: &str) -> Result<Self, UntrustedRequest> {
        let pairs: Vec<(String, String)> = form_urlencoded::parse(raw.as_bytes())
            .into_owned()
            .filter(|(_, value)| !value.is_empty())
            .collect();
        let client_id = once(&pairs, "client_id")
            .and_then(|raw| {
                let id = Uuid::parse_str(raw).ok()?;
                (id.to_string() == raw).then_some(id)
            })
            .ok_or(UntrustedRequest::UnknownClient)?;
        Ok(Self { pairs, client_id })
    }

    /// The application whose callbacks `validate` needs.
    pub fn client_id(&self) -> Uuid {
        self.client_id
    }

    pub fn validate(
        &self,
        callbacks: &Callbacks,
    ) -> Result<AuthorizationRequest, AuthorizationRefusal> {
        // Byte for byte, before any URL parsing.
        let callback = once(&self.pairs, "redirect_uri")
            .filter(|uri| callbacks.iter().any(|registered| registered == *uri))
            .ok_or(AuthorizationRefusal::Untrusted(
                UntrustedRequest::UnregisteredCallback,
            ))?;
        self.check(callback)
            .map_err(|error| AuthorizationRefusal::Error {
                application_id: self.client_id,
                callback: callback.to_owned(),
                error,
                state: once(&self.pairs, "state")
                    .filter(|state| is_opaque(state))
                    .map(str::to_owned),
            })
    }

    fn get(&self, name: &str) -> Option<&str> {
        self.pairs
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    /// The checks whose errors go to the callback, in order. The first failure wins.
    fn check(&self, callback: &str) -> Result<AuthorizationRequest, AuthorizationError> {
        use AuthorizationError as E;

        let repeated = |name: &&str| self.pairs.iter().filter(|(key, _)| key == name).count() > 1;
        if SINGLE.iter().any(repeated) {
            return Err(E::InvalidRequest);
        }
        if self.get("request").is_some() {
            return Err(E::RequestNotSupported);
        }
        if self.get("request_uri").is_some() {
            return Err(E::RequestUriNotSupported);
        }
        match self.get("response_type") {
            None => return Err(E::InvalidRequest),
            Some("code") => {}
            Some(_) => return Err(E::UnsupportedResponseType),
        }
        if !matches!(self.get("response_mode"), None | Some("query")) {
            return Err(E::InvalidRequest);
        }
        let openid = |scope: &str| scope.split(' ').any(|one| one == "openid");
        if !self.get("scope").is_some_and(openid) {
            return Err(E::InvalidScope);
        }
        let state = self
            .get("state")
            .filter(|state| is_opaque(state))
            .ok_or(E::InvalidRequest)?;
        if !self.get("nonce").is_none_or(is_opaque) {
            return Err(E::InvalidRequest);
        }
        if self.get("code_challenge_method") != Some("S256") {
            return Err(E::InvalidRequest);
        }
        let code_challenge = self
            .get("code_challenge")
            .filter(|raw| raw.len() == CHALLENGE_CHARS)
            .and_then(|raw| URL_SAFE_NO_PAD.decode(raw).ok())
            .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
            .ok_or(E::InvalidRequest)?;
        let prompt_none = match self.get("prompt") {
            None => false,
            Some("none") => true,
            Some("login") => return Err(E::LoginRequired),
            Some("consent") => return Err(E::ConsentRequired),
            Some("select_account") => return Err(E::AccountSelectionRequired),
            Some(_) => return Err(E::InvalidRequest),
        };
        let max_age = match self.get("max_age") {
            None => None,
            Some(raw) => {
                // `u32::from_str` accepts a leading `+`.
                let seconds: u32 = raw
                    .bytes()
                    .all(|c| c.is_ascii_digit())
                    .then(|| raw.parse().ok())
                    .flatten()
                    .ok_or(E::InvalidRequest)?;
                if seconds == 0 {
                    return Err(E::LoginRequired);
                }
                Some(seconds)
            }
        };
        Ok(AuthorizationRequest {
            application_id: self.client_id,
            callback: callback.to_owned(),
            state: state.to_owned(),
            nonce: self.get("nonce").map(str::to_owned),
            code_challenge,
            prompt_none,
            max_age,
        })
    }
}

/// What the callback receives besides `state` and `iss`.
#[derive(Clone, Copy)]
pub enum CallbackResponse<'a> {
    Code(&'a str),
    Error(AuthorizationError),
}

/// Appends to the registered callback, keeping its own query.
pub fn callback_url(
    callback: &str,
    response: CallbackResponse<'_>,
    state: Option<&str>,
    issuer: &str,
) -> Result<String, url::ParseError> {
    let mut url = Url::parse(callback)?;
    {
        let mut query = url.query_pairs_mut();
        match response {
            CallbackResponse::Code(code) => query.append_pair("code", code),
            CallbackResponse::Error(error) => query.append_pair("error", error.as_str()),
        };
        if let Some(state) = state {
            query.append_pair("state", state);
        }
        query.append_pair("iss", issuer);
    }
    Ok(url.into())
}

/// What the store decided for a well-formed request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthorizationDecision {
    Granted,
    SignInRequired,
    Denied {
        account_id: Uuid,
        denial: AccessDenial,
    },
}

fn once<'a>(pairs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    let mut values = pairs.iter().filter(|(key, _)| key == name);
    let (_, value) = values.next()?;
    values.next().is_none().then_some(value.as_str())
}

fn is_opaque(value: &str) -> bool {
    value.len() <= MAX_OPAQUE_CHARS && value.bytes().all(|c| (0x20..=0x7E).contains(&c))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLIENT: &str = "0f000000-0000-4000-8000-00000000000a";
    const CALLBACK: &str = "https://client-one.test/a/cb";
    const CHALLENGE: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";

    const VALID: [(&str, &str); 7] = [
        ("client_id", CLIENT),
        ("redirect_uri", CALLBACK),
        ("response_type", "code"),
        ("scope", "openid profile"),
        ("state", "test-state"),
        ("code_challenge_method", "S256"),
        ("code_challenge", CHALLENGE),
    ];

    fn encode(pairs: &[(&str, &str)]) -> String {
        form_urlencoded::Serializer::new(String::new())
            .extend_pairs(pairs)
            .finish()
    }

    /// The valid request with `name` replaced by `values`.
    fn with(name: &str, values: &[&str]) -> String {
        let mut pairs: Vec<(&str, &str)> = VALID
            .iter()
            .copied()
            .filter(|(key, _)| *key != name)
            .collect();
        pairs.extend(values.iter().map(|value| (name, *value)));
        encode(&pairs)
    }

    fn run(raw: &str) -> Result<AuthorizationRequest, AuthorizationRefusal> {
        let callbacks = Callbacks::parse(&[CALLBACK]).unwrap();
        AuthorizationQuery::parse(raw)
            .map_err(AuthorizationRefusal::Untrusted)?
            .validate(&callbacks)
    }

    fn refused(raw: &str) -> (AuthorizationError, Option<String>) {
        match run(raw) {
            Err(AuthorizationRefusal::Error {
                application_id,
                callback,
                error,
                state,
            }) => {
                assert_eq!(application_id.to_string(), CLIENT);
                assert_eq!(callback, CALLBACK);
                (error, state)
            }
            other => panic!("{raw}: {other:?}"),
        }
    }

    #[test]
    fn a_valid_request_keeps_its_values() {
        let request = run(&encode(&VALID)).unwrap();
        assert_eq!(request.application_id.to_string(), CLIENT);
        assert_eq!(request.callback, CALLBACK);
        assert_eq!(request.state, "test-state");
        assert_eq!(request.nonce, None);
        assert_eq!(request.code_challenge, std::array::from_fn(|i| i as u8));
        assert!(!request.prompt_none);
        assert_eq!(request.max_age, None);
        for (name, value) in [("nonce", "test-nonce"), ("prompt", "none")] {
            let request = run(&with(name, &[value])).unwrap();
            assert_eq!(request.nonce.is_some(), name == "nonce");
            assert_eq!(request.prompt_none, name == "prompt");
        }
        assert_eq!(run(&with("max_age", &["600"])).unwrap().max_age, Some(600));
        assert!(run(&with("response_mode", &["query"])).is_ok());
        assert!(run(&with("state", &[&"s".repeat(2048)])).is_ok());
        // Empty values are absent, and unknown parameters do not matter.
        let extra = "&nonce=&client_id=&request=&claims=a&claims=b&display=page";
        assert_eq!(run(&(encode(&VALID) + extra)).unwrap().nonce, None);
        let debug = format!("{request:?}");
        assert!(!debug.contains("test-state") && !debug.contains(CALLBACK));
    }

    #[test]
    fn an_untrusted_client_or_callback_is_never_redirected() {
        let unknown = Err(AuthorizationRefusal::Untrusted(
            UntrustedRequest::UnknownClient,
        ));
        let upper = CLIENT.to_uppercase();
        let simple = CLIENT.replace('-', "");
        let braced = format!("{{{CLIENT}}}");
        for values in [
            &[][..],
            &[""],
            &["not-a-client"],
            &[&upper],
            &[&simple],
            &[&braced],
            &[CLIENT, CLIENT],
        ] {
            assert_eq!(run(&with("client_id", values)), unknown, "{values:?}");
        }
        let unregistered = Err(AuthorizationRefusal::Untrusted(
            UntrustedRequest::UnregisteredCallback,
        ));
        for values in [
            &[][..],
            &[CALLBACK, CALLBACK],
            &["https://client-one.test:443/a/cb"],
            &["https://CLIENT-ONE.test/a/cb"],
            &["https://client-one.test/a/../a/cb"],
            &["https://client-one.test/a/cb/"],
            &["https://client-one.test/a/cb?x=1"],
            &["https://client-one.test/a/cb/more"],
            &["https://client-two.test/a/cb"],
        ] {
            assert_eq!(
                run(&with("redirect_uri", values)),
                unregistered,
                "{values:?}"
            );
        }
        // Wrong parameters elsewhere change nothing.
        let raw = with("redirect_uri", &[]) + "&response_type=token&request=x";
        assert_eq!(run(&raw), unregistered);
    }

    #[test]
    fn each_wrong_parameter_has_its_error() {
        use AuthorizationError as E;

        let long = "s".repeat(2049);
        let padded = format!("{CHALLENGE}=");
        let standard = format!("+{}", &CHALLENGE[1..]);
        let cases: &[(&str, &[&str], E)] = &[
            ("request", &["x"], E::RequestNotSupported),
            ("request_uri", &["x"], E::RequestUriNotSupported),
            ("response_type", &[], E::InvalidRequest),
            ("response_type", &["token"], E::UnsupportedResponseType),
            (
                "response_type",
                &["code id_token"],
                E::UnsupportedResponseType,
            ),
            ("response_mode", &["fragment"], E::InvalidRequest),
            ("scope", &[], E::InvalidScope),
            ("scope", &["profile openidx"], E::InvalidScope),
            ("state", &[], E::InvalidRequest),
            ("state", &[&long], E::InvalidRequest),
            ("state", &["a\n"], E::InvalidRequest),
            ("state", &["é"], E::InvalidRequest),
            ("nonce", &[&long], E::InvalidRequest),
            ("nonce", &["\u{7f}"], E::InvalidRequest),
            ("code_challenge_method", &[], E::InvalidRequest),
            ("code_challenge_method", &["plain"], E::InvalidRequest),
            ("code_challenge", &[], E::InvalidRequest),
            ("code_challenge", &[&CHALLENGE[1..]], E::InvalidRequest),
            ("code_challenge", &[&padded], E::InvalidRequest),
            ("code_challenge", &[&standard], E::InvalidRequest),
            ("prompt", &["login"], E::LoginRequired),
            ("prompt", &["consent"], E::ConsentRequired),
            ("prompt", &["select_account"], E::AccountSelectionRequired),
            ("prompt", &["none login"], E::InvalidRequest),
            ("max_age", &["-1"], E::InvalidRequest),
            ("max_age", &["+5"], E::InvalidRequest),
            ("max_age", &["4294967296"], E::InvalidRequest),
            ("max_age", &["0"], E::LoginRequired),
        ];
        for (name, values, error) in cases {
            let raw = with(name, values);
            let state = (*name != "state").then(|| "test-state".to_owned());
            assert_eq!(refused(&raw), (*error, state), "{raw}");
        }
        for name in SINGLE {
            let raw = with(name, &["code", "code"]);
            let state = (name != "state").then(|| "test-state".to_owned());
            assert_eq!(refused(&raw), (E::InvalidRequest, state), "{raw}");
        }
    }

    #[test]
    fn the_first_failing_check_wins() {
        use AuthorizationError as E;

        let mut pairs: Vec<(&str, &str)> = VALID[..2].to_vec();
        pairs.extend([("max_age", "0"), ("prompt", "login")]);
        let mut expect = |add: Option<(&'static str, &'static str)>, error: E| {
            pairs.extend(add);
            assert_eq!(refused(&encode(&pairs)).0, error, "{pairs:?}");
        };
        expect(None, E::InvalidRequest);
        expect(Some(("response_type", "code")), E::InvalidScope);
        expect(Some(("scope", "openid")), E::InvalidRequest);
        expect(Some(("state", "s")), E::InvalidRequest);
        expect(Some(("code_challenge_method", "S256")), E::InvalidRequest);
        expect(Some(("code_challenge", CHALLENGE)), E::LoginRequired);
        expect(Some(("response_mode", "form_post")), E::InvalidRequest);
        expect(Some(("request_uri", "x")), E::RequestUriNotSupported);
        expect(Some(("request", "x")), E::RequestNotSupported);
        expect(Some(("scope", "openid")), E::InvalidRequest);
    }

    #[test]
    fn the_callback_url_keeps_its_query_and_the_exact_state() {
        let state = "a&b=c+d%20 e\"f'";
        let url = callback_url(
            "https://client-one.test/cb?tenant=one",
            CallbackResponse::Code("test-code"),
            Some(state),
            "https://id.kauth.test",
        )
        .unwrap();
        let parsed = Url::parse(&url).unwrap();
        let pairs: Vec<(String, String)> = parsed.query_pairs().into_owned().collect();
        let expected = [
            ("tenant", "one"),
            ("code", "test-code"),
            ("state", state),
            ("iss", "https://id.kauth.test"),
        ]
        .map(|(key, value)| (key.to_owned(), value.to_owned()));
        assert_eq!(pairs, expected);
        let error = CallbackResponse::Error(AuthorizationError::AccessDenied);
        assert_eq!(
            callback_url(CALLBACK, error, None, "https://id.kauth.test").unwrap(),
            format!("{CALLBACK}?error=access_denied&iss=https%3A%2F%2Fid.kauth.test")
        );
    }
}
