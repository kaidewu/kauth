use std::time::Duration;

use crate::schemas::HealthStatus;
use crate::storage::{DependencyError, SharedDependencies};

const PROBE_TIMEOUT: Duration = Duration::from_secs(1);

pub struct HealthService {
    dependencies: SharedDependencies,
}

impl HealthService {
    pub fn new(dependencies: SharedDependencies) -> Self {
        Self { dependencies }
    }

    pub fn live(&self) -> HealthStatus {
        HealthStatus::Ok
    }

    pub async fn ready(&self) -> HealthStatus {
        let Some(deps) = self.dependencies.get() else {
            return HealthStatus::Unavailable;
        };
        let (postgres, redis) =
            tokio::join!(probe(deps.postgres.ping()), probe(deps.redis.ping()),);
        if postgres && redis {
            HealthStatus::Ok
        } else {
            HealthStatus::Unavailable
        }
    }
}

async fn probe(ping: impl Future<Output = Result<(), DependencyError>>) -> bool {
    matches!(tokio::time::timeout(PROBE_TIMEOUT, ping).await, Ok(Ok(())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn live_is_ok_and_ready_is_unavailable_without_dependencies() {
        let service = HealthService::new(SharedDependencies::default());
        assert_eq!(service.live(), HealthStatus::Ok);
        assert_eq!(service.ready().await, HealthStatus::Unavailable);
    }

    #[tokio::test]
    async fn probe_requires_success_within_timeout() {
        assert!(probe(async { Ok(()) }).await);
        assert!(!probe(async { Err(DependencyError::Other) }).await);
        assert!(!probe(std::future::pending()).await);
    }
}
