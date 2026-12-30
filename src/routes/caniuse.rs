use crate::error::{AppError, AppResult};
use crate::state::AppState;
use axum::extract::RawQuery;
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{json, Value};
use std::collections::HashSet;

const SUPPORTED_CAPABILITIES: &[&str] = &[
    "waveform",
    "total_duration_order",
    "loudnorm_version_2",
    "transcode_version_2",
    "playlists",
    "work_files",
    // 新增能力标记
    "illustrators",
    "http_scan",
];

async fn check_caniuse(RawQuery(raw_query): RawQuery) -> AppResult<Json<Value>> {
    let raw = raw_query.unwrap_or_default();
    let mut names: Vec<String> = Vec::new();
    for (k, v) in url::form_urlencoded::parse(raw.as_bytes()) {
        if k == "apiName" {
            for piece in v.split(',') {
                let trimmed = piece.trim();
                if !trimmed.is_empty() {
                    names.push(trimmed.to_string());
                }
            }
        }
    }

    if names.is_empty() {
        return Err(AppError::bad_request("apiName 不能为空"));
    }

    let mut seen = HashSet::new();
    let mut results = Vec::new();
    for name in names {
        let lower = name.to_lowercase();
        if !seen.insert(lower.clone()) {
            continue;
        }
        let supported = SUPPORTED_CAPABILITIES.contains(&lower.as_str());
        results.push(json!({
            "apiName": name,
            "supported": supported,
        }));
    }

    Ok(Json(json!({ "results": results })))
}

pub fn router() -> Router<AppState> {
    Router::new().route("/", get(check_caniuse))
}
