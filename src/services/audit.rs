use crate::domain::{AuditPage, AuditQuery};
use crate::storage::{Dependencies, DependencyError, SharedDependencies};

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
