use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

use sqlx::migrate::Migrator;
use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions, PgSslMode};
use sqlx::{ConnectOptions, Connection};
use uuid::Uuid;

use super::DependencyError;
use crate::domain::SecretUrl;

static MIGRATOR: Migrator = sqlx::migrate!();

const MAX_CONNECTIONS: u32 = 5;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Clone)]
pub struct PostgresStore {
    pub(super) pool: PgPool,
}

impl PostgresStore {
    pub async fn connect(url: &SecretUrl, ca_file: Option<&Path>) -> Result<Self, DependencyError> {
        let options = Self::options(url, ca_file)?;
        let probe = tokio::time::timeout(CONNECT_TIMEOUT, options.connect())
            .await
            .map_err(|_| DependencyError::Timeout)??;
        let _ = probe.close().await;
        let pool = PgPoolOptions::new()
            .max_connections(MAX_CONNECTIONS)
            .acquire_timeout(CONNECT_TIMEOUT)
            .connect_lazy_with(options);
        Ok(Self { pool })
    }

    fn options(
        url: &SecretUrl,
        ca_file: Option<&Path>,
    ) -> Result<PgConnectOptions, DependencyError> {
        let mut options =
            PgConnectOptions::from_str(url.expose()).map_err(|_| DependencyError::Other)?;
        if options.get_host().starts_with('/') || options.get_socket().is_some() {
            return Err(DependencyError::Other);
        }
        options = options.ssl_mode(PgSslMode::VerifyFull);
        if let Some(ca) = ca_file {
            options = options.ssl_root_cert(ca);
        }
        Ok(options)
    }

    pub async fn migrate(&self) -> Result<(), DependencyError> {
        MIGRATOR.run(&self.pool).await.map_err(Into::into)
    }

    pub async fn applied_migrations(&self) -> Result<i64, DependencyError> {
        sqlx::query_scalar("SELECT count(*) FROM _sqlx_migrations WHERE success")
            .fetch_one(&self.pool)
            .await
            .map_err(Into::into)
    }

    pub async fn instance_id(&self) -> Result<Uuid, DependencyError> {
        sqlx::query_scalar("SELECT instance_id FROM kauth_instance")
            .fetch_one(&self.pool)
            .await
            .map_err(Into::into)
    }

    pub async fn ping(&self) -> Result<(), DependencyError> {
        sqlx::query("SELECT 1")
            .execute(&self.pool)
            .await
            .map(drop)
            .map_err(Into::into)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(raw: &str) -> SecretUrl {
        SecretUrl::postgres(raw).unwrap()
    }

    #[test]
    fn forces_verify_full_and_ca() {
        let options = PostgresStore::options(
            &url("postgres://u:p@db.example.internal/k"),
            Some(Path::new("/tmp/ca.pem")),
        )
        .unwrap();
        assert!(matches!(options.get_ssl_mode(), PgSslMode::VerifyFull));
    }

    #[test]
    fn rejects_unix_socket_host() {
        let result = PostgresStore::options(&url("postgres://u:p@%2Ftmp/k"), None);
        assert_eq!(result.err(), Some(DependencyError::Other));
        let result = PostgresStore::options(&url("postgres://u:p@h/k?host=/tmp"), None);
        assert_eq!(result.err(), Some(DependencyError::Other));
    }

    #[tokio::test]
    async fn connect_to_closed_port_is_refused() {
        let result = PostgresStore::connect(&url("postgres://u:p@127.0.0.1:1/k"), None).await;
        assert_eq!(result.err(), Some(DependencyError::Refused));
    }

    #[test]
    fn migrator_embeds_every_migration() {
        assert_eq!(MIGRATOR.iter().count(), 18);
    }
}
