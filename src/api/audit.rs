use std::sync::Arc;

use axum::extract::{FromRef, RawQuery, State};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};

use super::ApiError;
use super::enrollment::NO_STORE;
use super::session::AdministratorSession;
use crate::domain::AuditQuery;
use crate::schemas::AuditEventListResponse;
use crate::services::{AuditService, SessionService};

#[derive(Clone)]
struct AuditState {
    audit: Arc<AuditService>,
    sessions: Arc<SessionService>,
}

impl FromRef<AuditState> for Arc<SessionService> {
    fn from_ref(state: &AuditState) -> Self {
        state.sessions.clone()
    }
}

pub(super) fn audit_router<S>(audit: Arc<AuditService>, sessions: Arc<SessionService>) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    Router::new()
        .route("/api/v1/audit-events", get(list))
        .with_state(AuditState { audit, sessions })
}

// `AdministratorSession` stays the first fallible extractor, as for accounts.
async fn list(
    State(state): State<AuditState>,
    _: AdministratorSession,
    RawQuery(query): RawQuery,
) -> Result<impl IntoResponse, ApiError> {
    let query = AuditQuery::parse(query.as_deref()).map_err(|_| ApiError::InvalidRequest)?;
    let page = state.audit.list(&query).await;
    let page = page.map_err(|_| ApiError::Unavailable)?;
    Ok((NO_STORE, Json(AuditEventListResponse::from(page))))
}
