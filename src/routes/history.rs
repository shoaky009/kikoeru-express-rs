use crate::auth::AuthUser;
use crate::db::history::{delete_play_history, get_play_history, update_play_history};
use crate::error::{AppError, AppResult};
use crate::state::AppState;
use axum::extract::{Query, State};
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Debug, Deserialize)]
struct GetHistoryQuery {
    page: Option<usize>,
    sort: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PutHistoryBody {
    work_id: i64,
    state: Value,
}

#[derive(Debug, Deserialize)]
struct DeleteHistoryBody {
    work_id: i64,
}

async fn list_history(
    State(state): State<AppState>,
    user: AuthUser,
    Query(q): Query<GetHistoryQuery>,
) -> AppResult<Json<Value>> {
    let cfg = state.config.read().await.clone();
    let page_size = cfg.page_size.max(1);
    let current_page = q.page.unwrap_or(1).max(1);
    let offset = ((current_page - 1) * page_size) as i64;
    let sort = q.sort.as_deref().unwrap_or("desc");
    let username = if cfg.auth { &user.name } else { "admin" };

    let (works, total_count) =
        get_play_history(&state.db, &cfg, username, sort, page_size as i64, offset).await?;

    Ok(Json(json!({
        "works": works,
        "pagination": {
            "currentPage": current_page,
            "pageSize": page_size,
            "totalCount": total_count,
        }
    })))
}

async fn put_history(
    State(state): State<AppState>,
    user: AuthUser,
    Json(body): Json<PutHistoryBody>,
) -> AppResult<Json<Value>> {
    if !body.state.is_object() {
        return Err(AppError::bad_request("state 必须是对象"));
    }
    let auth = state.config.read().await.auth;
    let username = if auth { user.name.as_str() } else { "admin" };
    let serialized = serde_json::to_string(&body.state).unwrap_or_else(|_| "{}".into());
    update_play_history(&state.db, username, body.work_id, &serialized).await?;
    Ok(Json(json!({ "message": "更新历史成功" })))
}

async fn remove_history(
    State(state): State<AppState>,
    user: AuthUser,
    Json(body): Json<DeleteHistoryBody>,
) -> AppResult<Json<Value>> {
    let auth = state.config.read().await.auth;
    let username = if auth { user.name.as_str() } else { "admin" };
    delete_play_history(&state.db, username, body.work_id).await?;
    Ok(Json(json!({ "message": "删除历史记录成功" })))
}

pub fn router() -> Router<AppState> {
    Router::new().route(
        "/",
        get(list_history).put(put_history).delete(remove_history),
    )
}
