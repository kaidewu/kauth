use std::fmt;

use url::Url;
use uuid::Uuid;

use super::account::normalize_name;
use super::{AccountRejection, ThemeRef};

const MAX_CALLBACK_BYTES: usize = 512;
const MAX_CALLBACKS: usize = 10;
const MAX_SIGN_OUT_ADDRESSES: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("invalid application name")]
pub struct ApplicationNameError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("invalid callback")]
pub struct CallbackError;

#[derive(Clone, PartialEq, Eq)]
pub struct ApplicationName(String);

impl ApplicationName {
    pub fn parse(raw: &str) -> Result<Self, ApplicationNameError> {
        normalize_name(raw).map(Self).ok_or(ApplicationNameError)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ApplicationName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

/// An exact redirect address. Kept as received, because it is compared byte for byte.
#[derive(Clone, PartialEq, Eq)]
pub struct Callback(String);

impl Callback {
    pub fn parse(raw: &str) -> Result<Self, CallbackError> {
        parse_https(raw)
            .filter(|url| url.as_str() == raw)
            .map(|_| Self(raw.to_owned()))
            .ok_or(CallbackError)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Callback {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

/// 1 to 10 distinct callbacks, in the order given.
#[derive(Clone, PartialEq, Eq)]
pub struct Callbacks(Vec<Callback>);

impl Callbacks {
    pub fn parse<S: AsRef<str>>(raw: &[S]) -> Result<Self, CallbackError> {
        if raw.is_empty() || raw.len() > MAX_CALLBACKS {
            return Err(CallbackError);
        }
        let mut callbacks = Vec::with_capacity(raw.len());
        for value in raw {
            let callback = Callback::parse(value.as_ref())?;
            if callbacks.contains(&callback) {
                return Err(CallbackError);
            }
            callbacks.push(callback);
        }
        Ok(Self(callbacks))
    }

    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(Callback::as_str)
    }
}

impl fmt::Debug for Callbacks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

/// What the authorization endpoint reads about an application.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplicationEntry {
    pub callbacks: Callbacks,
    /// Its own theme, else the default, with the published version of a stored one.
    pub theme: ThemeRef,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("invalid sign-out address")]
pub struct SignOutAddressError;

/// Where an application may receive a person after sign-out. Kept as received.
#[derive(Clone, PartialEq, Eq)]
pub struct SignOutAddress(String);

impl SignOutAddress {
    /// The rules of a callback, plus the bare address without its slash.
    pub fn parse(raw: &str) -> Result<Self, SignOutAddressError> {
        parse_https(raw)
            .filter(|url| {
                url.as_str() == raw
                    || (url.path() == "/"
                        && url.query().is_none()
                        && url.as_str().strip_suffix('/') == Some(raw))
            })
            .map(|_| Self(raw.to_owned()))
            .ok_or(SignOutAddressError)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The address to send the browser to. Without a `state` it is exactly the registered one.
    pub fn with_state(&self, state: Option<&str>) -> Result<String, url::ParseError> {
        let Some(state) = state else {
            return Ok(self.0.clone());
        };
        let mut url = Url::parse(&self.0)?;
        url.query_pairs_mut().append_pair("state", state);
        Ok(url.into())
    }
}

impl fmt::Debug for SignOutAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

/// 0 to 10 distinct sign-out addresses, in the order given.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SignOutAddresses(Vec<SignOutAddress>);

impl SignOutAddresses {
    pub fn parse<S: AsRef<str>>(raw: &[S]) -> Result<Self, SignOutAddressError> {
        if raw.len() > MAX_SIGN_OUT_ADDRESSES {
            return Err(SignOutAddressError);
        }
        let mut addresses = Vec::with_capacity(raw.len());
        for value in raw {
            let address = SignOutAddress::parse(value.as_ref())?;
            if addresses.contains(&address) {
                return Err(SignOutAddressError);
            }
            addresses.push(address);
        }
        Ok(Self(addresses))
    }

    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(SignOutAddress::as_str)
    }

    /// The registered address equal to `raw` byte for byte.
    pub fn find(&self, raw: &str) -> Option<&SignOutAddress> {
        self.0.iter().find(|address| address.as_str() == raw)
    }
}

impl fmt::Debug for SignOutAddresses {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

/// An HTTPS URL without user information or fragment, in a text short enough to store.
fn parse_https(raw: &str) -> Option<Url> {
    // `url` accepts `*` in a host.
    if raw.len() > MAX_CALLBACK_BYTES || raw.contains('*') {
        return None;
    }
    Url::parse(raw).ok().filter(|url| {
        url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none()
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Application {
    pub id: Uuid,
    pub name: ApplicationName,
    pub callbacks: Callbacks,
    pub sign_out_addresses: SignOutAddresses,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplicationRejection {
    NameTaken,
    UnknownApplication,
    UnknownGroup,
    Account(AccountRejection),
}

/// Why an account may not enter an application.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessDenial {
    AccountNotActive,
    NoAllowedGroup,
    /// Answered as for an unknown application, and never audited.
    UnknownApplication,
}

impl AccessDenial {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AccountNotActive => "not_active",
            Self::NoAllowedGroup => "no_allowed_group",
            Self::UnknownApplication => "unknown_application",
        }
    }
}

impl ApplicationRejection {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NameTaken => "application_name_taken",
            Self::UnknownApplication => "unknown_application",
            Self::UnknownGroup => "unknown_group",
            Self::Account(rejection) => rejection.as_str(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sized(len: usize) -> String {
        let base = "https://app-one.kauth.test/";
        format!("{base}{}", "a".repeat(len - base.len()))
    }

    #[test]
    fn accepts_canonical_https_callbacks() {
        for raw in [
            "https://app-one.kauth.test/callback",
            "https://app-one.kauth.test/",
            "https://app-one.kauth.test:8443/cb",
            "https://localhost:8443/cb",
            "https://192.0.2.1/cb",
            "https://[2001:db8::1]/cb",
            "https://app-one.kauth.test/cb?tenant=one",
            &sized(512),
        ] {
            let parsed = Callback::parse(raw).unwrap();
            assert_eq!(parsed.as_str(), raw);
        }
    }

    #[test]
    fn refuses_everything_else() {
        for raw in [
            "",
            "/callback",
            "http://app-one.kauth.test/cb",
            "com.example.app:/cb",
            "https://*.kauth.test/cb",
            "https://app-one.kauth.test/*",
            "https://user@app-one.kauth.test/cb",
            "https://:secret@app-one.kauth.test/cb",
            "https://@app-one.kauth.test/cb",
            "https://app-one.kauth.test/cb#part",
            "https://app-one.kauth.test/cb#",
            "HTTPS://app-one.kauth.test/cb",
            "https://App-one.kauth.test/cb",
            "https://app-one.kauth.test:443/cb",
            "https://app-one.kauth.test/a/../cb",
            "https://app-one.kauth.test/a b",
            "https://app-one.kauth.test\\cb",
            " https://app-one.kauth.test/cb",
            "https://app-óne.kauth.test/cb",
            "https://app-one.kauth.test",
            &sized(513),
        ] {
            assert_eq!(Callback::parse(raw), Err(CallbackError), "{raw}");
        }
    }

    #[test]
    fn takes_one_to_ten_distinct_callbacks_in_order() {
        let many: Vec<String> = (0..11)
            .map(|n| format!("https://app-one.kauth.test/{}", 10 - n))
            .collect();
        for count in [1, 10] {
            let parsed = Callbacks::parse(&many[..count]).unwrap();
            assert!(parsed.iter().eq(many[..count].iter().map(String::as_str)));
        }
        assert!(Callbacks::parse::<&str>(&[]).is_err());
        assert!(Callbacks::parse(&many).is_err());
        assert!(Callbacks::parse(&[&many[0], &many[1], &many[0]]).is_err());
        assert!(Callbacks::parse(&[&many[0], "http://app-one.kauth.test/cb"]).is_err());
    }

    #[test]
    fn normalizes_the_name_and_redacts_every_value() {
        let application = Application {
            id: Uuid::nil(),
            name: ApplicationName::parse(" Test-Wiki ").unwrap(),
            callbacks: Callbacks::parse(&["https://app-one.kauth.test/cb"]).unwrap(),
            sign_out_addresses: SignOutAddresses::parse(&["https://app-one.kauth.test"]).unwrap(),
        };
        assert_eq!(application.name.as_str(), "test-wiki");
        assert!(ApplicationName::parse("a b").is_err());
        let debug = format!("{application:?}");
        assert!(!debug.contains("test-wiki") && !debug.contains("kauth.test"));
        let callback = Callback::parse("https://app-one.kauth.test/cb").unwrap();
        assert_eq!(format!("{callback:?}"), "[redacted]");
        let address = SignOutAddress::parse("https://app-one.kauth.test").unwrap();
        assert_eq!(format!("{address:?}"), "[redacted]");
    }

    #[test]
    fn a_sign_out_address_may_also_be_bare() {
        for raw in [
            "https://app-one.kauth.test",
            "https://app-one.kauth.test/",
            "https://app-one.kauth.test:8443",
            "https://app-one.kauth.test/bye?tenant=one",
            &sized(512),
        ] {
            assert_eq!(SignOutAddress::parse(raw).unwrap().as_str(), raw);
        }
        for raw in [
            "",
            "http://app-one.kauth.test",
            "https://app-one.kauth.test?x=1",
            "https://app-one.kauth.test#",
            "https://@app-one.kauth.test",
            "https://*.kauth.test",
            "https://App-one.kauth.test",
            "https://app-one.kauth.test:443",
            "https://app-one.kauth.test/a/..",
            &sized(513),
        ] {
            assert_eq!(
                SignOutAddress::parse(raw),
                Err(SignOutAddressError),
                "{raw}"
            );
        }
    }

    #[test]
    fn takes_zero_to_ten_distinct_sign_out_addresses() {
        let many: Vec<String> = (0..11)
            .map(|n| format!("https://app-one.kauth.test/{}", 10 - n))
            .collect();
        for count in [0, 10] {
            let parsed = SignOutAddresses::parse(&many[..count]).unwrap();
            assert!(parsed.iter().eq(many[..count].iter().map(String::as_str)));
        }
        assert!(SignOutAddresses::parse(&many).is_err());
        assert!(SignOutAddresses::parse(&[&many[0], &many[0]]).is_err());
        // With and without the slash are two addresses, and each is found only as itself.
        let bare = "https://app-one.kauth.test";
        let slashed = "https://app-one.kauth.test/";
        assert!(SignOutAddresses::parse(&[bare, slashed]).is_ok());
        let parsed = SignOutAddresses::parse(&[bare]).unwrap();
        assert_eq!(parsed.find(bare).map(SignOutAddress::as_str), Some(bare));
        for other in [slashed, "https://app-one.kauth.test/x", "https://app-one"] {
            assert_eq!(parsed.find(other), None, "{other}");
        }
    }

    #[test]
    fn only_the_state_is_added_to_a_sign_out_address() {
        let with = |raw: &str, state: Option<&str>| {
            SignOutAddress::parse(raw)
                .unwrap()
                .with_state(state)
                .unwrap()
        };
        let bare = "https://app-one.kauth.test";
        assert_eq!(with(bare, None), bare);
        assert_eq!(
            with("https://app-one.kauth.test:8443", Some("s")),
            "https://app-one.kauth.test:8443/?state=s"
        );
        assert_eq!(
            with("https://app-one.kauth.test/bye?tenant=one", Some("s")),
            "https://app-one.kauth.test/bye?tenant=one&state=s"
        );
        // A `state` of the registered address is kept, so the application sees two.
        assert_eq!(
            with("https://app-one.kauth.test/bye?state=own", Some("s")),
            "https://app-one.kauth.test/bye?state=own&state=s"
        );
        let awkward = "a&iss=x#y+z%20 w";
        let url = Url::parse(&with(bare, Some(awkward))).unwrap();
        assert_eq!(url.fragment(), None);
        let pairs: Vec<_> = url.query_pairs().into_owned().collect();
        assert_eq!(pairs, [("state".to_owned(), awkward.to_owned())]);
    }
}
