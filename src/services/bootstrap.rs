use crate::domain::Username;
use crate::storage::{BootstrapOutcome, DependencyError, PostgresStore, ReissueOutcome};

/// Reached by the operator CLI only; no HTTP route uses it.
pub struct BootstrapService {
    store: PostgresStore,
}

impl BootstrapService {
    pub fn new(store: PostgresStore) -> Self {
        Self { store }
    }

    pub async fn bootstrap(
        &self,
        username: &Username,
    ) -> Result<BootstrapOutcome, DependencyError> {
        self.store.bootstrap_administrator(username).await
    }

    pub async fn reissue(&self) -> Result<ReissueOutcome, DependencyError> {
        self.store.reissue_administrator_code().await
    }

    pub async fn recover(&self) -> Result<ReissueOutcome, DependencyError> {
        self.store.recover_administrator().await
    }
}
