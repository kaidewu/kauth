use std::sync::Arc;

use axum::extract::State;
use axum::http::HeaderName;
use axum::http::header::CACHE_CONTROL;
use axum::routing::get;
use axum::{Json, Router};

use crate::domain::{PublicOrigin, SigningKey};
use crate::schemas::{DiscoveryResponse, JwkSetResponse};

const NO_CACHE: [(HeaderName, &str); 1] = [(CACHE_CONTROL, "no-cache")];

pub(super) fn oidc_router<S>(origin: PublicOrigin, key: Arc<SigningKey>) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    let keys = Router::new().route("/oidc/jwks", get(jwks)).with_state(key);
    Router::new()
        .route("/.well-known/openid-configuration", get(discovery))
        .with_state(origin)
        .merge(keys)
}

async fn discovery(
    State(origin): State<PublicOrigin>,
) -> ([(HeaderName, &'static str); 1], Json<DiscoveryResponse>) {
    (NO_CACHE, Json(DiscoveryResponse::new(&origin)))
}

async fn jwks(
    State(key): State<Arc<SigningKey>>,
) -> ([(HeaderName, &'static str); 1], Json<JwkSetResponse>) {
    (NO_CACHE, Json(JwkSetResponse::new(&key)))
}
