use axum::http::{HeaderMap, header::COOKIE};

use crate::domain::BrowserToken;

#[derive(Clone, Copy)]
pub(super) enum BrowserCookie {
    Session,
    SignInCeremony,
}

impl BrowserCookie {
    fn name(self) -> &'static str {
        match self {
            Self::Session => "__Host-kauth_session",
            Self::SignInCeremony => "__Host-kauth_sign_in",
        }
    }

    fn attributes(self) -> &'static str {
        match self {
            Self::Session => "Path=/; Secure; HttpOnly; SameSite=Lax",
            Self::SignInCeremony => "Path=/; Secure; HttpOnly; SameSite=Strict",
        }
    }

    /// The session cookie ends with the browser session; the ceremony one with the ceremony.
    pub(super) fn set(self, token: &BrowserToken) -> String {
        let max_age = match self {
            Self::Session => "",
            Self::SignInCeremony => "; Max-Age=300",
        };
        let (name, attributes) = (self.name(), self.attributes());
        format!("{name}={}; {attributes}{max_age}", token.expose())
    }

    pub(super) fn clear(self) -> String {
        format!("{}=; {}; Max-Age=0", self.name(), self.attributes())
    }

    /// Two values for one name, or a malformed token, count as no cookie.
    pub(super) fn read(self, headers: &HeaderMap) -> Option<BrowserToken> {
        let name = self.name().as_bytes();
        let mut values = headers
            .get_all(COOKIE)
            .iter()
            .flat_map(|header| header.as_bytes().split(|&byte| byte == b';'))
            .filter_map(|pair| {
                let rest = pair.trim_ascii().strip_prefix(name)?;
                rest.strip_prefix(b"=")
            });
        let value = values.next()?;
        if values.next().is_some() {
            return None;
        }
        BrowserToken::parse(std::str::from_utf8(value).ok()?)
    }
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;

    fn read(headers: &[&[u8]]) -> Option<String> {
        let mut map = HeaderMap::new();
        for header in headers {
            map.append(COOKIE, HeaderValue::from_bytes(header).unwrap());
        }
        BrowserCookie::Session
            .read(&map)
            .map(|token| token.expose())
    }

    #[test]
    fn reads_the_exact_name_once() {
        let token = "ab".repeat(32);
        let own = format!("__Host-kauth_session={token}");
        let mixed = format!("a=1; other=\u{e9}; {own} ; b=2");
        assert_eq!(read(&[mixed.as_bytes()]), Some(token.clone()));
        assert_eq!(read(&[b"a=1", own.as_bytes()]), Some(token.clone()));
        let twice = format!("{own}; {own}");
        assert_eq!(read(&[twice.as_bytes()]), None);
        assert_eq!(read(&[own.as_bytes(), own.as_bytes()]), None);
        for bad in [
            format!("x{own}"),
            format!("__Host-kauth_session_x={token}"),
            format!("__host-kauth_session={token}"),
            "__Host-kauth_session=short".to_owned(),
        ] {
            assert_eq!(read(&[bad.as_bytes()]), None, "{bad}");
        }
    }
}
