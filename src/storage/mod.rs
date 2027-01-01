mod access;
mod account;
mod application;
mod audit;
mod authorization;
mod bootstrap;
mod enrollment;
mod error;
mod group;
mod passkey;
mod postgres;
mod recovery;
mod redis;
mod renewal;
mod session;
mod sign_in;
mod theme;
mod theme_version;

use std::sync::{Arc, OnceLock};

pub use access::decide_access;
pub use authorization::ExchangeDecision;
pub use bootstrap::{BootstrapOutcome, InitialAdministratorOutcome, IssuedCode, ReissueOutcome};
pub use enrollment::VerifiedCode;
pub use error::DependencyError;
pub use postgres::PostgresStore;
pub use redis::EphemeralStore;
pub use sign_in::SignInCandidate;
pub use theme_version::{Bodies, SavedFile, ThemeLayout};

#[derive(Clone)]
pub struct Dependencies {
    pub postgres: PostgresStore,
    pub redis: EphemeralStore,
}

/// Set once by startup; empty until then.
pub type SharedDependencies = Arc<OnceLock<Dependencies>>;
