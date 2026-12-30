use crate::auth::{require_admin, AuthUser};
use crate::error::AppResult;
use crate::scanner::ScanStartRequest;
use crate::state::AppState;
use axum::extract::State;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures::Stream;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;
use std::convert::Infallible;
use std::time::Duration;

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct WorkQueueScopeBody {
    root_folders: Option<Vec<String>>,
}

async fn get_work_queue(State(state): State<AppState>, user: AuthUser) -> AppResult<Json<Value>> {
    require_admin(&state, &user, "只有 admin 账号能查看扫描队列状态.").await?;
    let concurrency = state.config.read().await.work_scan_concurrency;
    let status = state.work_queue.status(concurrency).await;
    Ok(Json(json!(status)))
}

async fn start_work_queue(
    State(state): State<AppState>,
    user: AuthUser,
    body: Option<Json<WorkQueueScopeBody>>,
) -> AppResult<Json<Value>> {
    require_admin(&state, &user, "只有 admin 账号能启动扫描.").await?;
    let roots = body.and_then(|b| b.0.root_folders).unwrap_or_default();
    let (started, total, message) = state.work_queue.enqueue_all_works(&state, &roots).await?;
    Ok(Json(json!({
        "started": started,
        "total": total,
        "message": message,
    })))
}

async fn cancel_work_queue(
    State(state): State<AppState>,
    user: AuthUser,
) -> AppResult<Json<Value>> {
    require_admin(&state, &user, "只有 admin 账号能取消扫描.").await?;
    let (cancelled, removed, message) = state.work_queue.cancel_bulk().await;
    Ok(Json(json!({
        "cancelled": cancelled,
        "removed": removed,
        "message": message,
    })))
}

async fn get_orphan_works(State(state): State<AppState>, user: AuthUser) -> AppResult<Json<Value>> {
    require_admin(&state, &user, "只有 admin 账号能查看作品统计.").await?;
    let configured: Vec<String> = state
        .config
        .read()
        .await
        .root_folders
        .iter()
        .map(|rf| rf.name().to_string())
        .collect();

    let rows = if configured.is_empty() {
        sqlx::query(
            "SELECT root_folder AS rootFolder, COUNT(id) AS count FROM t_work GROUP BY root_folder",
        )
        .fetch_all(&state.db)
        .await?
    } else {
        let mut qb = sqlx::QueryBuilder::new(
            "SELECT root_folder AS rootFolder, COUNT(id) AS count FROM t_work WHERE root_folder NOT IN (",
        );
        let mut sep = qb.separated(", ");
        for rf in &configured {
            sep.push_bind(rf);
        }
        qb.push(") GROUP BY root_folder");
        qb.build().fetch_all(&state.db).await?
    };

    let mut libraries: Vec<(String, i64)> = rows
        .into_iter()
        .map(|r| {
            (
                r.try_get::<String, _>("rootFolder").unwrap_or_default(),
                r.try_get::<i64, _>("count").unwrap_or(0),
            )
        })
        .collect();
    libraries.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    let total: i64 = libraries.iter().map(|(_, c)| *c).sum();
    let libs_json: Vec<Value> = libraries
        .into_iter()
        .map(|(name, count)| json!({ "name": name, "count": count }))
        .collect();

    Ok(Json(json!({ "total": total, "libraries": libs_json })))
}

/// NEW: 外部 HTTP API 与管理后台统一触发扫描（支持 X-API-Key 或 Admin JWT）
/// POST /api/scan/start  (及别名 POST /api/scan/trigger)
async fn start_scan_job(
    State(state): State<AppState>,
    user: AuthUser,
    body: Option<Json<ScanStartRequest>>,
) -> AppResult<Json<Value>> {
    require_admin(&state, &user, "只有 admin 账号或有效 API Key 能触发扫描.").await?;
    let req = body.map(|b| b.0).unwrap_or(ScanStartRequest {
        action: "scan".to_string(),
        root_folder: None,
        root_folders: None,
        include_orphan_works: None,
        all_root_folders: None,
        work_code: None,
        path: None,
    });
    let res = state.scanner.start_job(state.clone(), req).await?;
    Ok(Json(json!({
        "started": res.started,
        "queued": res.queued,
        "jobId": res.job_id,
        "message": res.message,
    })))
}

/// NEW: 查询当前扫描任务状态、统计、活动任务、历史日志及后台文件队列状态
async fn get_scan_status(State(state): State<AppState>, user: AuthUser) -> AppResult<Json<Value>> {
    require_admin(
        &state,
        &user,
        "只有 admin 账号或有效 API Key 能查看扫描状态.",
    )
    .await?;
    let snapshot = state.scanner.status_snapshot().await;
    let concurrency = state.config.read().await.work_scan_concurrency;
    let work_queue = state.work_queue.status(concurrency).await;
    let mut val = serde_json::to_value(&snapshot).unwrap_or_else(|_| json!({}));
    if let Some(obj) = val.as_object_mut() {
        obj.insert("workQueue".to_string(), json!(work_queue));
    }
    Ok(Json(val))
}

/// NEW: SSE 实时扫描日志与进度流（替代旧版 Socket.IO v2）
async fn scan_events_sse(
    State(state): State<AppState>,
    user: AuthUser,
) -> AppResult<Sse<impl Stream<Item = Result<Event, Infallible>>>> {
    require_admin(
        &state,
        &user,
        "只有 admin 账号或有效 API Key 能订阅扫描事件.",
    )
    .await?;
    let mut rx = state.scanner.subscribe();
    let snapshot = state.scanner.status_snapshot().await;
    let concurrency = state.config.read().await.work_scan_concurrency;
    let work_queue = state.work_queue.status(concurrency).await;

    let mut snap_val = serde_json::to_value(&snapshot).unwrap_or_else(|_| json!({}));
    if let Some(obj) = snap_val.as_object_mut() {
        obj.insert("workQueue".to_string(), json!(work_queue));
    }

    let stream = async_stream::stream! {
        let init_event = json!({ "type": "snapshot", "status": snap_val });
        yield Ok(Event::default().data(init_event.to_string()));

        loop {
            match rx.recv().await {
                Ok(ev) => {
                    yield Ok(Event::default().data(ev.to_string()));
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    continue;
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                    break;
                }
            }
        }
    };

    Ok(Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("keep-alive"),
    ))
}

/// NEW: 停止当前扫描任务
async fn stop_scan_job(State(state): State<AppState>, user: AuthUser) -> AppResult<Json<Value>> {
    require_admin(&state, &user, "只有 admin 账号或有效 API Key 能停止扫描.").await?;
    let (stopped, message) = state.scanner.stop().await;
    // 若同时有批量文件扫描在运行，一并取消
    let (bulk_cancelled, _, bulk_msg) = state.work_queue.cancel_bulk().await;
    Ok(Json(json!({
        "stopped": stopped || bulk_cancelled,
        "message": if stopped { message } else if bulk_cancelled { bulk_msg } else { message },
    })))
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/work-queue", get(get_work_queue).post(start_work_queue))
        .route("/work-queue/cancel", post(cancel_work_queue))
        .route("/orphan-works", get(get_orphan_works))
        // 外部 HTTP 扫描触发与 SSE 监控接口
        .route("/start", post(start_scan_job))
        .route("/trigger", post(start_scan_job))
        .route("/status", get(get_scan_status))
        .route("/events", get(scan_events_sse))
        .route("/stop", post(stop_scan_job))
}
