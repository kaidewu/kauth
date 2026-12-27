use std::fmt;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::domain::{Application, BrowserToken};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegisterApplicationRequest {
    pub name: String,
    pub callbacks: Vec<String>,
    /// Optional, so that clients of 0.3.0 keep working.
    #[serde(default)]
    pub sign_out_addresses: Vec<String>,
}

impl fmt::Debug for RegisterApplicationRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RegisterApplicationRequest([redacted])")
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditApplicationRequest {
    pub name: String,
    pub callbacks: Vec<String>,
    /// Required: a default would erase them in silence.
    pub sign_out_addresses: Vec<String>,
}

impl fmt::Debug for EditApplicationRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("EditApplicationRequest([redacted])")
    }
}

#[derive(Serialize, Deserialize)]
pub struct ApplicationResponse {
    pub client_id: Uuid,
    pub name: String,
    pub callbacks: Vec<String>,
    pub sign_out_addresses: Vec<String>,
}

impl fmt::Debug for ApplicationResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ApplicationResponse([redacted])")
    }
}

impl From<Application> for ApplicationResponse {
    fn from(application: Application) -> Self {
        Self {
            client_id: application.id,
            name: application.name.as_str().to_owned(),
            callbacks: application.callbacks.iter().map(str::to_owned).collect(),
            sign_out_addresses: application
                .sign_out_addresses
                .iter()
                .map(str::to_owned)
                .collect(),
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ApplicationListResponse {
    pub applications: Vec<ApplicationResponse>,
}

#[derive(Serialize, Deserialize)]
pub struct ApplicationRegistrationResponse {
    pub application: ApplicationResponse,
    pub client_secret: String,
}

impl ApplicationRegistrationResponse {
    pub fn new(application: Application, secret: &BrowserToken) -> Self {
        Self {
            application: application.into(),
            client_secret: secret.expose(),
        }
    }
}

impl fmt::Debug for ApplicationRegistrationResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ApplicationRegistrationResponse([redacted])")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_shows_no_value() {
        let request: RegisterApplicationRequest = serde_json::from_str(
            r#"{"name":"canary","callbacks":["https://canary.kauth.test/cb"]}"#,
        )
        .unwrap();
        let edit: EditApplicationRequest = serde_json::from_str(
            r#"{"name":"canary","callbacks":["https://canary.kauth.test/cb"],
                "sign_out_addresses":["https://canary.kauth.test/bye"]}"#,
        )
        .unwrap();
        let response: ApplicationRegistrationResponse = serde_json::from_str(
            r#"{"application":{"client_id":"00000000-0000-0000-0000-000000000005",
                "name":"canary","callbacks":["https://canary.kauth.test/cb"],
                "sign_out_addresses":["https://canary.kauth.test/bye"]},
                "client_secret":"canary"}"#,
        )
        .unwrap();
        let shown = format!("{request:?}{edit:?}{response:?}{:?}", response.application);
        assert!(!shown.contains("canary"));
    }
}
