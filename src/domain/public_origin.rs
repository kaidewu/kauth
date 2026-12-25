use std::fmt;

const SCHEME: &str = "https://";
const MAX_HOST_LEN: usize = 253;
const MAX_LABEL_LEN: usize = 63;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PublicOriginError {
    #[error("scheme")]
    Scheme,
    #[error("userinfo")]
    Userinfo,
    #[error("port")]
    Port,
    #[error("path")]
    Path,
    #[error("query")]
    Query,
    #[error("fragment")]
    Fragment,
    #[error("host")]
    Host,
}

impl PublicOriginError {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Scheme => "scheme",
            Self::Userinfo => "userinfo",
            Self::Port => "port",
            Self::Path => "path",
            Self::Query => "query",
            Self::Fragment => "fragment",
            Self::Host => "host",
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct PublicOrigin {
    origin: String,
}

impl PublicOrigin {
    pub fn parse(raw: &str) -> Result<Self, PublicOriginError> {
        let rest = raw.strip_prefix(SCHEME).ok_or(PublicOriginError::Scheme)?;
        let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let (authority, tail) = rest.split_at(authority_end);
        check_tail(tail)?;
        check_authority(authority)?;
        Ok(Self {
            origin: format!("{SCHEME}{authority}"),
        })
    }

    pub fn issuer(&self) -> &str {
        &self.origin
    }

    pub fn webauthn_origin(&self) -> &str {
        &self.origin
    }

    pub fn rp_id(&self) -> &str {
        &self.origin[SCHEME.len()..]
    }
}

impl fmt::Debug for PublicOrigin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("PublicOrigin").field(&self.origin).finish()
    }
}

fn check_tail(tail: &str) -> Result<(), PublicOriginError> {
    if tail.is_empty() || tail == "/" {
        return Ok(());
    }
    let after_slash = tail.strip_prefix('/').unwrap_or(tail);
    if after_slash.starts_with('?') {
        Err(PublicOriginError::Query)
    } else if after_slash.starts_with('#') {
        Err(PublicOriginError::Fragment)
    } else {
        Err(PublicOriginError::Path)
    }
}

fn check_authority(authority: &str) -> Result<(), PublicOriginError> {
    if authority.contains('@') {
        return Err(PublicOriginError::Userinfo);
    }
    if authority.contains('[') {
        return Err(PublicOriginError::Host);
    }
    if authority.contains(':') {
        return Err(PublicOriginError::Port);
    }
    check_host(authority)
}

fn check_host(host: &str) -> Result<(), PublicOriginError> {
    if host.is_empty() || host.len() > MAX_HOST_LEN {
        return Err(PublicOriginError::Host);
    }
    let labels: Vec<&str> = host.split('.').collect();
    let last_is_numeric = labels
        .last()
        .is_some_and(|l| l.bytes().all(|b| b.is_ascii_digit()));
    if labels.len() < 2 || last_is_numeric || !labels.iter().all(|l| valid_label(l)) {
        return Err(PublicOriginError::Host);
    }
    Ok(())
}

fn valid_label(label: &str) -> bool {
    let bytes = label.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= MAX_LABEL_LEN
        && bytes[0] != b'-'
        && bytes[bytes.len() - 1] != b'-'
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derives_issuer_origin_and_rp_id() {
        for raw in ["https://auth.example.com", "https://auth.example.com/"] {
            let origin = PublicOrigin::parse(raw).unwrap();
            assert_eq!(origin.issuer(), "https://auth.example.com");
            assert_eq!(origin.webauthn_origin(), "https://auth.example.com");
            assert_eq!(origin.rp_id(), "auth.example.com");
        }
    }

    #[test]
    fn accepts_punycode_and_hyphenated_labels() {
        assert!(PublicOrigin::parse("https://xn--bcher-kva.example").is_ok());
        assert!(PublicOrigin::parse("https://my-auth.example.org").is_ok());
    }

    #[test]
    fn rejects_unsafe_forms() {
        let cases = [
            ("http://auth.example.com", PublicOriginError::Scheme),
            ("HTTPS://auth.example.com", PublicOriginError::Scheme),
            ("auth.example.com", PublicOriginError::Scheme),
            ("https://auth.example.com/path", PublicOriginError::Path),
            ("https://auth.example.com//", PublicOriginError::Path),
            ("https://auth.example.com?a=1", PublicOriginError::Query),
            ("https://auth.example.com/?a=1", PublicOriginError::Query),
            ("https://auth.example.com#f", PublicOriginError::Fragment),
            ("https://auth.example.com/#f", PublicOriginError::Fragment),
            ("https://user@auth.example.com", PublicOriginError::Userinfo),
            ("https://u:p@auth.example.com", PublicOriginError::Userinfo),
            ("https://auth.example.com:8443", PublicOriginError::Port),
            ("https://auth.example.com:443", PublicOriginError::Port),
            ("https://127.0.0.1", PublicOriginError::Host),
            ("https://[::1]", PublicOriginError::Host),
            ("https://auth.example.com.", PublicOriginError::Host),
            ("https://Auth.Example.com", PublicOriginError::Host),
            ("https://localhost", PublicOriginError::Host),
            ("https://-a.example.com", PublicOriginError::Host),
            ("https://a-.example.com", PublicOriginError::Host),
            ("https://a..example.com", PublicOriginError::Host),
            ("https://a_b.example.com", PublicOriginError::Host),
            ("https://", PublicOriginError::Host),
            ("https:///", PublicOriginError::Host),
            ("https://auth.example.com ", PublicOriginError::Host),
        ];
        for (raw, expected) in cases {
            assert_eq!(PublicOrigin::parse(raw), Err(expected), "{raw}");
        }
    }

    #[test]
    fn rejects_overlong_label_and_host() {
        let label = "a".repeat(64);
        assert!(PublicOrigin::parse(&format!("https://{label}.example.com")).is_err());
        let long = format!("https://{}.com", vec!["a".repeat(60); 5].join("."));
        assert!(PublicOrigin::parse(&long).is_err());
    }
}
