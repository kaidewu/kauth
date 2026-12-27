use crate::domain::{AuditPage, AuditQuery};
use crate::storage::{Dependencies, DependencyError, PostgresStore, SharedDependencies};

pub struct AuditService {
    dependencies: SharedDependencies,
}

impl AuditService {
    pub fn new(dependencies: SharedDependencies) -> Self {
        Self { dependencies }
    }

    pub async fn list(&self, query: &AuditQuery) -> Result<AuditPage, DependencyError> {
        self.dependencies()?
            .postgres
            .audit_events(query)
            .await
            .map_err(unavailable("postgres"))
    }

    /// Deletes what is past the retention. A failure is logged and left for the next run.
    pub async fn expire(&self) {
        let mut deleted = 0;
        match self.delete_expired(&mut deleted).await {
            Ok(names) => tracing::info!(event = "audit_events_expired", deleted, names),
            Err(error) => tracing::warn!(
                event = "audit_expiry_failed",
                kind = error.as_str(),
                deleted
            ),
        }
    }

    /// The count of deleted names; `deleted` counts the events also when a later step fails.
    async fn delete_expired(&self, deleted: &mut u64) -> Result<u64, DependencyError> {
        let postgres = &self.dependencies()?.postgres;
        loop {
            let batch = postgres.delete_expired_events().await?;
            *deleted += batch;
            if batch < PostgresStore::EXPIRY_BATCH.unsigned_abs() {
                break;
            }
        }
        postgres.delete_unused_names().await
    }

    fn dependencies(&self) -> Result<&Dependencies, DependencyError> {
        self.dependencies
            .get()
            .ok_or_else(|| unavailable("startup")(DependencyError::Other))
    }
}

fn unavailable(dependency: &'static str) -> impl Fn(DependencyError) -> DependencyError {
    move |error| {
        tracing::warn!(
            event = "audit_unavailable",
            dependency,
            kind = error.as_str()
        );
        error
    }
}
