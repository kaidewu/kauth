use std::fmt;

use url::Url;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DependencyUrlError {
    #[error("invalid_url")]
    InvalidUrl,
    #[error("scheme")]
    Scheme,
    #[error("sslmode")]
    Sslmode,
    #[error("insecure_fragment")]
    InsecureFragment,
}

impl DependencyUrlError {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidUrl => "invalid_url",
            Self::Scheme => "scheme",
            Self::Sslmode => "sslmode",
            Self::InsecureFragment => "insecure_fragment",
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct SecretUrl(String);

impl SecretUrl {
    pub fn postgres(raw: &str) -> Result<Self, DependencyUrlError> {
        let url = Url::parse(raw).map_err(|_| DependencyUrlError::InvalidUrl)?;
        if !matches!(url.scheme(), "postgres" | "postgresql") {
            return Err(DependencyUrlError::Scheme);
        }
        let weak_sslmode = url
            .query_pairs()
            .any(|(k, v)| k == "sslmode" && v != "verify-full");
        if weak_sslmode {
            return Err(DependencyUrlError::Sslmode);
        }
        Ok(Self(raw.to_owned()))
    }

    pub fn redis(raw: &str) -> Result<Self, DependencyUrlError> {
        let url = Url::parse(raw).map_err(|_| DependencyUrlError::InvalidUrl)?;
        if url.scheme() != "rediss" {
            return Err(DependencyUrlError::Scheme);
        }
        if url.fragment() == Some("insecure") {
            return Err(DependencyUrlError::InsecureFragment);
        }
        Ok(Self(raw.to_owned()))
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SecretUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

impl fmt::Display for SecretUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CANARY: &str = "canary-pw-0000";

    #[test]
    fn postgres_accepts_default_and_verify_full() {
        for q in [
            "",
            "?sslmode=verify-full",
            "?application_name=x&sslmode=verify-full",
        ] {
            let raw = format!("postgres://u:{CANARY}@db.example.internal/kauth{q}");
            assert!(SecretUrl::postgres(&raw).is_ok(), "{q}");
        }
        assert!(SecretUrl::postgres("postgresql://u:p@db.example.internal/k").is_ok());
    }

    #[test]
    fn postgres_rejects_weak_sslmode() {
        for mode in ["disable", "allow", "prefer", "require", "verify-ca"] {
            let raw = format!("postgres://u:{CANARY}@db.example.internal/k?sslmode={mode}");
            assert_eq!(
                SecretUrl::postgres(&raw),
                Err(DependencyUrlError::Sslmode),
                "{mode}"
            );
        }
    }

    #[test]
    fn postgres_rejects_bad_scheme_and_garbage() {
        assert_eq!(
            SecretUrl::postgres("mysql://u:p@h/db"),
            Err(DependencyUrlError::Scheme)
        );
        assert_eq!(
            SecretUrl::postgres("not a url"),
            Err(DependencyUrlError::InvalidUrl)
        );
    }

    #[test]
    fn redis_requires_rediss_without_insecure_fragment() {
        assert!(SecretUrl::redis("rediss://u:p@cache.example.internal:6380/0").is_ok());
        assert_eq!(
            SecretUrl::redis(&format!("redis://u:{CANARY}@h:6379")),
            Err(DependencyUrlError::Scheme)
        );
        assert_eq!(
            SecretUrl::redis("rediss://u:p@h:6380#insecure"),
            Err(DependencyUrlError::InsecureFragment)
        );
        assert_eq!(SecretUrl::redis("%%%"), Err(DependencyUrlError::InvalidUrl));
    }

    #[test]
    fn redacts_in_debug_and_display() {
        let url = SecretUrl::redis(&format!("rediss://u:{CANARY}@h:6380")).unwrap();
        assert!(!format!("{url:?} {url}").contains(CANARY));
        assert_eq!(url.expose(), format!("rediss://u:{CANARY}@h:6380"));
    }
}
