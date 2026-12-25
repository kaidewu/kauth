use crate::domain::{ActiveSession, BrowserToken, TokenPurpose};
use crate::storage::{Dependencies, DependencyError, SharedDependencies};

pub struct SessionService {
    dependencies: SharedDependencies,
}

impl SessionService {
    pub fn new(dependencies: SharedDependencies) -> Self {
        Self { dependencies }
    }

    pub async fn authenticate(
        &self,
        token: &BrowserToken,
    ) -> Result<Option<ActiveSession>, DependencyError> {
        self.dependencies()?
            .postgres
            .use_session(&token.hash(TokenPurpose::Session))
            .await
            .map_err(unavailable("postgres"))
    }

    pub async fn end(&self, token: &BrowserToken) -> Result<(), DependencyError> {
        let ended = self
            .dependencies()?
            .postgres
            .end_session(&token.hash(TokenPurpose::Session))
            .await
            .map_err(unavailable("postgres"))?;
        if ended {
            tracing::info!(event = "session_ended");
        }
        Ok(())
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
            event = "session_unavailable",
            dependency,
            kind = error.as_str()
        );
        error
    }
}
