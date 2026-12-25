use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use uuid::Uuid;

use super::TestDatabase;
use super::signing_key::signing_key_pem;

const ORIGIN: &str = "https://auth.kauth.test";

/// The real binary with a scratch directory that lives as long as this value.
pub struct Service {
    child: Option<Child>,
    pub dir: PathBuf,
    env: Vec<(&'static str, String)>,
    web: PathBuf,
    public_port: u16,
    health_port: u16,
}

impl Service {
    pub fn new(database: &TestDatabase) -> Self {
        let web = Path::new(env!("CARGO_MANIFEST_DIR")).join("web");
        assert!(
            web.join("dist/audit.html").is_file(),
            "web/dist is missing; run `pnpm build` in web/"
        );
        let dir = std::env::temp_dir().join(format!("kauth-browser-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("scratch");
        let env = service_env(database, &dir);
        Self {
            child: None,
            dir,
            env,
            web,
            public_port: free_port(),
            health_port: free_port(),
        }
    }

    pub fn log_file(&self) -> PathBuf {
        self.dir.join("service.log")
    }

    /// Starts on the same ports every time and appends to the same log.
    pub async fn start(&mut self) -> bool {
        let output = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.log_file())
            .expect("log file");
        let child = Command::new(env!("CARGO_BIN_EXE_kauth"))
            .env_clear()
            .envs(self.env.iter().cloned())
            .env(
                "KAUTH_LISTEN_ADDR",
                format!("127.0.0.1:{}", self.public_port),
            )
            .env(
                "KAUTH_HEALTH_ADDR",
                format!("127.0.0.1:{}", self.health_port),
            )
            .env("KAUTH_WEB_DIR", self.web.join("dist"))
            .stdout(output.try_clone().expect("log handle"))
            .stderr(output)
            .spawn()
            .expect("spawn service");
        self.child = Some(child);
        let deadline = Instant::now() + Duration::from_secs(30);
        while !ready(self.health_port) && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        ready(self.health_port)
    }

    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    /// Runs one browser test file against this service.
    pub fn playwright(&self, file: &str) -> bool {
        Command::new("pnpm")
            .args(["exec", "playwright", "test", file])
            .current_dir(&self.web)
            .envs(self.env.iter().cloned())
            .env("KAUTH_E2E_BINARY", env!("CARGO_BIN_EXE_kauth"))
            .env("KAUTH_E2E_PORT", self.public_port.to_string())
            .env("KAUTH_E2E_LOG_FILE", self.log_file())
            .env("KAUTH_E2E_DIR", &self.dir)
            .stdin(Stdio::null())
            .status()
            .expect("run pnpm")
            .success()
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.stop();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .expect("free port")
        .port()
}

fn ready(port: u16) -> bool {
    let Ok(mut stream) = TcpStream::connect(("127.0.0.1", port)) else {
        return false;
    };
    let request = "GET /healthz/ready HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";
    let mut response = String::new();
    stream.write_all(request.as_bytes()).is_ok()
        && stream.read_to_string(&mut response).is_ok()
        && response.starts_with("HTTP/1.1 200")
}

fn service_env(database: &TestDatabase, dir: &Path) -> Vec<(&'static str, String)> {
    let redis = std::env::var("KAUTH_TEST_REDIS_URL").expect("KAUTH_TEST_REDIS_URL must be set");
    std::fs::write(dir.join("db"), database.url().expose()).expect("db file");
    std::fs::write(dir.join("redis"), redis).expect("redis file");
    std::fs::write(dir.join("signing-key"), signing_key_pem()).expect("signing key file");
    let path = |name: &str| dir.join(name).display().to_string();
    let mut env = vec![
        ("KAUTH_PUBLIC_URL", ORIGIN.to_owned()),
        ("KAUTH_DATABASE_URL_FILE", path("db")),
        ("KAUTH_REDIS_URL_FILE", path("redis")),
        ("KAUTH_SIGNING_KEY_FILE", path("signing-key")),
        ("KAUTH_LOG", "debug".to_owned()),
    ];
    if let Ok(ca) = std::env::var("KAUTH_DEPENDENCY_CA_FILE") {
        env.push(("KAUTH_DATABASE_CA_FILE", ca.clone()));
        env.push(("KAUTH_REDIS_CA_FILE", ca));
    }
    env
}
