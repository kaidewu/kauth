use std::ffi::OsString;
use std::io::{self, BufRead, Read, Write};
use std::process::ExitCode;

use crate::app::{EXIT_CONFIG, EXIT_FATAL};
use crate::config::{LogLevel, Settings};
use crate::domain::{CODE_LIFETIME_MS, Username};
use crate::services::BootstrapService;
use crate::storage::{
    BootstrapOutcome, DependencyError, IssuedCode, PostgresStore, ReissueOutcome,
};
use crate::telemetry;

const EXIT_REFUSED: u8 = 3;
const MAX_USERNAME_LINE: u64 = 256;
const USAGE: &str = "usage: kauth [bootstrap-admin | reissue-admin-code | recover-admin]";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Serve,
    BootstrapAdmin,
    ReissueAdminCode,
    RecoverAdmin,
}

impl Command {
    pub fn parse(args: &[OsString]) -> Option<Self> {
        match args {
            [] => Some(Self::Serve),
            [arg] if arg == "bootstrap-admin" => Some(Self::BootstrapAdmin),
            [arg] if arg == "reissue-admin-code" => Some(Self::ReissueAdminCode),
            [arg] if arg == "recover-admin" => Some(Self::RecoverAdmin),
            _ => None,
        }
    }
}

#[derive(Debug, thiserror::Error)]
enum CliError {
    #[error("configuration error")]
    Config,
    #[error("invalid username")]
    Username,
    #[error("refused: {0}")]
    Refused(&'static str),
    #[error("database error: {0}")]
    Dependency(#[from] DependencyError),
    #[error("input or output failed")]
    Io(#[from] io::Error),
}

impl CliError {
    fn exit_code(&self) -> u8 {
        match self {
            Self::Config | Self::Username => EXIT_CONFIG,
            Self::Refused(_) => EXIT_REFUSED,
            Self::Dependency(_) | Self::Io(_) => EXIT_FATAL,
        }
    }
}

pub async fn run(args: Vec<OsString>) -> ExitCode {
    let result = match Command::parse(&args) {
        None => {
            let _ = writeln!(io::stderr(), "{USAGE}");
            return ExitCode::from(EXIT_CONFIG);
        }
        Some(Command::Serve) => {
            return match crate::app::run().await {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => ExitCode::from(error.exit_code()),
            };
        }
        Some(command) => administer(command).await,
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(io::stderr(), "{error}");
            ExitCode::from(error.exit_code())
        }
    }
}

async fn administer(command: Command) -> Result<(), CliError> {
    let level = std::env::var(crate::config::ENV_LOG)
        .ok()
        .and_then(|raw| LogLevel::parse(&raw))
        .unwrap_or_default();
    telemetry::init(level, io::stderr);
    let settings = Settings::from_env().map_err(|e| {
        tracing::error!(
            event = "config_error",
            variable = e.variable,
            reason = e.reason.as_str()
        );
        CliError::Config
    })?;
    let username = match command {
        Command::BootstrapAdmin => Some(read_username()?),
        _ => None,
    };
    let store =
        PostgresStore::connect(&settings.database_url, settings.database_ca_file.as_deref())
            .await?;
    let service = BootstrapService::new(store);

    let issued = match username {
        Some(username) => match service.bootstrap(&username).await? {
            BootstrapOutcome::Created(issued) => {
                tracing::info!(event = "bootstrap_completed", account_id = %issued.account_id);
                issued
            }
            BootstrapOutcome::AlreadyInitialized => return Err(refused("already_initialized")),
        },
        None => {
            let recovery = command == Command::RecoverAdmin;
            let outcome = if recovery {
                service.recover().await?
            } else {
                service.reissue().await?
            };
            match outcome {
                ReissueOutcome::Issued(issued) => {
                    if recovery {
                        tracing::info!(event = "administrator_recovered", account_id = %issued.account_id);
                    }
                    issued
                }
                ReissueOutcome::Refused(reason) => return Err(refused(reason.as_str())),
            }
        }
    };
    print_code(&issued, settings.public_origin.issuer())?;
    Ok(())
}

fn refused(reason: &'static str) -> CliError {
    tracing::warn!(event = "bootstrap_refused", reason);
    CliError::Refused(reason)
}

fn read_username() -> Result<Username, CliError> {
    let mut prompt = io::stderr();
    write!(prompt, "Username: ")?;
    prompt.flush()?;
    let mut line = Vec::new();
    io::stdin()
        .lock()
        .take(MAX_USERNAME_LINE)
        .read_until(b'\n', &mut line)?;
    std::str::from_utf8(&line)
        .ok()
        .and_then(|line| Username::parse(line).ok())
        .ok_or(CliError::Username)
}

fn print_code(issued: &IssuedCode, origin: &str) -> io::Result<()> {
    let mut out = io::stdout().lock();
    writeln!(out, "username: {}", issued.username.as_str())?;
    writeln!(out, "code: {}", issued.code.expose())?;
    writeln!(out, "expires in {} seconds", CODE_LIFETIME_MS / 1000)?;
    writeln!(out, "enroll at: {origin}/enroll")?;
    out.flush()
}
