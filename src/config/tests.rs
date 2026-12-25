use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::test_signing_key::{public_pem, signing_key_pem};

const CANARY: &str = "canary-pw-0000";
static NEXT: AtomicUsize = AtomicUsize::new(0);

fn secret_path(name: &str, content: &str) -> String {
    let dir = std::env::temp_dir().join(format!("kauth-config-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{}-{name}", NEXT.fetch_add(1, Ordering::Relaxed)));
    std::fs::write(&path, content).unwrap();
    path.to_string_lossy().into_owned()
}

fn base() -> HashMap<&'static str, String> {
    HashMap::from([
        (ENV_PUBLIC_URL, "https://auth.example.com".to_owned()),
        (
            ENV_DATABASE_URL_FILE,
            secret_path(
                "db",
                &format!("postgres://u:{CANARY}@db.example.internal/k\n"),
            ),
        ),
        (
            ENV_REDIS_URL_FILE,
            secret_path(
                "redis",
                &format!("rediss://u:{CANARY}@cache.example.internal:6380\n"),
            ),
        ),
        (
            ENV_SIGNING_KEY_FILE,
            secret_path("signing-key", signing_key_pem()),
        ),
    ])
}

fn load(env: &HashMap<&'static str, String>) -> Result<Settings, ConfigError> {
    Settings::from_source(|k| env.get(k).cloned())
}

#[test]
fn loads_defaults() {
    let settings = load(&base()).unwrap();
    assert_eq!(settings.public_origin.rp_id(), "auth.example.com");
    assert_eq!(settings.listen_addr, "0.0.0.0:8080".parse().unwrap());
    assert_eq!(settings.health_addr, "0.0.0.0:8081".parse().unwrap());
    assert_eq!(settings.web_dir, PathBuf::from("/app/web"));
    assert_eq!(settings.log_level, LogLevel::Info);
    assert!(settings.database_ca_file.is_none());
    assert!(settings.redis_ca_file.is_none());
    assert!(settings.initial_administrator.is_none());
}

#[test]
fn applies_overrides() {
    let mut env = base();
    env.insert(ENV_LISTEN_ADDR, "127.0.0.1:9000".into());
    env.insert(ENV_HEALTH_ADDR, "127.0.0.1:9001".into());
    env.insert(ENV_WEB_DIR, "/tmp/web".into());
    env.insert(ENV_LOG, "debug".into());
    env.insert(ENV_DATABASE_CA_FILE, "/tmp/database.pem".into());
    env.insert(ENV_REDIS_CA_FILE, "/tmp/redis.pem".into());
    let settings = load(&env).unwrap();
    assert_eq!(settings.listen_addr.port(), 9000);
    assert_eq!(settings.health_addr.port(), 9001);
    assert_eq!(settings.log_level, LogLevel::Debug);
    assert_eq!(
        settings.database_ca_file,
        Some(PathBuf::from("/tmp/database.pem"))
    );
    assert_eq!(
        settings.redis_ca_file,
        Some(PathBuf::from("/tmp/redis.pem"))
    );
}

#[test]
fn initial_administrator_needs_a_valid_username_and_code() {
    let code = secret_path("code", "0123-4567-89AB-CDEF\n");
    let mut env = base();
    env.insert(ENV_INITIAL_ADMIN_USERNAME, "Admin".into());
    let error = load(&env).unwrap_err();
    assert_eq!(error.variable, ENV_INITIAL_ADMIN_CODE_FILE);
    assert_eq!(error.reason, ConfigReason::Missing);

    env.insert(ENV_INITIAL_ADMIN_CODE_FILE, code);
    let settings = load(&env).unwrap();
    assert!(!format!("{settings:?}").contains("0123"));
    let initial = settings.initial_administrator.unwrap();
    assert_eq!(initial.username.as_str(), "admin");
    assert_eq!(initial.code.expose(), "0123-4567-89AB-CDEF");

    env.insert(
        ENV_INITIAL_ADMIN_CODE_FILE,
        secret_path("short", "0123-4567"),
    );
    let error = load(&env).unwrap_err();
    assert_eq!(error.variable, ENV_INITIAL_ADMIN_CODE_FILE);
    assert_eq!(error.reason, ConfigReason::InvalidValue);
    env.insert(ENV_INITIAL_ADMIN_USERNAME, "no spaces".into());
    assert_eq!(load(&env).unwrap_err().variable, ENV_INITIAL_ADMIN_USERNAME);
}

#[test]
fn missing_or_empty_required_variable_is_named() {
    for key in [
        ENV_PUBLIC_URL,
        ENV_DATABASE_URL_FILE,
        ENV_REDIS_URL_FILE,
        ENV_SIGNING_KEY_FILE,
    ] {
        let mut env = base();
        env.remove(key);
        assert_eq!(
            load(&env).unwrap_err(),
            ConfigError::new(key, ConfigReason::Missing)
        );
        env.insert(key, String::new());
        assert_eq!(
            load(&env).unwrap_err(),
            ConfigError::new(key, ConfigReason::Missing)
        );
    }
}

#[test]
fn an_unusable_signing_key_names_its_variable() {
    let cases = [
        (
            String::new(),
            ConfigReason::SecretFile(SecretFileError::Empty),
        ),
        (public_pem(), ConfigReason::SigningKey(SigningKeyError::Pem)),
    ];
    for (content, reason) in cases {
        let mut env = base();
        env.insert(ENV_SIGNING_KEY_FILE, secret_path("bad-key", &content));
        assert_eq!(
            load(&env).unwrap_err(),
            ConfigError::new(ENV_SIGNING_KEY_FILE, reason)
        );
    }
}

#[test]
fn secret_file_failures_name_the_file_variable() {
    let mut env = base();
    env.insert(ENV_DATABASE_URL_FILE, secret_path("empty", ""));
    assert_eq!(
        load(&env).unwrap_err(),
        ConfigError::new(
            ENV_DATABASE_URL_FILE,
            ConfigReason::SecretFile(SecretFileError::Empty)
        )
    );
    env.insert(ENV_DATABASE_URL_FILE, "/nonexistent/kauth/db".into());
    assert_eq!(
        load(&env).unwrap_err().reason,
        ConfigReason::SecretFile(SecretFileError::Unreadable)
    );
    env.insert(ENV_DATABASE_URL_FILE, secret_path("big", &"a".repeat(5000)));
    assert_eq!(
        load(&env).unwrap_err().reason,
        ConfigReason::SecretFile(SecretFileError::TooLarge)
    );
}

#[test]
fn rejects_weak_dependency_urls_without_leaking_them() {
    let mut env = base();
    env.insert(
        ENV_DATABASE_URL_FILE,
        secret_path(
            "weak",
            &format!("postgres://u:{CANARY}@h/k?sslmode=require"),
        ),
    );
    let err = load(&env).unwrap_err();
    assert_eq!(
        err.reason,
        ConfigReason::DependencyUrl(DependencyUrlError::Sslmode)
    );
    assert!(!format!("{err} {err:?}").contains(CANARY));

    let mut env = base();
    env.insert(
        ENV_REDIS_URL_FILE,
        secret_path("plain", &format!("redis://u:{CANARY}@h:6379")),
    );
    let err = load(&env).unwrap_err();
    assert_eq!(
        err,
        ConfigError::new(
            ENV_REDIS_URL_FILE,
            ConfigReason::DependencyUrl(DependencyUrlError::Scheme)
        )
    );
    assert!(!format!("{err} {err:?}").contains(CANARY));
}

#[test]
fn rejects_invalid_public_url_addr_and_log_level() {
    let mut env = base();
    env.insert(ENV_PUBLIC_URL, "http://auth.example.com".into());
    assert_eq!(
        load(&env).unwrap_err().reason,
        ConfigReason::PublicUrl(PublicOriginError::Scheme)
    );
    for (key, value) in [
        (ENV_LISTEN_ADDR, "nope"),
        (ENV_HEALTH_ADDR, "1.2.3.4"),
        (ENV_LOG, "trace"),
    ] {
        let mut env = base();
        env.insert(key, value.into());
        assert_eq!(
            load(&env).unwrap_err(),
            ConfigError::new(key, ConfigReason::InvalidValue)
        );
    }
}

#[test]
fn settings_debug_omits_secrets() {
    let settings = load(&base()).unwrap();
    let debug = format!("{settings:?}");
    assert!(!debug.contains(CANARY));
    assert!(!debug.contains(settings.signing_key.modulus()));
    for line in signing_key_pem().lines().filter(|line| line.len() >= 16) {
        assert!(!debug.contains(line), "key line in Debug");
    }
    assert!(debug.contains(&format!("{:?}", settings.signing_key)));
}
