use std::error::Error;
use std::io;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DependencyError {
    #[error("timeout")]
    Timeout,
    #[error("refused")]
    Refused,
    #[error("tls")]
    Tls,
    #[error("auth")]
    Auth,
    #[error("protocol")]
    Protocol,
    #[error("migration")]
    Migration { version: Option<i64> },
    #[error("other")]
    Other,
}

impl DependencyError {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Timeout => "timeout",
            Self::Refused => "refused",
            Self::Tls => "tls",
            Self::Auth => "auth",
            Self::Protocol => "protocol",
            Self::Migration { .. } => "migration",
            Self::Other => "other",
        }
    }

    fn from_io(kind: io::ErrorKind) -> Self {
        match kind {
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => Self::Timeout,
            io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound => Self::Refused,
            io::ErrorKind::InvalidData => Self::Tls,
            _ => Self::Other,
        }
    }
}

impl From<sqlx::Error> for DependencyError {
    fn from(error: sqlx::Error) -> Self {
        match error {
            sqlx::Error::PoolTimedOut => Self::Timeout,
            sqlx::Error::Tls(_) => Self::Tls,
            sqlx::Error::Protocol(_) => Self::Protocol,
            sqlx::Error::Io(source) => Self::from_io(source.kind()),
            sqlx::Error::Database(db) => match db.code().as_deref() {
                Some("28000" | "28P01") => Self::Auth,
                _ => Self::Other,
            },
            _ => Self::Other,
        }
    }
}

impl From<sqlx::migrate::MigrateError> for DependencyError {
    fn from(error: sqlx::migrate::MigrateError) -> Self {
        use sqlx::migrate::MigrateError as M;
        let version = match error {
            M::VersionMissing(v) | M::VersionMismatch(v) | M::Dirty(v) => Some(v),
            _ => None,
        };
        Self::Migration { version }
    }
}

impl From<redis::RedisError> for DependencyError {
    fn from(error: redis::RedisError) -> Self {
        use redis::ErrorKind as K;
        if error.is_timeout() {
            return Self::Timeout;
        }
        if error.is_connection_refusal() {
            return Self::Refused;
        }
        match error.kind() {
            K::AuthenticationFailed => Self::Auth,
            K::Parse | K::UnexpectedReturnType => Self::Protocol,
            K::Io => std::error::Error::source(&error)
                .and_then(|source| source.downcast_ref::<Arc<dyn Error + Send + Sync>>())
                .and_then(|inner| inner.downcast_ref::<io::Error>())
                .map_or(Self::Other, |e| Self::from_io(e.kind())),
            _ => Self::Other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn io_error(kind: io::ErrorKind) -> io::Error {
        io::Error::new(kind, "synthetic")
    }

    #[test]
    fn sqlx_errors_map_to_kinds() {
        let map = DependencyError::from;
        assert_eq!(map(sqlx::Error::PoolTimedOut), DependencyError::Timeout);
        assert_eq!(
            map(sqlx::Error::Io(io_error(io::ErrorKind::ConnectionRefused))),
            DependencyError::Refused
        );
        assert_eq!(map(sqlx::Error::Tls("x".into())), DependencyError::Tls);
        assert_eq!(
            map(sqlx::Error::Io(io_error(io::ErrorKind::InvalidData))),
            DependencyError::Tls
        );
        assert_eq!(
            map(sqlx::Error::Protocol("x".into())),
            DependencyError::Protocol
        );
        assert_eq!(map(sqlx::Error::RowNotFound), DependencyError::Other);
    }

    #[test]
    fn redis_errors_map_to_kinds() {
        let map = DependencyError::from;
        let refused: redis::RedisError = io_error(io::ErrorKind::ConnectionRefused).into();
        let timeout: redis::RedisError = io_error(io::ErrorKind::TimedOut).into();
        let tls: redis::RedisError = io_error(io::ErrorKind::InvalidData).into();
        let auth: redis::RedisError = (redis::ErrorKind::AuthenticationFailed, "x").into();
        assert_eq!(map(refused), DependencyError::Refused);
        assert_eq!(map(timeout), DependencyError::Timeout);
        assert_eq!(map(tls), DependencyError::Tls);
        assert_eq!(map(auth), DependencyError::Auth);
    }

    #[test]
    fn migrate_errors_carry_version_only() {
        use sqlx::migrate::MigrateError as M;
        assert_eq!(
            DependencyError::from(M::VersionMismatch(1)),
            DependencyError::Migration { version: Some(1) }
        );
        assert_eq!(
            DependencyError::from(M::Execute(sqlx::Error::RowNotFound)),
            DependencyError::Migration { version: None }
        );
    }
}
