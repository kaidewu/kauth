use std::io::{BufRead, BufReader};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::Duration;

#[path = "common/signing_key.rs"]
mod signing_key;

use signing_key::{ec_pem, pkcs1_pem, public_pem, rsa_pem, signing_key_pem};

const CANARY: &str = "canary-pw-0000";
static NEXT: AtomicUsize = AtomicUsize::new(0);
const GOOD_DB: &str = "postgres://svc:canary-pw-0000@db.example.internal/kauth\n";
const GOOD_REDIS: &str = "rediss://svc:canary-pw-0000@cache.example.internal:6380\n";

fn scratch(name: &str, content: &[u8]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("kauth-contract-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{}-{name}", NEXT.fetch_add(1, Ordering::Relaxed)));
    std::fs::write(&path, content).unwrap();
    path
}

fn command(vars: &[(&str, String)]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_kauth"));
    cmd.env_clear().stdin(Stdio::null());
    for (key, value) in vars {
        cmd.env(key, value);
    }
    cmd
}

fn valid_vars(db: &str, redis: &str) -> Vec<(&'static str, String)> {
    let path = |p: PathBuf| p.to_string_lossy().into_owned();
    vec![
        ("KAUTH_PUBLIC_URL", "https://auth.example.com".to_owned()),
        (
            "KAUTH_DATABASE_URL_FILE",
            path(scratch("db", db.as_bytes())),
        ),
        (
            "KAUTH_REDIS_URL_FILE",
            path(scratch("redis", redis.as_bytes())),
        ),
        (
            "KAUTH_SIGNING_KEY_FILE",
            path(scratch("signing-key", signing_key_pem().as_bytes())),
        ),
        ("KAUTH_LISTEN_ADDR", "127.0.0.1:0".to_owned()),
        ("KAUTH_HEALTH_ADDR", "127.0.0.1:0".to_owned()),
    ]
}

fn without(mut vars: Vec<(&'static str, String)>, key: &str) -> Vec<(&'static str, String)> {
    vars.retain(|(k, _)| *k != key);
    vars
}

fn with(
    mut vars: Vec<(&'static str, String)>,
    key: &'static str,
    value: String,
) -> Vec<(&'static str, String)> {
    vars.retain(|(k, _)| *k != key);
    vars.push((key, value));
    vars
}

fn assert_config_failure(output: &Output, variable: &str, reason: &str) {
    let logs = String::from_utf8_lossy(&output.stdout).into_owned()
        + &String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{logs}");
    assert!(logs.contains(r#""event":"config_error""#), "{logs}");
    assert!(
        logs.contains(&format!(r#""variable":"{variable}""#)),
        "{logs}"
    );
    assert!(logs.contains(&format!(r#""reason":"{reason}""#)), "{logs}");
    assert!(!logs.contains(CANARY), "{logs}");
}

#[test]
fn missing_required_variable_exits_2_naming_it() {
    for key in [
        "KAUTH_PUBLIC_URL",
        "KAUTH_DATABASE_URL_FILE",
        "KAUTH_REDIS_URL_FILE",
        "KAUTH_SIGNING_KEY_FILE",
    ] {
        let output = command(&without(valid_vars(GOOD_DB, GOOD_REDIS), key))
            .output()
            .unwrap();
        assert_config_failure(&output, key, "missing");
    }
}

#[test]
fn empty_variable_counts_as_missing() {
    let vars = with(
        valid_vars(GOOD_DB, GOOD_REDIS),
        "KAUTH_PUBLIC_URL",
        String::new(),
    );
    assert_config_failure(
        &command(&vars).output().unwrap(),
        "KAUTH_PUBLIC_URL",
        "missing",
    );
}

#[test]
fn unsafe_public_url_exits_2() {
    let vars = with(
        valid_vars(GOOD_DB, GOOD_REDIS),
        "KAUTH_PUBLIC_URL",
        "http://auth.example.com".to_owned(),
    );
    assert_config_failure(
        &command(&vars).output().unwrap(),
        "KAUTH_PUBLIC_URL",
        "scheme",
    );
}

#[test]
fn bad_secret_files_exit_2() {
    let path = |name: &str, content: &[u8]| scratch(name, content).to_string_lossy().into_owned();
    let cases = [
        ("/nonexistent/kauth/db".to_owned(), "file_unreadable"),
        (path("empty", b""), "file_empty"),
        (path("big", &[b'a'; 4097]), "file_too_large"),
    ];
    for (file, reason) in cases {
        let vars = with(
            valid_vars(GOOD_DB, GOOD_REDIS),
            "KAUTH_DATABASE_URL_FILE",
            file,
        );
        assert_config_failure(
            &command(&vars).output().unwrap(),
            "KAUTH_DATABASE_URL_FILE",
            reason,
        );
    }
}

#[test]
fn missing_or_empty_signing_key_stops_the_service_and_the_cli() {
    let probe = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = probe.local_addr().unwrap();
    drop(probe);
    let vars = with(
        valid_vars(GOOD_DB, GOOD_REDIS),
        "KAUTH_LISTEN_ADDR",
        addr.to_string(),
    );
    for vars in [
        without(vars.clone(), "KAUTH_SIGNING_KEY_FILE"),
        with(vars, "KAUTH_SIGNING_KEY_FILE", String::new()),
    ] {
        for args in [&[][..], &["bootstrap-admin"]] {
            let output = command(&vars).args(args).output().unwrap();
            assert_config_failure(&output, "KAUTH_SIGNING_KEY_FILE", "missing");
        }
        assert!(TcpStream::connect(addr).is_err());
    }
}

#[test]
fn unusable_signing_key_exits_2_without_leaking_it() {
    let good = signing_key_pem();
    let cases = [
        (String::new(), "file_empty"),
        ("not a pem".to_owned(), "not_one_pkcs8_pem"),
        (pkcs1_pem(), "not_one_pkcs8_pem"),
        (public_pem(), "not_one_pkcs8_pem"),
        (format!("{good}{}", rsa_pem(2048)), "not_one_pkcs8_pem"),
        (ec_pem(), "key_rejected"),
        (rsa_pem(1024), "key_rejected"),
    ];
    for (content, reason) in cases {
        let file = scratch("bad-key", content.as_bytes());
        let vars = with(
            valid_vars(GOOD_DB, GOOD_REDIS),
            "KAUTH_SIGNING_KEY_FILE",
            file.to_string_lossy().into_owned(),
        );
        let output = command(&vars).output().unwrap();
        assert_config_failure(&output, "KAUTH_SIGNING_KEY_FILE", reason);
        let logs = String::from_utf8_lossy(&output.stdout).into_owned()
            + &String::from_utf8_lossy(&output.stderr);
        // Short lines, such as a last base64 line, could match by chance.
        for line in content.lines().filter(|line| line.len() >= 9) {
            assert!(
                !logs.contains(line),
                "a key line reached the logs: {reason}"
            );
        }
    }
}

#[test]
fn weak_postgres_sslmode_exits_2_without_leaking() {
    for mode in ["disable", "allow", "prefer", "require", "verify-ca"] {
        let db = format!("postgres://svc:{CANARY}@db.example.internal/kauth?sslmode={mode}");
        let output = command(&valid_vars(&db, GOOD_REDIS)).output().unwrap();
        assert_config_failure(&output, "KAUTH_DATABASE_URL_FILE", "sslmode");
    }
}

#[test]
fn insecure_redis_exits_2_without_leaking() {
    let plain = format!("redis://svc:{CANARY}@cache.example.internal:6379");
    let output = command(&valid_vars(GOOD_DB, &plain)).output().unwrap();
    assert_config_failure(&output, "KAUTH_REDIS_URL_FILE", "scheme");

    let fragment = format!("rediss://svc:{CANARY}@cache.example.internal:6380#insecure");
    let output = command(&valid_vars(GOOD_DB, &fragment)).output().unwrap();
    assert_config_failure(&output, "KAUTH_REDIS_URL_FILE", "insecure_fragment");
}

#[test]
fn config_error_binds_nothing() {
    let probe = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = probe.local_addr().unwrap();
    drop(probe);
    let vars = with(
        without(valid_vars(GOOD_DB, GOOD_REDIS), "KAUTH_PUBLIC_URL"),
        "KAUTH_LISTEN_ADDR",
        addr.to_string(),
    );
    let output = command(&vars).output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(TcpStream::connect(addr).is_err());
}

#[test]
fn unknown_arguments_exit_2_without_starting() {
    for args in [
        &["serve"][..],
        &["--help"],
        &["bootstrap-admin", "test-admin"],
        &["recover-admin", "test-admin"],
        &[""],
    ] {
        let output = command(&valid_vars(GOOD_DB, GOOD_REDIS))
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(output.stdout.is_empty(), "{args:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.starts_with("usage:"), "{stderr}");
    }
}

fn wait_for_line(child: &mut Child, needle: &str) -> Vec<String> {
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let mut seen = Vec::new();
    while let Ok(line) = rx.recv_timeout(Duration::from_secs(10)) {
        let done = line.contains(needle);
        seen.push(line);
        if done {
            return seen;
        }
    }
    panic!("never saw {needle}: {seen:?}");
}

#[test]
fn sigterm_after_listening_exits_0() {
    let mut child = command(&valid_vars(GOOD_DB, GOOD_REDIS))
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let logs = wait_for_line(&mut child, r#""event":"listening""#);
    assert!(logs.iter().any(|l| l.contains(r#""event":"starting""#)));
    assert!(
        logs.iter()
            .all(|l| !l.contains(CANARY) && !l.contains("auth.example.com"))
    );
    let status = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(status.success());
    assert_eq!(child.wait().unwrap().code(), Some(0));
}

#[test]
fn bind_failure_exits_1() {
    let occupied = TcpListener::bind("127.0.0.1:0").unwrap();
    let vars = with(
        valid_vars(GOOD_DB, GOOD_REDIS),
        "KAUTH_LISTEN_ADDR",
        occupied.local_addr().unwrap().to_string(),
    );
    let output = command(&vars).output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stdout).contains(r#""event":"bind_failed""#));
}
