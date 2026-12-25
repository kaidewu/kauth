use std::sync::Arc;

use axum::extract::rejection::JsonRejection;
use axum::extract::{RawQuery, State};
use axum::http::{StatusCode, header::CACHE_CONTROL};
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};

use super::ApiError;
use crate::schemas::{BeginEnrollmentRequest, FinishEnrollmentRequest};
use crate::services::{EnrollmentError, EnrollmentService};

pub(super) const NO_STORE: [(axum::http::HeaderName, &str); 1] = [(CACHE_CONTROL, "no-store")];

pub(super) fn enrollment_router<S>(service: Arc<EnrollmentService>) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    Router::new()
        .route("/api/v1/enrollment/options", post(options))
        .route("/api/v1/enrollment/credential", post(credential))
        .with_state(service)
}

async fn options(
    State(service): State<Arc<EnrollmentService>>,
    RawQuery(query): RawQuery,
    body: Result<Json<BeginEnrollmentRequest>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let request = accept(query, body)?;
    let response = service.begin(&request.username, &request.code).await?;
    Ok((NO_STORE, Json(response)))
}

async fn credential(
    State(service): State<Arc<EnrollmentService>>,
    RawQuery(query): RawQuery,
    body: Result<Json<FinishEnrollmentRequest>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let request = accept(query, body)?;
    service
        .finish(request.ceremony_id, &request.credential)
        .await?;
    Ok((StatusCode::NO_CONTENT, NO_STORE))
}

/// The extractor's own rejection text can echo input, so it is discarded.
pub(super) fn accept<T>(
    query: Option<String>,
    body: Result<Json<T>, JsonRejection>,
) -> Result<T, ApiError> {
    match (query, body) {
        (None, Ok(Json(request))) => Ok(request),
        _ => Err(ApiError::InvalidRequest),
    }
}

impl From<EnrollmentError> for ApiError {
    fn from(error: EnrollmentError) -> Self {
        match error {
            EnrollmentError::Rejected(_) => Self::EnrollmentRejected,
            EnrollmentError::Unavailable(_) => Self::Unavailable,
            EnrollmentError::Internal => Self::Internal,
        }
    }
}
