use std::path::PathBuf;
use std::time::Duration;

use tokio::time::MissedTickBehavior;

use crate::config::{InitialAdministrator, Settings};
use crate::domain::SecretUrl;
use crate::storage::{
    Dependencies, DependencyError, EphemeralStore, InitialAdministratorOutcome, PostgresStore,
    SharedDependencies,
};

const INITIAL_BACKOFF: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(30);
const MIGRATION_DEADLINE: Duration = Duration::from_secs(60);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

pub struct Startup {
    database_url: SecretUrl,
    redis_url: SecretUrl,
    database_ca_file: Option<PathBuf>,
    redis_ca_file: Option<PathBuf>,
    initial_administrator: Option<InitialAdministrator>,
    dependencies: SharedDependencies,
}

impl Startup {
    pub fn new(settings: &Settings, dependencies: SharedDependencies) -> Self {
        Self {
            database_url: settings.database_url.clone(),
            redis_url: settings.redis_url.clone(),
            database_ca_file: settings.database_ca_file.clone(),
            redis_ca_file: settings.redis_ca_file.clone(),
            initial_administrator: settings.initial_administrator.clone(),
            dependencies,
        }
    }

    pub async fn run(self) -> Result<(), DependencyError> {
        let postgres = retry("postgres", || {
            PostgresStore::connect(&self.database_url, self.database_ca_file.as_deref())
        })
        .await;
        migrate(&postgres).await?;
        let (instance_id, applied) = retry("postgres", || async {
            Ok((
                postgres.instance_id().await?,
                postgres.applied_migrations().await?,
            ))
        })
        .await;
        tracing::info!(
            event = "database_ready",
            instance_id = %instance_id,
            migrations_applied = applied
        );
        if let Some(initial) = &self.initial_administrator {
            let outcome = retry("postgres", || {
                postgres.prepare_initial_administrator(&initial.username, &initial.code)
            })
            .await;
            match outcome {
                InitialAdministratorOutcome::Created => {
                    tracing::info!(event = "initial_administrator_created");
                }
                InitialAdministratorOutcome::Renewed => {
                    tracing::info!(event = "initial_administrator_code_renewed");
                }
                InitialAdministratorOutcome::Ignored => {}
            }
        }

        let redis = retry("redis", || {
            EphemeralStore::connect(&self.redis_url, self.redis_ca_file.as_deref())
        })
        .await;
        retry("redis", || redis.self_check()).await;
        tracing::info!(event = "redis_self_check", status = "ok");

        let _ = self.dependencies.set(Dependencies { postgres, redis });
        tracing::info!(event = "ready");
        Ok(())
    }
}

async fn migrate(postgres: &PostgresStore) -> Result<(), DependencyError> {
    let outcome = tokio::time::timeout(MIGRATION_DEADLINE, postgres.migrate())
        .await
        .unwrap_or(Err(DependencyError::Migration { version: None }));
    outcome.inspect_err(|error| match error {
        DependencyError::Migration {
            version: Some(version),
        } => {
            tracing::error!(event = "migration_failed", version);
        }
        _ => tracing::error!(event = "migration_failed"),
    })
}

fn next_backoff(current: Duration) -> Duration {
    (current * 2).min(MAX_BACKOFF)
}

async fn retry<T, F, Fut>(dependency: &'static str, mut attempt: F) -> T
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, DependencyError>>,
{
    let mut delay = INITIAL_BACKOFF;
    loop {
        match attempt().await {
            Ok(value) => return value,
            Err(error) => {
                tracing::warn!(
                    event = "dependency_unavailable",
                    dependency,
                    kind = error.as_str()
                );
                tokio::time::sleep(delay).await;
                delay = next_backoff(delay);
            }
        }
    }
}

/// Runs `work` at once and then every 24 hours. It never returns.
pub async fn daily<F, Fut>(mut work: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = ()>,
{
    let mut interval = tokio::time::interval(DAY);
    interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        interval.tick().await;
        work().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_and_caps() {
        let mut delay = INITIAL_BACKOFF;
        let mut seen = vec![delay.as_secs()];
        for _ in 0..6 {
            delay = next_backoff(delay);
            seen.push(delay.as_secs());
        }
        assert_eq!(seen, [1, 2, 4, 8, 16, 30, 30]);
    }

    #[tokio::test(start_paused = true)]
    async fn retry_returns_after_transient_failures() {
        let mut calls = 0;
        let value = retry("test", || {
            calls += 1;
            let result = if calls < 3 {
                Err(DependencyError::Refused)
            } else {
                Ok(calls)
            };
            async move { result }
        })
        .await;
        assert_eq!(value, 3);
    }

    #[tokio::test(start_paused = true)]
    async fn daily_runs_at_once_and_then_every_day() {
        let start = tokio::time::Instant::now();
        let mut hours = Vec::new();
        let runs = daily(|| {
            hours.push(start.elapsed().as_secs() / 3600);
            async {}
        });
        let _ = tokio::time::timeout(DAY * 2 + DAY / 2, runs).await;
        assert_eq!(hours, [0, 24, 48]);
    }
}
