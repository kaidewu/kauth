//! The call of the sign-out page. No `Debug`: the request carries an ID token, and the answer
//! an address with the `state` of the application.

use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignOutCallRequest {
    /// The request of the application, in base64url without padding.
    pub request: String,
    /// The person said yes. Never read from the request of the application.
    pub confirmed: bool,
}

#[derive(Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum SignOutCallResponse {
    Confirm { username: String },
    SignedOut { return_to: Option<String> },
}
