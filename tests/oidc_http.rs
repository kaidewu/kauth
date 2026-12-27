mod common;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, Response, StatusCode, header};
use common::contract::DOCUMENT;
use common::http::{ORIGIN, router_for, text};
use kauth::domain::SigningKey;
use kauth::storage::SharedDependencies;
use serde_json::{Value, json};
use tower::ServiceExt;

const DISCOVERY: &str = "/.well-known/openid-configuration";
const JWKS: &str = "/oidc/jwks";

/// No PostgreSQL and no Redis behind it.
fn router() -> Router {
    router_for(SharedDependencies::default(), ORIGIN, &std::env::temp_dir())
}

async fn send(method: Method, path: &str, headers: &[(&str, &str)]) -> Response<Body> {
    let mut request = Request::builder().method(method).uri(path);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let request = request.body(Body::empty()).expect("request");
    router().oneshot(request).await.expect("response")
}

async fn document(path: &str) -> Value {
    let response = send(Method::GET, path, &[]).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-cache");
    serde_json::from_str(&text(response).await).expect("json")
}

#[tokio::test]
async fn discovery_is_exactly_the_published_document() {
    assert_eq!(
        document(DISCOVERY).await,
        json!({
            "issuer": "https://auth.kauth.test",
            "authorization_endpoint": "https://auth.kauth.test/oidc/authorize",
            "token_endpoint": "https://auth.kauth.test/oidc/token",
            "userinfo_endpoint": "https://auth.kauth.test/oidc/userinfo",
            "jwks_uri": "https://auth.kauth.test/oidc/jwks",
            "end_session_endpoint": "https://auth.kauth.test/oidc/logout",
            "scopes_supported": ["openid", "profile", "email", "groups", "offline_access"],
            "claims_supported": [
                "iss", "sub", "aud", "exp", "iat", "auth_time", "nonce", "sid",
                "preferred_username", "name", "email", "email_verified", "groups",
            ],
            "response_types_supported": ["code"],
            "response_modes_supported": ["query"],
            "grant_types_supported": ["authorization_code", "refresh_token"],
            "subject_types_supported": ["public"],
            "id_token_signing_alg_values_supported": ["RS256"],
            "token_endpoint_auth_methods_supported": ["client_secret_basic", "client_secret_post"],
            "code_challenge_methods_supported": ["S256"],
            "request_uri_parameter_supported": false,
            "authorization_response_iss_parameter_supported": true,
        })
    );
}

#[tokio::test]
async fn key_set_holds_only_the_public_parts_of_the_key() {
    let key = SigningKey::from_pem(common::signing_key::signing_key_pem()).expect("test key");
    assert_eq!(
        document(JWKS).await,
        json!({"keys": [{
            "kty": "RSA",
            "use": "sig",
            "alg": "RS256",
            "kid": key.kid(),
            "n": key.modulus(),
            "e": key.exponent(),
        }]})
    );
}

#[tokio::test]
async fn request_headers_do_not_change_discovery() {
    let hostile = [
        ("host", "other.example"),
        ("x-forwarded-host", "other.example"),
        ("forwarded", "host=other.example;proto=http"),
    ];
    let plain = text(send(Method::GET, DISCOVERY, &[]).await).await;
    let forged = text(send(Method::GET, DISCOVERY, &hostile).await).await;
    assert_eq!(forged, plain);
}

#[tokio::test]
async fn user_info_answers_only_a_live_access_token_meant_for_it() {
    let key = SigningKey::from_pem(common::signing_key::signing_key_pem()).expect("test key");
    let audience = format!("{ORIGIN}/oidc/userinfo");
    let later = 4_102_444_800_i64;
    let cases = [
        (ORIGIN, audience.as_str(), later, StatusCode::OK),
        (ORIGIN, audience.as_str(), 1, StatusCode::UNAUTHORIZED),
        (ORIGIN, "another", later, StatusCode::UNAUTHORIZED),
        (
            "https://other.example",
            audience.as_str(),
            later,
            StatusCode::UNAUTHORIZED,
        ),
    ];
    for (iss, aud, exp, expected) in cases {
        let claims =
            json!({"iss": iss, "sub": "someone", "aud": aud, "exp": exp, "iat": 0, "jti": "id"});
        let token = key
            .sign_access_token(claims.to_string().as_bytes())
            .expect("sign");
        let bearer = format!("Bearer {token}");
        for method in [Method::GET, Method::POST] {
            let headers = [("authorization", bearer.as_str())];
            let response = send(method, "/oidc/userinfo", &headers).await;
            assert_eq!(response.status(), expected, "{iss} {aud} {exp}");
            if expected == StatusCode::UNAUTHORIZED {
                assert_eq!(
                    response.headers()[header::WWW_AUTHENTICATE],
                    r#"Bearer realm="kauth", error="invalid_token""#
                );
            }
        }
    }
}

#[tokio::test]
async fn writes_are_refused() {
    for path in [DISCOVERY, JWKS] {
        let response = send(Method::POST, path, &[]).await;
        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED, "{path}");
        assert_eq!(text(response).await, r#"{"error":"method_not_allowed"}"#);
    }
}

#[test]
fn management_contract_lists_no_protocol_path() {
    let document: Value = serde_json::from_str(DOCUMENT).expect("openapi.json");
    let paths = document["paths"].as_object().expect("paths");
    assert!(!paths.is_empty());
    assert!(paths.keys().all(|path| path.starts_with("/api/v1/")));
}
