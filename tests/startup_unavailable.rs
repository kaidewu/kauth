use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

#[path = "common/signing_key.rs"]
mod signing_key;

const CANARY: &str = "canary-pw-4242";

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .expect("free port")
}

fn scratch_file(dir: &std::path::Path, name: &str, content: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, content).expect("write secret file");
    path
}

fn http_get(port: u16, path: &str) -> Option<(u16, String)> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(3))).ok()?;
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n"
    )
    .ok()?;
    let mut raw = String::new();
    stream.read_to_string(&mut raw).ok()?;
    let status = raw.split_whitespace().nth(1)?.parse().ok()?;
    let body = raw.split("\r\n\r\n").nth(1)?.to_owned();
    Some((status, body))
}

fn wait_for_live(port: u16) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if http_get(port, "/healthz/live").is_some_and(|(status, _)| status == 200) {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("health listener never became live");
}

fn terminate(child: &Child) {
    let status = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .expect("kill");
    assert!(status.success());
}

#[test]
fn unreachable_dependencies_keep_service_live_but_unready() {
    let dir = std::env::temp_dir().join(format!("kauth-startup-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("scratch dir");
    let db = scratch_file(
        &dir,
        "db",
        &format!("postgres://svc:{CANARY}@127.0.0.1:1/kauth\n"),
    );
    let redis = scratch_file(
        &dir,
        "redis",
        &format!("rediss://svc:{CANARY}@127.0.0.1:1\n"),
    );
    let signing_key = scratch_file(&dir, "signing-key", signing_key::signing_key_pem());
    let (public_port, health_port) = (free_port(), free_port());

    let mut child = Command::new(env!("CARGO_BIN_EXE_kauth"))
        .env_clear()
        .env("KAUTH_PUBLIC_URL", "https://auth.example.com")
        .env("KAUTH_DATABASE_URL_FILE", &db)
        .env("KAUTH_REDIS_URL_FILE", &redis)
        .env("KAUTH_SIGNING_KEY_FILE", &signing_key)
        .env("KAUTH_LISTEN_ADDR", format!("127.0.0.1:{public_port}"))
        .env("KAUTH_HEALTH_ADDR", format!("127.0.0.1:{health_port}"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn kauth");

    wait_for_live(health_port);
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(5) {
        assert!(
            child.try_wait().expect("try_wait").is_none(),
            "exited early"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    let live = http_get(health_port, "/healthz/live").expect("live");
    let ready = http_get(health_port, "/healthz/ready").expect("ready");
    assert_eq!(live, (200, r#"{"status":"ok"}"#.to_owned()));
    assert_eq!(ready, (503, r#"{"status":"unavailable"}"#.to_owned()));

    terminate(&child);
    let output = child.wait_with_output().expect("wait");
    assert_eq!(output.status.code(), Some(0));
    let logs = String::from_utf8_lossy(&output.stdout).into_owned()
        + &String::from_utf8_lossy(&output.stderr);
    assert!(
        logs.contains(r#""event":"dependency_unavailable""#),
        "{logs}"
    );
    assert!(logs.contains(r#""dependency":"postgres""#), "{logs}");
    assert!(logs.contains(r#""kind":"refused""#), "{logs}");
    assert!(!logs.contains(CANARY), "{logs}");
    assert!(!logs.contains("127.0.0.1:1"), "{logs}");
    let _ = std::fs::remove_dir_all(&dir);
}
