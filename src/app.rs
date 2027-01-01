use std::io;
use std::net::SocketAddr;
use std::sync::Arc;

use tokio::net::{TcpListener, TcpSocket};
use tokio::sync::watch;

use crate::api::{PublicServices, health_router, public_router};
use crate::config::{ConfigError, LogLevel, Settings};
use crate::domain::{RelyingPartyError, relying_party};
use crate::services::{
    AccountService, ApplicationService, AuditService, AuthorizationService, EnrollmentService,
    GroupService, HealthService, PasskeyService, SessionService, SignInService, SignOutService,
    ThemeService, TokenService,
};
use crate::startup::{Startup, daily};
use crate::storage::{DependencyError, SharedDependencies};
use crate::telemetry;

pub const EXIT_FATAL: u8 = 1;
pub const EXIT_CONFIG: u8 = 2;

/// The kernel charges unsent bytes to the container, so slow readers must not grow it unbounded.
const PUBLIC_SEND_BUFFER: u32 = 32 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("configuration error")]
    Config(#[from] ConfigError),
    #[error("configuration error")]
    RelyingParty(#[from] RelyingPartyError),
    #[error("bind failed")]
    Bind {
        listener: &'static str,
        #[source]
        source: io::Error,
    },
    #[error("server failed")]
    Serve(#[source] io::Error),
    #[error("startup failed")]
    Startup(#[source] DependencyError),
}

impl AppError {
    pub fn exit_code(&self) -> u8 {
        match self {
            Self::Config(_) | Self::RelyingParty(_) => EXIT_CONFIG,
            Self::Bind { .. } | Self::Serve(_) | Self::Startup(_) => EXIT_FATAL,
        }
    }
}

pub struct App {
    settings: Settings,
    dependencies: SharedDependencies,
    health: Arc<HealthService>,
}

pub struct BoundApp {
    app: App,
    services: PublicServices,
    public: TcpListener,
    health: TcpListener,
}

impl App {
    pub fn new(settings: Settings) -> Self {
        let dependencies = SharedDependencies::default();
        Self {
            settings,
            health: Arc::new(HealthService::new(dependencies.clone())),
            dependencies,
        }
    }

    pub async fn bind(self) -> Result<BoundApp, AppError> {
        let webauthn = relying_party(&self.settings.public_origin)?;
        let services = PublicServices {
            enrollment: Arc::new(EnrollmentService::new(
                self.dependencies.clone(),
                webauthn.clone(),
            )),
            sign_in: Arc::new(SignInService::new(
                self.dependencies.clone(),
                webauthn.clone(),
            )),
            passkeys: Arc::new(PasskeyService::new(self.dependencies.clone(), webauthn)),
            sessions: Arc::new(SessionService::new(self.dependencies.clone())),
            accounts: Arc::new(AccountService::new(self.dependencies.clone())),
            groups: Arc::new(GroupService::new(self.dependencies.clone())),
            applications: Arc::new(ApplicationService::new(self.dependencies.clone())),
            audit: Arc::new(AuditService::new(self.dependencies.clone())),
            authorization: Arc::new(AuthorizationService::new(
                self.dependencies.clone(),
                self.settings.public_origin.clone(),
            )),
            token: Arc::new(TokenService::new(
                self.dependencies.clone(),
                self.settings.public_origin.clone(),
                self.settings.signing_key.clone(),
            )),
            sign_out: Arc::new(SignOutService::new(
                self.dependencies.clone(),
                self.settings.public_origin.clone(),
                self.settings.signing_key.clone(),
            )),
            themes: Arc::new(ThemeService::new(self.dependencies.clone())),
            origin: self.settings.public_origin.clone(),
            signing_key: self.settings.signing_key.clone(),
        };
        let health = bind("health", self.settings.health_addr).await?;
        let public = bind_public(self.settings.listen_addr).map_err(|source| AppError::Bind {
            listener: "public",
            source,
        })?;
        Ok(BoundApp {
            app: self,
            services,
            public,
            health,
        })
    }
}

impl BoundApp {
    pub fn public_addr(&self) -> io::Result<SocketAddr> {
        self.public.local_addr()
    }

    pub fn health_addr(&self) -> io::Result<SocketAddr> {
        self.health.local_addr()
    }

    pub async fn serve(
        self,
        shutdown: impl Future<Output = ()> + Send + 'static,
    ) -> Result<(), AppError> {
        let (stop_tx, stop_rx) = watch::channel(false);
        let stop_tx = Arc::new(stop_tx);
        let signal_tx = stop_tx.clone();
        tokio::spawn(async move {
            shutdown.await;
            let _ = signal_tx.send(true);
        });
        let startup = Startup::new(&self.app.settings, self.app.dependencies.clone());
        let audit = self.services.audit.clone();
        let startup_task = tokio::spawn(async move {
            let outcome = startup.run().await;
            if outcome.is_err() {
                let _ = stop_tx.send(true);
            } else {
                daily(|| audit.expire()).await;
            }
            outcome
        });
        let stopped = |mut rx: watch::Receiver<bool>| async move {
            let _ = rx.wait_for(|stop| *stop).await;
        };

        // A bare `Router` is rebuilt for every connection, at some 150 KiB each.
        let public = public_router(&self.app.settings.web_dir, self.services).into_make_service();
        let health = health_router(self.app.health.clone());
        let (public_result, health_result) = tokio::join!(
            axum::serve(self.public, public).with_graceful_shutdown(stopped(stop_rx.clone())),
            axum::serve(self.health, health).with_graceful_shutdown(stopped(stop_rx)),
        );
        startup_task.abort();
        if let Ok(Err(error)) = startup_task.await {
            return Err(AppError::Startup(error));
        }
        public_result.and(health_result).map_err(AppError::Serve)
    }
}

async fn bind(listener: &'static str, addr: SocketAddr) -> Result<TcpListener, AppError> {
    TcpListener::bind(addr)
        .await
        .map_err(|source| AppError::Bind { listener, source })
}

/// `TcpListener::bind` with a send buffer that accepted sockets inherit.
fn bind_public(addr: SocketAddr) -> io::Result<TcpListener> {
    let socket = if addr.is_ipv4() {
        TcpSocket::new_v4()?
    } else {
        TcpSocket::new_v6()?
    };
    socket.set_reuseaddr(true)?;
    socket.set_send_buffer_size(PUBLIC_SEND_BUFFER)?;
    socket.bind(addr)?;
    socket.listen(128)
}

async fn termination_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let (Ok(mut term), Ok(mut int)) = (
        signal(SignalKind::terminate()),
        signal(SignalKind::interrupt()),
    ) else {
        tracing::error!(event = "signal_handler_failed");
        std::future::pending::<()>().await;
        return;
    };
    tokio::select! {
        _ = term.recv() => {}
        _ = int.recv() => {}
    }
}

pub async fn run() -> Result<(), AppError> {
    let level = std::env::var(crate::config::ENV_LOG)
        .ok()
        .and_then(|raw| LogLevel::parse(&raw))
        .unwrap_or_default();
    telemetry::init(level, std::io::stdout);

    let settings = Settings::from_env().inspect_err(|e| {
        tracing::error!(
            event = "config_error",
            variable = e.variable,
            reason = e.reason.as_str()
        );
    })?;
    tracing::info!(event = "starting", version = env!("CARGO_PKG_VERSION"));

    let bound = App::new(settings).bind().await.inspect_err(|e| match e {
        AppError::Bind { listener, source } => {
            tracing::error!(event = "bind_failed", listener, kind = ?source.kind());
        }
        AppError::RelyingParty(_) => tracing::error!(event = "relying_party_invalid"),
        _ => {}
    })?;
    tracing::info!(event = "listening");
    bound.serve(termination_signal()).await.inspect_err(|e| {
        if let AppError::Serve(source) = e {
            tracing::error!(event = "serve_failed", kind = ?source.kind());
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_accepted_connection_has_a_bounded_send_buffer() {
        let listener = bind_public(SocketAddr::from(([127, 0, 0, 1], 0))).unwrap();
        let address = listener.local_addr().unwrap();
        let (client, accepted) =
            tokio::join!(TcpSocket::new_v4().unwrap().connect(address), async {
                listener.accept().await.unwrap().0
            });
        client.unwrap();

        let accepted = TcpSocket::from_std_stream(accepted.into_std().unwrap());
        // Linux reports twice what was asked for.
        assert!(accepted.send_buffer_size().unwrap() <= 2 * PUBLIC_SEND_BUFFER);
    }
}
