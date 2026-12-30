use crate::auth::AuthUser;
use crate::db::reviews::{delete_user_review, get_works_with_reviews, update_user_review};
use crate::error::{AppError, AppResult};
use crate::state::AppState;
use axum::extract::{Query, State};
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Debug, Deserialize)]
struct GetReviewQuery {
    page: Option<usize>,
    order: Option<String>,
    sort: Option<String>,
    filter: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PutReviewQuery {
    star_only: Option<String>,
    progress_only: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PutReviewBody {
    work_id: i64,
    rating: Option<i64>,
    review_text: Option<String>,
    progress: Option<String>,
    #[serde(rename = "starOnly")]
    star_only: Option<bool>,
    #[serde(rename = "progressOnly")]
    progress_only: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct DeleteReviewQuery {
    work_id: i64,
}

const VALID_PROGRESS: &[&str] = &["marked", "listening", "listened", "replay", "postponed"];

async fn list_reviews(
    State(state): State<AppState>,
    user: AuthUser,
    Query(q): Query<GetReviewQuery>,
) -> AppResult<Json<Value>> {
    if let Some(ref f) = q.filter {
        if !VALID_PROGRESS.contains(&f.as_str()) {
            return Err(AppError::bad_request("无效的进度筛选值"));
        }
    }
    let cfg = state.config.read().await.clone();
    let page_size = cfg.page_size.max(1);
    let current_page = q.page.unwrap_or(1).max(1);
    let offset = ((current_page - 1) * page_size) as i64;
    let order = q.order.as_deref().unwrap_or("release");
    let sort = q.sort.as_deref().unwrap_or("desc");
    let username = if cfg.auth { &user.name } else { "admin" };

    let (works, total_count) = get_works_with_reviews(
        &state.db,
        &cfg,
        username,
        page_size as i64,
        offset,
        order,
        sort,
        q.filter.as_deref(),
    )
    .await?;

    Ok(Json(json!({
        "works": works,
        "pagination": {
            "currentPage": current_page,
            "pageSize": page_size,
            "totalCount": total_count,
        }
    })))
}

async fn put_review(
    State(state): State<AppState>,
    user: AuthUser,
    Query(q): Query<PutReviewQuery>,
    Json(body): Json<PutReviewBody>,
) -> AppResult<Json<Value>> {
    if let Some(ref p) = body.progress {
        if !p.is_empty() && !VALID_PROGRESS.contains(&p.as_str()) {
            return Err(AppError::bad_request("无效的 progress 值"));
        }
    }

    let auth = state.config.read().await.auth;
    let username = if auth { user.name.as_str() } else { "admin" };

    // 兼容原版：优先尊重 query 参数，未传时再读 body，默认值与原版一致 (starOnly=true, progressOnly=false)
    let star_only = match q.star_only.as_deref() {
        Some("false") => false,
        Some("true") => true,
        _ => body.star_only.unwrap_or(true),
    };
    let progress_only = match q.progress_only.as_deref() {
        Some("true") => true,
        Some("false") => false,
        _ => body.progress_only.unwrap_or(false),
    };

    update_user_review(
        &state.db,
        username,
        body.work_id,
        body.rating,
        body.review_text.as_deref(),
        body.progress.as_deref(),
        star_only,
        progress_only,
    )
    .await?;

    let msg = if progress_only {
        "更新进度成功"
    } else {
        "评价成功"
    };
    Ok(Json(json!({ "message": msg })))
}

async fn remove_review(
    State(state): State<AppState>,
    user: AuthUser,
    Query(q): Query<DeleteReviewQuery>,
) -> AppResult<Json<Value>> {
    let auth = state.config.read().await.auth;
    let username = if auth { user.name.as_str() } else { "admin" };
    delete_user_review(&state.db, username, q.work_id).await?;
    Ok(Json(json!({ "message": "删除标记成功" })))
}

pub fn router() -> Router<AppState> {
    Router::new().route("/", get(list_reviews).put(put_review).delete(remove_review))
}
