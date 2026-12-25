use std::fmt;

use url::Url;
use uuid::Uuid;

use super::AccountRejection;
use super::account::normalize_name;

const MAX_CALLBACK_BYTES: usize = 512;
const MAX_CALLBACKS: usize = 10;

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
        // `url` accepts `*` in a host.
        if raw.len() > MAX_CALLBACK_BYTES || raw.contains('*') {
            return Err(CallbackError);
        }
        let url = Url::parse(raw).map_err(|_| CallbackError)?;
        let valid = url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none()
            && url.as_str() == raw;
        valid.then(|| Self(raw.to_owned())).ok_or(CallbackError)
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Application {
    pub id: Uuid,
    pub name: ApplicationName,
    pub callbacks: Callbacks,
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
}

impl AccessDenial {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AccountNotActive => "not_active",
            Self::NoAllowedGroup => "no_allowed_group",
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
        };
        assert_eq!(application.name.as_str(), "test-wiki");
        assert!(ApplicationName::parse("a b").is_err());
        let debug = format!("{application:?}");
        assert!(!debug.contains("test-wiki") && !debug.contains("kauth.test"));
        let callback = Callback::parse("https://app-one.kauth.test/cb").unwrap();
        assert_eq!(format!("{callback:?}"), "[redacted]");
    }
}
