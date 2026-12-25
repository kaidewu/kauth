mod secret_file;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use crate::domain::{
    DependencyUrlError, EnrollmentCode, PublicOrigin, PublicOriginError, SecretUrl, SigningKey,
    SigningKeyError, Username,
};

pub use secret_file::{MAX_SECRET_FILE_BYTES, SecretFileError, read_secret_file};

const DEFAULT_LISTEN_ADDR: &str = "0.0.0.0:8080";
const DEFAULT_HEALTH_ADDR: &str = "0.0.0.0:8081";
const DEFAULT_WEB_DIR: &str = "/app/web";

pub const ENV_PUBLIC_URL: &str = "KAUTH_PUBLIC_URL";
pub const ENV_DATABASE_URL_FILE: &str = "KAUTH_DATABASE_URL_FILE";
pub const ENV_REDIS_URL_FILE: &str = "KAUTH_REDIS_URL_FILE";
pub const ENV_SIGNING_KEY_FILE: &str = "KAUTH_SIGNING_KEY_FILE";
pub const ENV_DATABASE_CA_FILE: &str = "KAUTH_DATABASE_CA_FILE";
pub const ENV_REDIS_CA_FILE: &str = "KAUTH_REDIS_CA_FILE";
pub const ENV_INITIAL_ADMIN_USERNAME: &str = "KAUTH_INITIAL_ADMIN_USERNAME";
pub const ENV_INITIAL_ADMIN_CODE_FILE: &str = "KAUTH_INITIAL_ADMIN_CODE_FILE";
pub const ENV_LISTEN_ADDR: &str = "KAUTH_LISTEN_ADDR";
pub const ENV_HEALTH_ADDR: &str = "KAUTH_HEALTH_ADDR";
pub const ENV_WEB_DIR: &str = "KAUTH_WEB_DIR";
pub const ENV_LOG: &str = "KAUTH_LOG";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LogLevel {
    Error,
    Warn,
    #[default]
    Info,
    Debug,
}

impl LogLevel {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "error" => Some(Self::Error),
            "warn" => Some(Self::Warn),
            "info" => Some(Self::Info),
            "debug" => Some(Self::Debug),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ConfigReason {
    #[error("missing")]
    Missing,
    #[error("invalid_value")]
    InvalidValue,
    #[error("{}", .0.as_str())]
    PublicUrl(PublicOriginError),
    #[error("{}", .0.as_str())]
    DependencyUrl(DependencyUrlError),
    #[error("{}", .0.as_str())]
    SecretFile(SecretFileError),
    #[error("{}", .0.as_str())]
    SigningKey(SigningKeyError),
}

impl ConfigReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::InvalidValue => "invalid_value",
            Self::PublicUrl(e) => e.as_str(),
            Self::DependencyUrl(e) => e.as_str(),
            Self::SecretFile(e) => e.as_str(),
            Self::SigningKey(e) => e.as_str(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{variable}: {reason}")]
pub struct ConfigError {
    pub variable: &'static str,
    pub reason: ConfigReason,
}

impl ConfigError {
    fn new(variable: &'static str, reason: ConfigReason) -> Self {
        Self { variable, reason }
    }
}

#[derive(Debug, Clone)]
pub struct InitialAdministrator {
    pub username: Username,
    pub code: EnrollmentCode,
}

#[derive(Debug, Clone)]
pub struct Settings {
    pub public_origin: PublicOrigin,
    pub database_url: SecretUrl,
    pub redis_url: SecretUrl,
    pub signing_key: Arc<SigningKey>,
    pub database_ca_file: Option<PathBuf>,
    pub redis_ca_file: Option<PathBuf>,
    pub initial_administrator: Option<InitialAdministrator>,
    pub listen_addr: SocketAddr,
    pub health_addr: SocketAddr,
    pub web_dir: PathBuf,
    pub log_level: LogLevel,
}

impl Settings {
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_source(|key| std::env::var(key).ok())
    }

    pub fn from_source(get: impl Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let get = |key: &str| get(key).filter(|v| !v.is_empty());
        let required = |key: &'static str| {
            get(key).ok_or_else(|| ConfigError::new(key, ConfigReason::Missing))
        };
        let secret = |key: &'static str| {
            let path = PathBuf::from(required(key)?);
            read_secret_file(&path).map_err(|e| ConfigError::new(key, ConfigReason::SecretFile(e)))
        };
        let addr = |key: &'static str, default: &str| {
            get(key)
                .unwrap_or_else(|| default.to_owned())
                .parse::<SocketAddr>()
                .map_err(|_| ConfigError::new(key, ConfigReason::InvalidValue))
        };

        let public_origin = PublicOrigin::parse(&required(ENV_PUBLIC_URL)?)
            .map_err(|e| ConfigError::new(ENV_PUBLIC_URL, ConfigReason::PublicUrl(e)))?;
        let database_url = SecretUrl::postgres(&secret(ENV_DATABASE_URL_FILE)?)
            .map_err(|e| ConfigError::new(ENV_DATABASE_URL_FILE, ConfigReason::DependencyUrl(e)))?;
        let redis_url = SecretUrl::redis(&secret(ENV_REDIS_URL_FILE)?)
            .map_err(|e| ConfigError::new(ENV_REDIS_URL_FILE, ConfigReason::DependencyUrl(e)))?;
        let signing_key = SigningKey::from_pem(&secret(ENV_SIGNING_KEY_FILE)?)
            .map_err(|e| ConfigError::new(ENV_SIGNING_KEY_FILE, ConfigReason::SigningKey(e)))?;
        let initial_administrator = match get(ENV_INITIAL_ADMIN_USERNAME) {
            None => None,
            Some(raw) => {
                let invalid = |key| ConfigError::new(key, ConfigReason::InvalidValue);
                Some(InitialAdministrator {
                    username: Username::parse(&raw)
                        .map_err(|_| invalid(ENV_INITIAL_ADMIN_USERNAME))?,
                    code: EnrollmentCode::parse(&secret(ENV_INITIAL_ADMIN_CODE_FILE)?)
                        .ok_or_else(|| invalid(ENV_INITIAL_ADMIN_CODE_FILE))?,
                })
            }
        };
        let log_level = match get(ENV_LOG) {
            None => LogLevel::default(),
            Some(raw) => LogLevel::parse(&raw)
                .ok_or_else(|| ConfigError::new(ENV_LOG, ConfigReason::InvalidValue))?,
        };

        Ok(Self {
            public_origin,
            database_url,
            redis_url,
            signing_key: Arc::new(signing_key),
            database_ca_file: get(ENV_DATABASE_CA_FILE).map(PathBuf::from),
            redis_ca_file: get(ENV_REDIS_CA_FILE).map(PathBuf::from),
            initial_administrator,
            listen_addr: addr(ENV_LISTEN_ADDR, DEFAULT_LISTEN_ADDR)?,
            health_addr: addr(ENV_HEALTH_ADDR, DEFAULT_HEALTH_ADDR)?,
            web_dir: get(ENV_WEB_DIR).map_or_else(|| PathBuf::from(DEFAULT_WEB_DIR), PathBuf::from),
            log_level,
        })
    }
}

#[cfg(test)]
mod tests;
