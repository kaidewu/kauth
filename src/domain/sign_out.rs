//! Sign-out asked for by an application (OpenID Connect RP-Initiated Logout 1.0).

use std::fmt;

use url::form_urlencoded;
use uuid::Uuid;

use super::authorization::is_opaque;
use super::{SignOutAddress, Username};

/// Larger requests do not fit, in base64url, under the body limit of the call that acts on them.
pub const MAX_SIGN_OUT_REQUEST_BYTES: usize = 11 * 1024;

/// The known parameters of a request. An empty value counts as absent, an unknown one is ignored.
#[derive(Default)]
pub struct SignOutRequest {
    pub id_token: Option<String>,
    client_id: Option<String>,
    return_to: Option<String>,
    state: Option<String>,
    /// Too long, or a known parameter is repeated.
    flawed: bool,
}

impl SignOutRequest {
    /// Never fails: a flawed request still lets the person sign out.
    pub fn parse(raw: &[u8]) -> Self {
        let mut request = Self::default();
        if raw.len() > MAX_SIGN_OUT_REQUEST_BYTES {
            request.flawed = true;
            return request;
        }
        for (name, value) in form_urlencoded::parse(raw) {
            let slot = match &*name {
                "id_token_hint" => &mut request.id_token,
                "client_id" => &mut request.client_id,
                "post_logout_redirect_uri" => &mut request.return_to,
                "state" => &mut request.state,
                _ => continue,
            };
            if !value.is_empty() && slot.replace(value.into_owned()).is_some() {
                request.flawed = true;
            }
        }
        request
    }

    /// Which application the request names and which address it may ask for. `hint` is what
    /// `id_token` proved: `None` when it did not verify.
    pub fn resolve(&self, hint: Option<IdTokenHint>) -> SignOutClaim {
        if self.flawed {
            return SignOutClaim::default();
        }
        let named = self.client_id.as_deref().and_then(|raw| {
            let id = Uuid::parse_str(raw).ok()?;
            (id.to_string() == raw).then_some(id)
        });
        let (application_id, hint, may_return) = match (&self.id_token, hint) {
            (None, _) => (named, None, true),
            (Some(_), None) => (None, None, false),
            (Some(_), Some(hint)) => {
                let agrees = self.client_id.is_none() || named == Some(hint.application_id);
                (Some(hint.application_id), Some(hint), agrees)
            }
        };
        let may_return =
            may_return && application_id.is_some() && self.state().is_none_or(is_opaque);
        SignOutClaim {
            application_id,
            hint,
            return_to: self.return_to.clone().filter(|_| may_return),
        }
    }

    pub fn state(&self) -> Option<&str> {
        self.state.as_deref()
    }
}

impl fmt::Debug for SignOutRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

/// The claims of an ID token this issuer signed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdTokenHint {
    pub application_id: Uuid,
    pub account_id: Uuid,
    pub session_id: Uuid,
}

/// What a request claims, before the store checks it against the session and the application.
#[derive(Default, Clone, PartialEq, Eq)]
pub struct SignOutClaim {
    pub application_id: Option<Uuid>,
    pub hint: Option<IdTokenHint>,
    /// The address asked for, not yet compared with the registered ones.
    pub return_to: Option<String>,
}

impl fmt::Debug for SignOutClaim {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignOutDecision {
    /// A live session without proof that this request is about it. Nothing changed.
    Confirm { username: Username },
    /// `proven` tells whether an ID token named an existing application.
    SignedOut {
        ended: bool,
        proven: bool,
        return_to: Option<SignOutAddress>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP: &str = "0f000000-0000-4000-8000-00000000000a";
    const OTHER: &str = "0f000000-0000-4000-8000-00000000000b";
    const BACK: &str = "https://client-one.test/bye";

    fn hint() -> IdTokenHint {
        IdTokenHint {
            application_id: Uuid::parse_str(APP).unwrap(),
            account_id: Uuid::from_u128(1),
            session_id: Uuid::from_u128(2),
        }
    }

    fn encoded(pairs: &[(&str, &str)]) -> String {
        form_urlencoded::Serializer::new(String::new())
            .extend_pairs(pairs)
            .finish()
    }

    /// (application, carries the hint, may return)
    fn claim(
        pairs: &[(&str, &str)],
        verified: Option<IdTokenHint>,
    ) -> (Option<String>, bool, bool) {
        let raw = encoded(&[pairs, &[("post_logout_redirect_uri", BACK)]].concat());
        let claim = SignOutRequest::parse(raw.as_bytes()).resolve(verified);
        assert!(claim.return_to.as_deref().is_none_or(|back| back == BACK));
        (
            claim.application_id.map(|id| id.to_string()),
            claim.hint.is_some(),
            claim.return_to.is_some(),
        )
    }

    #[test]
    fn names_the_application_and_decides_whether_to_return() {
        let app = || Some(APP.to_owned());
        let token = ("id_token_hint", "token");
        // A valid token, with `client_id` equal or absent.
        assert_eq!(claim(&[token], Some(hint())), (app(), true, true));
        let equal = [token, ("client_id", APP)];
        assert_eq!(claim(&equal, Some(hint())), (app(), true, true));
        // A valid token with another or a malformed `client_id`.
        let upper = APP.to_uppercase();
        for other in [OTHER, "x", &upper] {
            let pairs = [token, ("client_id", other)];
            assert_eq!(claim(&pairs, Some(hint())), (app(), true, false), "{other}");
        }
        // A token that did not verify.
        assert_eq!(claim(&[token], None), (None, false, false));
        assert_eq!(claim(&equal, None), (None, false, false));
        // No token.
        assert_eq!(claim(&[("client_id", APP)], None), (app(), false, true));
        assert_eq!(claim(&[("client_id", "x")], None), (None, false, false));
        // A hint without a token in the request proves nothing.
        assert_eq!(
            claim(&[("client_id", APP)], Some(hint())),
            (app(), false, true)
        );
        assert_eq!(claim(&[], None), (None, false, false));
    }

    #[test]
    fn a_repeated_known_parameter_or_a_long_request_claims_nothing() {
        let nothing = (None, false, false);
        for name in ["id_token_hint", "client_id", "post_logout_redirect_uri"] {
            let pairs = [
                ("id_token_hint", "token"),
                ("client_id", APP),
                (name, APP),
                (name, APP),
            ];
            assert_eq!(claim(&pairs, Some(hint())), nothing, "{name}");
        }
        let states = [("client_id", APP), ("state", "a"), ("state", "a")];
        assert_eq!(claim(&states, None), nothing);
        // Unknown ones are ignored, and an empty value counts as absent.
        let pairs = [
            ("client_id", APP),
            ("client_id", ""),
            ("x", "1"),
            ("x", "2"),
        ];
        assert_eq!(claim(&pairs, None), (Some(APP.to_owned()), false, true));

        let sized = |len: usize| {
            let base = format!("client_id={APP}&x=");
            format!("{base}{}", "a".repeat(len - base.len()))
        };
        let parsed = |len| SignOutRequest::parse(sized(len).as_bytes()).resolve(None);
        assert!(parsed(MAX_SIGN_OUT_REQUEST_BYTES).application_id.is_some());
        assert_eq!(
            parsed(MAX_SIGN_OUT_REQUEST_BYTES + 1),
            SignOutClaim::default()
        );
    }

    #[test]
    fn a_state_that_is_not_opaque_forbids_the_return() {
        for state in ["a\nb", "é", &"a".repeat(4096)] {
            let pairs = [("client_id", APP), ("state", state)];
            assert_eq!(claim(&pairs, None), (Some(APP.to_owned()), false, false));
        }
        let raw = encoded(&[("state", "a&b=c +%")]);
        let request = SignOutRequest::parse(raw.as_bytes());
        assert_eq!(request.state(), Some("a&b=c +%"));
    }

    #[test]
    fn debug_shows_no_token_state_or_address() {
        let raw = encoded(&[
            ("id_token_hint", "secret-token"),
            ("state", "secret-state"),
            ("post_logout_redirect_uri", BACK),
        ]);
        let request = SignOutRequest::parse(raw.as_bytes());
        let debug = format!("{request:?} {:?}", request.resolve(Some(hint())));
        assert_eq!(debug, "[redacted] [redacted]");
    }
}
