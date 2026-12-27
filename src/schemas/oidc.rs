use serde::Serialize;

use crate::domain::{PublicOrigin, SigningKey};

#[derive(Debug, Serialize)]
pub struct DiscoveryResponse {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    userinfo_endpoint: String,
    jwks_uri: String,
    end_session_endpoint: String,
    scopes_supported: [&'static str; 5],
    response_types_supported: [&'static str; 1],
    response_modes_supported: [&'static str; 1],
    grant_types_supported: [&'static str; 2],
    subject_types_supported: [&'static str; 1],
    id_token_signing_alg_values_supported: [&'static str; 1],
    claims_supported: [&'static str; 13],
    token_endpoint_auth_methods_supported: [&'static str; 2],
    code_challenge_methods_supported: [&'static str; 1],
    request_uri_parameter_supported: bool,
    authorization_response_iss_parameter_supported: bool,
}

impl DiscoveryResponse {
    pub fn new(origin: &PublicOrigin) -> Self {
        let issuer = origin.issuer();
        Self {
            issuer: issuer.to_owned(),
            authorization_endpoint: format!("{issuer}/oidc/authorize"),
            token_endpoint: format!("{issuer}/oidc/token"),
            userinfo_endpoint: format!("{issuer}/oidc/userinfo"),
            jwks_uri: format!("{issuer}/oidc/jwks"),
            end_session_endpoint: format!("{issuer}/oidc/logout"),
            scopes_supported: ["openid", "profile", "email", "groups", "offline_access"],
            response_types_supported: ["code"],
            response_modes_supported: ["query"],
            grant_types_supported: ["authorization_code", "refresh_token"],
            subject_types_supported: ["public"],
            id_token_signing_alg_values_supported: ["RS256"],
            claims_supported: [
                "iss",
                "sub",
                "aud",
                "exp",
                "iat",
                "auth_time",
                "nonce",
                "sid",
                "preferred_username",
                "name",
                "email",
                "email_verified",
                "groups",
            ],
            token_endpoint_auth_methods_supported: ["client_secret_basic", "client_secret_post"],
            code_challenge_methods_supported: ["S256"],
            request_uri_parameter_supported: false,
            authorization_response_iss_parameter_supported: true,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct JwkResponse {
    kty: &'static str,
    #[serde(rename = "use")]
    key_use: &'static str,
    alg: &'static str,
    kid: String,
    n: String,
    e: String,
}

impl JwkResponse {
    pub fn new(key: &SigningKey) -> Self {
        Self {
            kty: "RSA",
            key_use: "sig",
            alg: "RS256",
            kid: key.kid().to_owned(),
            n: key.modulus().to_owned(),
            e: key.exponent().to_owned(),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct JwkSetResponse {
    keys: [JwkResponse; 1],
}

impl JwkSetResponse {
    pub fn new(key: &SigningKey) -> Self {
        Self {
            keys: [JwkResponse::new(key)],
        }
    }
}
