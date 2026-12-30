use crate::auth::AuthUser;
use crate::db::playlists::{
    add_works_to_playlist, create_playlist, delete_playlist, get_playlist, get_playlist_cover,
    get_playlist_works, list_playlists, remove_work_from_playlist, reorder_playlist_works,
    set_playlist_cover, update_playlist, MAX_ADD_WORKS_PER_REQUEST,
};
use crate::error::{AppError, AppResult};
use crate::fs::playlist_cover::{
    remove_all_playlist_cover_files, remove_playlist_cover_file, resolve_playlist_cover_path,
    save_playlist_cover, MAX_PLAYLIST_COVER_BYTES,
};
use crate::state::AppState;
use axum::extract::{DefaultBodyLimit, Multipart, Path as AxumPath, Query, Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use tower::ServiceExt;
use tower_http::services::ServeFile;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListQuery {
    work_id: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct CreateBody {
    name: String,
    description: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UpdateBody {
    name: Option<String>,
    description: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkIdsBody {
    work_ids: Vec<i64>,
}

async fn current_user_name(state: &AppState, user: &AuthUser) -> String {
    if state.config.read().await.auth {
        user.name.clone()
    } else {
        "admin".to_string()
    }
}

async fn handle_list(
    State(state): State<AppState>,
    user: AuthUser,
    Query(q): Query<ListQuery>,
) -> AppResult<Json<Value>> {
    let username = current_user_name(&state, &user).await;
    let items = list_playlists(&state.db, &username, q.work_id).await?;
    let json_items: Vec<Value> = items.iter().map(|p| p.to_json()).collect();
    Ok(Json(json!({ "playlists": json_items })))
}

async fn handle_create(
    State(state): State<AppState>,
    user: AuthUser,
    Json(body): Json<CreateBody>,
) -> AppResult<Json<Value>> {
    let username = current_user_name(&state, &user).await;
    let pl = create_playlist(
        &state.db,
        &username,
        &body.name,
        body.description.as_deref(),
    )
    .await?;
    Ok(Json(json!({ "playlist": pl.to_json() })))
}

async fn handle_get(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<i64>,
) -> AppResult<Json<Value>> {
    let username = current_user_name(&state, &user).await;
    let pl = get_playlist(&state.db, &username, id)
        .await?
        .ok_or_else(|| AppError::not_found("播放列表不存在"))?;
    let cfg = state.config.read().await.clone();
    let works = get_playlist_works(&state.db, &cfg, &username, id).await?;
    let total_count = works.len();
    Ok(Json(json!({
        "playlist": pl.to_json(),
        "works": works,
        "totalCount": total_count,
    })))
}

async fn handle_update(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<i64>,
    Json(body): Json<UpdateBody>,
) -> AppResult<Json<Value>> {
    let username = current_user_name(&state, &user).await;
    let pl = update_playlist(
        &state.db,
        &username,
        id,
        body.name.as_deref(),
        body.description.as_deref(),
    )
    .await?;
    Ok(Json(json!({ "playlist": pl.to_json() })))
}

async fn handle_delete(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<i64>,
) -> AppResult<Json<Value>> {
    let username = current_user_name(&state, &user).await;
    let _ = delete_playlist(&state.db, &username, id).await?;
    let cover_dir = state.config.read().await.cover_folder_dir.clone();
    let _ =
        tokio::task::spawn_blocking(move || remove_all_playlist_cover_files(&cover_dir, id)).await;
    Ok(Json(json!({ "message": "删除播放列表成功" })))
}

async fn handle_add_works(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<i64>,
    Json(body): Json<WorkIdsBody>,
) -> AppResult<Json<Value>> {
    if body.work_ids.len() > MAX_ADD_WORKS_PER_REQUEST {
        return Err(AppError::bad_request(format!(
            "单次最多添加 {MAX_ADD_WORKS_PER_REQUEST} 个作品"
        )));
    }
    let username = current_user_name(&state, &user).await;
    let (added, skipped) = add_works_to_playlist(&state.db, &username, id, &body.work_ids).await?;
    Ok(Json(json!({ "added": added, "skipped": skipped })))
}

async fn handle_remove_work(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath((id, work_id)): AxumPath<(i64, i64)>,
) -> AppResult<Json<Value>> {
    let username = current_user_name(&state, &user).await;
    let removed = remove_work_from_playlist(&state.db, &username, id, work_id).await?;
    Ok(Json(json!({ "removed": removed })))
}

async fn handle_reorder(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<i64>,
    Json(body): Json<WorkIdsBody>,
) -> AppResult<Json<Value>> {
    let username = current_user_name(&state, &user).await;
    reorder_playlist_works(&state.db, &username, id, &body.work_ids).await?;
    Ok(Json(json!({ "message": "排序成功" })))
}

async fn handle_get_cover(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<i64>,
    req: Request,
) -> AppResult<Response> {
    let username = current_user_name(&state, &user).await;
    let cover_file = get_playlist_cover(&state.db, &username, id)
        .await?
        .ok_or_else(|| AppError::not_found("没有自定义封面"))?;
    let cover_dir = state.config.read().await.cover_folder_dir.clone();
    let abs = resolve_playlist_cover_path(&cover_dir, &cover_file);
    if !tokio::fs::try_exists(&abs).await.unwrap_or(false) {
        return Err(AppError::not_found("封面文件不存在"));
    }
    let Ok(resp) = ServeFile::new(&abs).oneshot(req).await;
    let mut res = resp.into_response();
    if res.status().is_success() || res.status() == StatusCode::NOT_MODIFIED {
        let mime = mime_guess::from_path(&abs)
            .first_or_octet_stream()
            .to_string();
        res.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_str(&mime).unwrap_or_else(|_| HeaderValue::from_static("image/jpeg")),
        );
        res.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("public, no-cache"),
        );
    }
    Ok(res)
}

async fn handle_upload_cover(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<i64>,
    mut multipart: Multipart,
) -> AppResult<Json<Value>> {
    let username = current_user_name(&state, &user).await;
    if get_playlist(&state.db, &username, id).await?.is_none() {
        return Err(AppError::not_found("播放列表不存在"));
    }

    let mut file_bytes: Option<Vec<u8>> = None;
    let mut content_type: Option<String> = None;

    while let Some(mut field) = multipart
        .next_field()
        .await
        .map_err(|e| AppError::bad_request(format!("封面上传解析失败：{e}")))?
    {
        if field.name() == Some("file") {
            content_type = field.content_type().map(String::from);
            let mut buf = Vec::new();
            while let Some(chunk) = field
                .chunk()
                .await
                .map_err(|e| AppError::bad_request(format!("读取封面文件失败：{e}")))?
            {
                if buf.len().saturating_add(chunk.len()) > MAX_PLAYLIST_COVER_BYTES {
                    return Err(AppError::PayloadTooLarge("封面文件不能超过 5MB".into()));
                }
                buf.extend_from_slice(&chunk);
            }
            file_bytes = Some(buf);
            break;
        }
    }

    let bytes = file_bytes.ok_or_else(|| AppError::bad_request("请选择封面图片"))?;
    let cover_dir = state.config.read().await.cover_folder_dir.clone();
    let cover_dir_save = cover_dir.clone();
    let new_cover_file = tokio::task::spawn_blocking(move || {
        save_playlist_cover(&cover_dir_save, id, &bytes, content_type.as_deref())
    })
    .await
    .map_err(|e| AppError::internal(format!("保存封面任务异常: {e}")))??;

    match set_playlist_cover(&state.db, &username, id, Some(&new_cover_file)).await {
        Ok((updated, old_cover)) => {
            if let Some(old) = old_cover {
                let dir = cover_dir.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    remove_playlist_cover_file(&dir, &old);
                })
                .await;
            }
            Ok(Json(json!({ "playlist": updated.to_json() })))
        }
        Err(err) => {
            let dir = cover_dir.clone();
            let new_file = new_cover_file;
            let _ = tokio::task::spawn_blocking(move || {
                remove_playlist_cover_file(&dir, &new_file);
            })
            .await;
            Err(err)
        }
    }
}

async fn handle_delete_cover(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(id): AxumPath<i64>,
) -> AppResult<Json<Value>> {
    let username = current_user_name(&state, &user).await;
    let (updated, old_cover) = set_playlist_cover(&state.db, &username, id, None).await?;
    if let Some(old) = old_cover {
        let cover_dir = state.config.read().await.cover_folder_dir.clone();
        let _ = tokio::task::spawn_blocking(move || {
            remove_playlist_cover_file(&cover_dir, &old);
        })
        .await;
    }
    Ok(Json(json!({ "playlist": updated.to_json() })))
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/", get(handle_list).post(handle_create))
        .route(
            "/{id}",
            get(handle_get).put(handle_update).delete(handle_delete),
        )
        .route("/{id}/works", post(handle_add_works))
        .route("/{id}/works/order", put(handle_reorder))
        .route("/{id}/works/{work_id}", delete(handle_remove_work))
        .route(
            "/{id}/cover",
            get(handle_get_cover)
                .post(handle_upload_cover)
                .delete(handle_delete_cover)
                .layer(DefaultBodyLimit::max(10 * 1024 * 1024)),
        )
}
