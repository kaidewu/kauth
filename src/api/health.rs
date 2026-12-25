use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};

use super::unmatched;
use crate::schemas::{HealthResponse, HealthStatus};
use crate::services::HealthService;

pub fn health_router(service: Arc<HealthService>) -> Router {
    Router::new()
        .route("/healthz/live", get(live))
        .route("/healthz/ready", get(ready))
        .method_not_allowed_fallback(unmatched)
        .fallback(unmatched)
        .with_state(service)
}

async fn live(State(service): State<Arc<HealthService>>) -> (StatusCode, Json<HealthResponse>) {
    respond(service.live())
}

async fn ready(State(service): State<Arc<HealthService>>) -> (StatusCode, Json<HealthResponse>) {
    respond(service.ready().await)
}

fn respond(status: HealthStatus) -> (StatusCode, Json<HealthResponse>) {
    let code = match status {
        HealthStatus::Ok => StatusCode::OK,
        HealthStatus::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
    };
    (code, Json(HealthResponse { status }))
}
