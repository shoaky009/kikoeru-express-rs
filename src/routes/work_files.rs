use crate::auth::{require_admin, AuthUser};
use crate::error::{AppError, AppResult};
use crate::fs::provider::{MediaMode, MediaTarget};
use crate::fs::work_files::{
    create_work_dir, delete_work_entries, fix_work_names_gbk, get_work_file_tree,
    move_or_copy_work_entries, rename_work_entry, resolve_work_file_target, upload_work_files,
    StagedUploadFile,
};
use crate::routes::media::apply_inline_sandbox_csp;
use crate::state::AppState;
use axum::extract::{DefaultBodyLimit, Multipart, Path as AxumPath, Query, Request, State};
use axum::http::{header, HeaderValue};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::Value;
use std::path::PathBuf;
use tokio::io::AsyncWriteExt;
use tower::ServiceExt;
use tower_http::services::ServeFile;
use uuid::Uuid;

#[derive(Debug, Deserialize)]
struct PathQuery {
    path: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RenameBody {
    path: String,
    new_name: String,
}

#[derive(Debug, Deserialize)]
struct MkdirBody {
    #[serde(default)]
    path: String,
    name: String,
}

#[derive(Debug, Deserialize)]
struct MoveCopyBody {
    paths: Vec<String>,
    #[serde(default)]
    target: String,
}

#[derive(Debug, Deserialize)]
struct DeleteBody {
    paths: Vec<String>,
    #[serde(default)]
    recursive: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FixGbkBody {
    paths: Option<Vec<String>>,
    #[serde(default)]
    dry_run: bool,
}

async fn handle_tree(
    State(state): State<AppState>,
    AxumPath(work_id): AxumPath<i64>,
) -> AppResult<Json<Value>> {
    let cfg = state.config.read().await.clone();
    let (res, needs_scan) = get_work_file_tree(&state.db, &cfg, &state.providers, work_id).await?;
    if needs_scan {
        state
            .work_queue
            .enqueue(&[work_id], true, "tracks-query")
            .await;
    }
    Ok(Json(res))
}

async fn handle_download(
    State(state): State<AppState>,
    AxumPath(work_id): AxumPath<i64>,
    Query(q): Query<PathQuery>,
    req: Request,
) -> AppResult<Response> {
    let (target, name) = resolve_work_file_target(
        &state.db,
        &state.providers,
        work_id,
        &q.path,
        MediaMode::Download,
    )
    .await?;
    match target {
        MediaTarget::Redirect(url) => Ok(Redirect::temporary(&url).into_response()),
        MediaTarget::Local(path) => {
            let Ok(resp) = ServeFile::new(&path).oneshot(req).await;
            let mut res = resp.into_response();
            let disp = format!(
                "attachment; filename*=UTF-8''{}",
                urlencoding::encode(&name)
            );
            if let Ok(val) = HeaderValue::from_str(&disp) {
                res.headers_mut().insert(header::CONTENT_DISPOSITION, val);
            }
            Ok(res)
        }
    }
}

async fn handle_content(
    State(state): State<AppState>,
    AxumPath(work_id): AxumPath<i64>,
    Query(q): Query<PathQuery>,
    req: Request,
) -> AppResult<Response> {
    let (target, _name) = resolve_work_file_target(
        &state.db,
        &state.providers,
        work_id,
        &q.path,
        MediaMode::Stream,
    )
    .await?;
    match target {
        MediaTarget::Redirect(url) => Ok(Redirect::temporary(&url).into_response()),
        MediaTarget::Local(path) => {
            let Ok(resp) = ServeFile::new(&path).oneshot(req).await;
            let mut res = resp.into_response();
            res.headers_mut().insert(
                header::CONTENT_DISPOSITION,
                HeaderValue::from_static("inline"),
            );
            apply_inline_sandbox_csp(&mut res);
            Ok(res)
        }
    }
}

async fn handle_rename(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(work_id): AxumPath<i64>,
    Json(body): Json<RenameBody>,
) -> AppResult<Json<Value>> {
    require_admin(&state, &user, "只有管理员能重命名作品文件").await?;
    let cfg = state.config.read().await.clone();
    let (res, queued) = rename_work_entry(
        &state.db,
        &cfg,
        &state.providers,
        work_id,
        &body.path,
        &body.new_name,
    )
    .await?;
    if queued {
        state
            .work_queue
            .enqueue(&[work_id], true, "manual-rescan")
            .await;
    }
    Ok(Json(res))
}

async fn handle_mkdir(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(work_id): AxumPath<i64>,
    Json(body): Json<MkdirBody>,
) -> AppResult<Json<Value>> {
    require_admin(&state, &user, "只有管理员能创建作品目录").await?;
    let res = create_work_dir(&state.db, &state.providers, work_id, &body.path, &body.name).await?;
    Ok(Json(res))
}

async fn handle_move(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(work_id): AxumPath<i64>,
    Json(body): Json<MoveCopyBody>,
) -> AppResult<Json<Value>> {
    require_admin(&state, &user, "只有管理员能移动作品文件").await?;
    let cfg = state.config.read().await.clone();
    let (res, queued) = move_or_copy_work_entries(
        &state.db,
        &cfg,
        &state.providers,
        work_id,
        &body.paths,
        &body.target,
        false,
    )
    .await?;
    if queued {
        state
            .work_queue
            .enqueue(&[work_id], true, "manual-rescan")
            .await;
    }
    Ok(Json(res))
}

async fn handle_copy(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(work_id): AxumPath<i64>,
    Json(body): Json<MoveCopyBody>,
) -> AppResult<Json<Value>> {
    require_admin(&state, &user, "只有管理员能复制作品文件").await?;
    let cfg = state.config.read().await.clone();
    let (res, queued) = move_or_copy_work_entries(
        &state.db,
        &cfg,
        &state.providers,
        work_id,
        &body.paths,
        &body.target,
        true,
    )
    .await?;
    if queued {
        state
            .work_queue
            .enqueue(&[work_id], true, "manual-rescan")
            .await;
    }
    Ok(Json(res))
}

async fn handle_delete(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(work_id): AxumPath<i64>,
    Json(body): Json<DeleteBody>,
) -> AppResult<Json<Value>> {
    require_admin(&state, &user, "只有管理员能删除作品文件").await?;
    let cfg = state.config.read().await.clone();
    let (res, queued) = delete_work_entries(
        &state.db,
        &cfg,
        &state.providers,
        work_id,
        &body.paths,
        body.recursive,
    )
    .await?;
    if queued {
        state
            .work_queue
            .enqueue(&[work_id], true, "manual-rescan")
            .await;
    }
    Ok(Json(res))
}

async fn handle_upload(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(work_id): AxumPath<i64>,
    mut multipart: Multipart,
) -> AppResult<Json<Value>> {
    require_admin(&state, &user, "只有管理员能上传作品文件").await?;
    let cfg = state.config.read().await.clone();
    let staging_dir = PathBuf::from(&cfg.audio_cache_folder_dir).join(".upload_tmp");
    tokio::fs::create_dir_all(&staging_dir).await?;

    let mut target_path = String::new();
    let mut files: Vec<StagedUploadFile> = Vec::new();

    while let Some(mut field) = multipart
        .next_field()
        .await
        .map_err(|e| AppError::bad_request(format!("上传解析失败：{e}")))?
    {
        match field.name() {
            Some("path") => {
                if let Ok(t) = field.text().await {
                    target_path = t;
                }
            }
            Some("files") | Some("file") => {
                let filename = field
                    .file_name()
                    .map(String::from)
                    .unwrap_or_else(|| "uploaded_file".to_string());
                let temp_path = staging_dir.join(format!("upload_{}.tmp", Uuid::new_v4()));
                // 在创建文件与流式写入前即武装 Drop 守卫，连接中途断开或 Future 被丢弃时必定自动清理半截临时文件
                let mut staged = StagedUploadFile::new(filename, temp_path.clone(), 0);
                let mut out = tokio::fs::File::create(&temp_path).await?;
                let mut total_size = 0u64;
                while let Some(chunk) = field
                    .chunk()
                    .await
                    .map_err(|e| AppError::bad_request(format!("读取上传文件失败：{e}")))?
                {
                    out.write_all(&chunk).await?;
                    total_size += chunk.len() as u64;
                }
                out.flush().await?;
                drop(out);
                staged.set_size(total_size);
                files.push(staged);
            }
            _ => {}
        }
    }

    let (res, queued) = upload_work_files(
        &state.db,
        &cfg,
        &state.providers,
        work_id,
        &target_path,
        files,
    )
    .await?;
    if queued {
        state
            .work_queue
            .enqueue(&[work_id], true, "manual-rescan")
            .await;
    }
    Ok(Json(res))
}

async fn handle_fix_gbk(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(work_id): AxumPath<i64>,
    Json(body): Json<FixGbkBody>,
) -> AppResult<Json<Value>> {
    require_admin(&state, &user, "只有管理员能修复文件名乱码").await?;
    let cfg = state.config.read().await.clone();
    let (res, queued) = fix_work_names_gbk(
        &state.db,
        &cfg,
        &state.providers,
        work_id,
        body.paths.as_deref(),
        body.dry_run,
    )
    .await?;
    if queued {
        state.work_queue.enqueue(&[work_id], true, "gbk-fix").await;
    }
    Ok(Json(res))
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/{id}/tree", get(handle_tree))
        .route("/{id}/download", get(handle_download))
        .route("/{id}/content", get(handle_content))
        .route("/{id}/rename", post(handle_rename))
        .route("/{id}/mkdir", post(handle_mkdir))
        .route("/{id}/move", post(handle_move))
        .route("/{id}/copy", post(handle_copy))
        .route("/{id}/delete", post(handle_delete))
        .route(
            "/{id}/upload",
            post(handle_upload).layer(DefaultBodyLimit::max(512 * 1024 * 1024)),
        )
        .route("/{id}/fix-gbk", post(handle_fix_gbk))
}
