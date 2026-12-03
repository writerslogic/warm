// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use writerslogic_warm::core::documents::MAX_K;
use writerslogic_warm::{
    HistoryControl, HistoryError, HistoryOptions, HistoryRequest, HistoryRequestError,
};

use crate::auth::Scope;
use crate::documents::{dense, validate_document_id};
use crate::error::{ApiError, ApiResult};
use crate::request::{acquire, admit, blocking, json_bytes_response, parse, read_body};
use crate::tenants::AppState;

struct CancelOnDrop(HistoryControl);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

pub async fn query(State(state): State<Arc<AppState>>, req: Request) -> ApiResult {
    let (_, tenant) = admit(&state, &req, Scope::Read)?;
    let permit = acquire(&state).await?;
    let bytes = read_body(&state, req.into_body()).await?;
    let control = HistoryControl::with_deadline(
        Instant::now() + Duration::from_millis(state.cfg.history_timeout_ms),
    );
    let _cancel = CancelOnDrop(control.clone());
    let result = blocking(permit, move || {
        let mut query: HistoryRequest = parse(&bytes)?;
        match &mut query {
            HistoryRequest::Document { id, .. } | HistoryRequest::Vector { id, .. } => {
                validate_document_id(id)?;
            }
            HistoryRequest::Search { query, options, .. } => {
                if query.len() > 8192 {
                    return Err(ApiError::bad("query must be at most 8192 bytes"));
                }
                let max = state.cfg.max_top_k.min(MAX_K as u32);
                let k = options.k.get_or_insert(10.min(max));
                if !(1..=max).contains(k) {
                    return Err(ApiError::bad(format!("k must be 1..={max}")));
                }
                if let Some(vector) = &options.embedding {
                    dense(vector, state.cfg.input_dim, "embedding")?;
                }
            }
            HistoryRequest::Bounds | HistoryRequest::Revisions { .. } => {}
        }
        let core = state.core(&tenant)?;
        let options = HistoryOptions {
            max_state_bytes: state.cfg.max_history_state_bytes,
        };
        let result = core
            .query_history(&query, &options, Some(&control))
            .map_err(history_error)?;
        serde_json::to_vec(&result).map_err(ApiError::internal)
    })
    .await?;
    let mut response = json_bytes_response(StatusCode::OK, result);
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

fn history_error(error: anyhow::Error) -> ApiError {
    if let Some(request) = error.downcast_ref::<HistoryRequestError>() {
        let status = match request {
            HistoryRequestError::Invalid(_) => StatusCode::UNPROCESSABLE_ENTITY,
            HistoryRequestError::Cancelled | HistoryRequestError::DeadlineExceeded => {
                StatusCode::REQUEST_TIMEOUT
            }
            _ => return ApiError::from_core(error),
        };
        return ApiError::new(status, request.code(), request.to_string());
    }
    let Some(history) = error.downcast_ref::<HistoryError>() else {
        return ApiError::from_core(error);
    };
    let status = match history {
        HistoryError::GenerationNotRetained { .. }
        | HistoryError::BeforeRetained { .. }
        | HistoryError::NoTimeAnchor { .. }
        | HistoryError::CheckpointBase
        | HistoryError::Compacted => StatusCode::CONFLICT,
        HistoryError::PastEnd { .. }
        | HistoryError::NotFrameBoundary { .. }
        | HistoryError::IntervalInverted { .. } => StatusCode::UNPROCESSABLE_ENTITY,
        HistoryError::StateTooLarge { .. } | HistoryError::TooManyRevisions { .. } => {
            StatusCode::TOO_MANY_REQUESTS
        }
    };
    ApiError::new(status, history.code(), history.to_string())
}
