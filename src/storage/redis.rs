use std::path::Path;
use std::time::Duration;

use redis::aio::{ConnectionManager, ConnectionManagerConfig};
use redis::{Client, TlsCertificates};
use uuid::Uuid;

use super::DependencyError;
use crate::domain::SecretUrl;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(1);
const SELF_CHECK_TTL: Duration = Duration::from_secs(10);

#[derive(Clone)]
pub struct EphemeralStore {
    conn: ConnectionManager,
}

impl EphemeralStore {
    pub async fn connect(url: &SecretUrl, ca_file: Option<&Path>) -> Result<Self, DependencyError> {
        let root_cert = match ca_file {
            Some(path) => Some(
                tokio::fs::read(path)
                    .await
                    .map_err(|_| DependencyError::Other)?,
            ),
            None => None,
        };
        let client = Client::build_with_tls(
            url.expose(),
            TlsCertificates {
                client_tls: None,
                root_cert,
            },
        )
        .map_err(|_| DependencyError::Other)?;
        let config = ConnectionManagerConfig::new()
            .set_connection_timeout(Some(CONNECT_TIMEOUT))
            .set_response_timeout(Some(RESPONSE_TIMEOUT))
            .set_number_of_retries(1);
        let conn = tokio::time::timeout(
            CONNECT_TIMEOUT,
            ConnectionManager::new_with_config(client, config),
        )
        .await
        .map_err(|_| DependencyError::Timeout)??;
        Ok(Self { conn })
    }

    pub async fn put_new_with_ttl(
        &self,
        key: &str,
        value: &str,
        ttl: Duration,
    ) -> Result<bool, DependencyError> {
        let millis = u64::try_from(ttl.as_millis()).map_err(|_| DependencyError::Other)?;
        let reply: Option<String> = redis::cmd("SET")
            .arg(key)
            .arg(value)
            .arg("PX")
            .arg(millis)
            .arg("NX")
            .query_async(&mut self.conn.clone())
            .await?;
        Ok(reply.is_some())
    }

    pub async fn get(&self, key: &str) -> Result<Option<String>, DependencyError> {
        let value = redis::cmd("GET")
            .arg(key)
            .query_async(&mut self.conn.clone())
            .await?;
        Ok(value)
    }

    /// Reads and deletes atomically, so a value is obtained at most once.
    pub async fn take(&self, key: &str) -> Result<Option<String>, DependencyError> {
        let value = redis::cmd("GETDEL")
            .arg(key)
            .query_async(&mut self.conn.clone())
            .await?;
        Ok(value)
    }

    pub async fn ttl_millis(&self, key: &str) -> Result<i64, DependencyError> {
        let ttl = redis::cmd("PTTL")
            .arg(key)
            .query_async(&mut self.conn.clone())
            .await?;
        Ok(ttl)
    }

    pub async fn ping(&self) -> Result<(), DependencyError> {
        let _: String = redis::cmd("PING")
            .query_async(&mut self.conn.clone())
            .await?;
        Ok(())
    }

    pub async fn self_check(&self) -> Result<(), DependencyError> {
        let key = format!("kauth:selfcheck:{}", Uuid::new_v4());
        let value = Uuid::new_v4().to_string();
        if !self.put_new_with_ttl(&key, &value, SELF_CHECK_TTL).await? {
            return Err(DependencyError::Protocol);
        }
        if self.get(&key).await?.as_deref() != Some(value.as_str()) {
            return Err(DependencyError::Protocol);
        }
        let ttl = self.ttl_millis(&key).await?;
        if ttl <= 0 || ttl > SELF_CHECK_TTL.as_millis() as i64 {
            return Err(DependencyError::Protocol);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn connect_to_closed_port_is_refused() {
        let url = SecretUrl::redis("rediss://u:p@127.0.0.1:1").unwrap();
        let result = EphemeralStore::connect(&url, None).await;
        assert_eq!(result.err(), Some(DependencyError::Refused));
    }

    #[tokio::test]
    async fn unreadable_ca_file_is_other() {
        let url = SecretUrl::redis("rediss://u:p@127.0.0.1:1").unwrap();
        let missing = Path::new("/nonexistent/kauth-test-ca.pem");
        let result = EphemeralStore::connect(&url, Some(missing)).await;
        assert_eq!(result.err(), Some(DependencyError::Other));
    }
}
