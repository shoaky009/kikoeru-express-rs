use crate::db::tracks::get_track_row;
use crate::db::translate::{
    acquire_pending_task, create_translate_task, list_translate_tasks, redo_tasks,
    update_task_status, AI_LYRIC_STATUS_ERROR, AI_LYRIC_STATUS_SUCCESS,
    AI_LYRIC_STATUS_TRANSCRIPTING,
};
use crate::db::works::update_work_ai_lyric_status;
use crate::error::{AppError, AppResult};
use crate::fs::provider::{join_posix, MediaMode, MediaTarget};
use crate::fs::tracks::get_track_list;
use crate::state::AppState;
use axum::extract::{Path as AxumPath, Query, Request, State};
use axum::http::{header, HeaderValue};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;
use std::path::{Path, PathBuf};
use tower::ServiceExt;
use tower_http::services::ServeFile;

#[derive(Debug, Deserialize)]
struct ListQuery {
    page: Option<i64>,
    work_id: Option<i64>,
    file_name: Option<String>,
    status: Option<String>,
}

async fn handle_list_tasks(
    State(state): State<AppState>,
    Query(q): Query<ListQuery>,
) -> AppResult<Json<Value>> {
    let page = q.page.unwrap_or(1);
    let work_id = q.work_id.unwrap_or(0);
    let status_vec: Vec<i64> = q
        .status
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();

    let page_size = state.config.read().await.page_size.max(1) as i64;
    let offset = if page == -1 {
        0
    } else {
        (page.max(1) - 1) * page_size
    };
    let limit = if page == -1 && work_id > 0 {
        None
    } else {
        Some(page_size)
    };

    let (tasks, total_count) = list_translate_tasks(
        &state.db,
        work_id,
        q.file_name.as_deref(),
        &status_vec,
        limit,
        offset,
    )
    .await?;

    let reported_page_size = limit.unwrap_or(total_count);
    Ok(Json(json!({
        "pagination": {
            "currentPage": page,
            "pageSize": reported_page_size,
            "totalCount": total_count,
        },
        "tasks": tasks,
    })))
}

async fn handle_create_task(
    State(state): State<AppState>,
    AxumPath((work_id, seq)): AxumPath<(i64, i64)>,
) -> AppResult<Json<Value>> {
    let work = sqlx::query("SELECT root_folder, dir FROM t_work WHERE id = ?")
        .bind(work_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| AppError::not_found(format!("找不到作品: {work_id}")))?;
    let rf: String = work.get("root_folder");
    let dir: String = work.get("dir");
    let loc = state.providers.resolve_work(&rf, &dir).await?;

    let row = match get_track_row(&state.db, work_id, seq).await? {
        Some(r) => r,
        None => {
            let cache_dir = state.config.read().await.audio_cache_folder_dir.clone();
            let _ = get_track_list(&state.db, &cache_dir, work_id, &loc, false).await?;
            get_track_row(&state.db, work_id, seq)
                .await?
                .ok_or_else(|| AppError::not_found(format!("找不到音频轨道: {work_id}/{seq}")))?
        }
    };

    let file_path = loc.to_root_rel_path(&row.rel_path);
    if !loc.provider.exists(&file_path).await? {
        return Err(AppError::internal(format!(
            "找不到具体的音频文件: \"{file_path}\"，请尝试重启服务器"
        )));
    }

    let task_id = create_translate_task(&state.db, work_id, &row.rel_path).await?;
    let _ = update_work_ai_lyric_status(&state.db, true, work_id).await;
    Ok(Json(json!({ "id": task_id })))
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct BatchIdsBody {
    id_arr: Option<Vec<i64>>,
}

async fn handle_delete_task(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
    body: Option<Json<BatchIdsBody>>,
) -> AppResult<Json<Value>> {
    let ids = body
        .and_then(|b| b.0.id_arr)
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| vec![id]);
    let lyric_dir = state.config.read().await.lyric_folder_dir.clone();

    for tid in ids {
        let work_id: Option<i64> =
            sqlx::query_scalar("SELECT work_id FROM t_translate_task WHERE id = ?")
                .bind(tid)
                .fetch_optional(&state.db)
                .await?;
        let Some(work_id) = work_id else { continue };
        sqlx::query("DELETE FROM t_translate_task WHERE id = ?")
            .bind(tid)
            .execute(&state.db)
            .await?;
        let lrc_path = PathBuf::from(&lyric_dir).join(format!("{tid}.lrc"));
        let _ = tokio::fs::remove_file(lrc_path).await;

        let remain: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM t_translate_task WHERE work_id = ?")
                .bind(work_id)
                .fetch_one(&state.db)
                .await?;
        if remain == 0 {
            let _ = update_work_ai_lyric_status(&state.db, false, work_id).await;
        }
    }
    Ok(Json(json!({ "result": "success" })))
}

#[derive(Debug, Deserialize)]
struct GetTaskQuery {
    id: i64,
    secret: String,
}

async fn handle_get_task(
    State(state): State<AppState>,
    Query(q): Query<GetTaskQuery>,
) -> AppResult<Json<Value>> {
    let row = sqlx::query(
        "SELECT id, worker_status, work_id, audio_path
         FROM t_translate_task WHERE id = ? AND secret = ?",
    )
    .bind(q.id)
    .bind(&q.secret)
    .fetch_optional(&state.db)
    .await?;

    let task = row.map(|r| {
        json!({
            "id": r.get::<i64, _>("id"),
            "worker_status": r.get::<String, _>("worker_status"),
            "work_id": r.get::<i64, _>("work_id"),
            "audio_path": r.get::<String, _>("audio_path"),
        })
    });
    Ok(Json(json!({ "task": task })))
}

async fn handle_redo_task(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
    body: Option<Json<BatchIdsBody>>,
) -> AppResult<Json<Value>> {
    let ids = body
        .and_then(|b| b.0.id_arr)
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| vec![id]);
    let counts = redo_tasks(&state.db, &ids).await?;
    Ok(Json(json!({ "counts": counts })))
}

#[derive(Debug, Deserialize)]
struct AcquireBody {
    worker_name: String,
}

async fn handle_acquire(
    State(state): State<AppState>,
    Json(body): Json<AcquireBody>,
) -> AppResult<Json<Value>> {
    let Some((id, secret, audio_path)) = acquire_pending_task(&state.db, &body.worker_name).await?
    else {
        return Err(AppError::not_found("无待认领的翻译任务"));
    };
    let audio_ext = Path::new(&audio_path)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| format!(".{s}"))
        .unwrap_or_default();
    Ok(Json(json!({
        "id": id,
        "secret": secret,
        "audio_ext": audio_ext,
    })))
}

#[derive(Debug, Deserialize)]
struct StatusBody {
    id: Value,
    secret: String,
    worker_status: String,
}

async fn handle_status(
    State(state): State<AppState>,
    Json(body): Json<StatusBody>,
) -> AppResult<Json<Value>> {
    let id = body
        .id
        .as_i64()
        .or_else(|| body.id.as_str().and_then(|s| s.parse().ok()))
        .ok_or_else(|| AppError::bad_request("无效的任务 id"))?;
    let ok = update_task_status(&state.db, id, &body.secret, &body.worker_status).await?;
    Ok(Json(json!({ "success": ok })))
}

async fn handle_download(
    State(state): State<AppState>,
    Query(q): Query<GetTaskQuery>,
    req: Request,
) -> AppResult<Response> {
    let row = sqlx::query(
        "SELECT t.audio_path, w.root_folder, w.dir
         FROM t_translate_task t
         LEFT JOIN t_work w ON t.work_id = w.id
         WHERE t.id = ? AND t.secret = ?",
    )
    .bind(q.id)
    .bind(&q.secret)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::not_found("找不到翻译任务"))?;

    let audio_path: String = row.get("audio_path");
    let rf: String = row.get("root_folder");
    let dir: String = row.get("dir");
    let loc = state.providers.resolve_work(&rf, &dir).await?;
    let rel = join_posix(&loc.work_rel_path, &audio_path);
    let target = loc
        .provider
        .resolve_media(&rel, MediaMode::Download)
        .await?;

    match target {
        MediaTarget::Redirect(url) => Ok(Redirect::temporary(&url).into_response()),
        MediaTarget::Local(path) => {
            let Ok(resp) = ServeFile::new(&path).oneshot(req).await;
            let mut res = resp.into_response();
            let name = audio_path.rsplit('/').next().unwrap_or("audio");
            let disp = format!("attachment; filename*=UTF-8''{}", urlencoding::encode(name));
            if let Ok(val) = HeaderValue::from_str(&disp) {
                res.headers_mut().insert(header::CONTENT_DISPOSITION, val);
            }
            Ok(res)
        }
    }
}

#[derive(Debug, Deserialize)]
struct FinishBody {
    id: i64,
    secret: String,
    success: bool,
    #[serde(default)]
    lrc_content: String,
}

async fn handle_finish(
    State(state): State<AppState>,
    Json(body): Json<FinishBody>,
) -> AppResult<Json<Value>> {
    let exists: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM t_translate_task WHERE id = ? AND secret = ? AND status = ?",
    )
    .bind(body.id)
    .bind(&body.secret)
    .bind(AI_LYRIC_STATUS_TRANSCRIPTING)
    .fetch_one(&state.db)
    .await?;
    if exists == 0 {
        return Err(AppError::not_found("没有找到指定的任务"));
    }

    if body.success {
        let lyric_dir = state.config.read().await.lyric_folder_dir.clone();
        tokio::fs::create_dir_all(&lyric_dir).await?;
        let lrc_path = PathBuf::from(&lyric_dir).join(format!("{}.lrc", body.id));
        tokio::fs::write(&lrc_path, &body.lrc_content).await?;
        sqlx::query(
            "UPDATE t_translate_task SET status = ?, secret = '', updated_at = CURRENT_TIMESTAMP WHERE id = ?",
        )
        .bind(AI_LYRIC_STATUS_SUCCESS)
        .bind(body.id)
        .execute(&state.db)
        .await?;
    } else {
        sqlx::query(
            "UPDATE t_translate_task SET status = ?, secret = '', updated_at = CURRENT_TIMESTAMP WHERE id = ?",
        )
        .bind(AI_LYRIC_STATUS_ERROR)
        .bind(body.id)
        .execute(&state.db)
        .await?;
    }
    Ok(Json(json!({})))
}

#[derive(Debug, Deserialize)]
struct GetLrcQuery {
    id: i64,
}

async fn handle_get_lrc(
    State(state): State<AppState>,
    Query(q): Query<GetLrcQuery>,
) -> AppResult<Json<Value>> {
    let exists: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM t_translate_task WHERE id = ? AND status = ?")
            .bind(q.id)
            .bind(AI_LYRIC_STATUS_SUCCESS)
            .fetch_one(&state.db)
            .await?;
    if exists == 0 {
        return Err(AppError::not_found(format!(
            "没有找到指定成功的任务id={}",
            q.id
        )));
    }
    let lyric_dir = state.config.read().await.lyric_folder_dir.clone();
    let lrc_path = PathBuf::from(&lyric_dir).join(format!("{}.lrc", q.id));
    let content = tokio::fs::read_to_string(&lrc_path)
        .await
        .map_err(|_| AppError::not_found(format!("没有找到该任务的歌词文件，任务id={}", q.id)))?;
    Ok(Json(json!({ "lrcContent": content })))
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/translate", get(handle_list_tasks))
        .route("/translate/get", get(handle_get_task))
        .route("/translate/acquire", post(handle_acquire))
        .route("/translate/status", post(handle_status))
        .route("/translate/download", get(handle_download))
        .route("/translate/finish", post(handle_finish))
        .route("/translate/lrc", get(handle_get_lrc))
        .route("/translate/redo/{id}", post(handle_redo_task))
        .route("/translate/{id}", delete(handle_delete_task))
        .route("/translate/{id}/{index}", put(handle_create_task))
}
