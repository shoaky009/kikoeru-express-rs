use crate::config::APP_VERSION;
use crate::error::AppResult;
use crate::state::AppState;
use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{json, Value};

async fn get_version(State(state): State<AppState>) -> AppResult<Json<Value>> {
    let notify_user = state.config.read().await.check_update;
    Ok(Json(json!({
        "current": APP_VERSION,
        "latest_stable": null,
        "latest_release": null,
        "update_available": false,
        "notifyUser": notify_user,
        "lockFileExists": false,
        "lockReason": null,
    })))
}

pub fn router() -> Router<AppState> {
    Router::new().route("/", get(get_version))
}
