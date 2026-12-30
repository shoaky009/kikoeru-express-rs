use crate::auth::{require_admin, AuthUser};
use crate::config::RootFolderConfig;
use crate::db::search::{
    cond_type, keyword_to_search_conditions, query_works_paginated, SearchCondition,
    WorksQueryParams,
};
use crate::db::tracks::get_track_rows;
use crate::db::works::{
    get_taxonomy_item, get_taxonomy_list, get_work_metadata, remove_work, set_work_memo,
    update_work_local_lyric_status,
};
use crate::error::{AppError, AppResult};
use crate::fs::audio_cache::work_cache_dir;
use crate::fs::gbk::fix_gbk_shift_jis_recursive;
use crate::fs::provider::join_posix;
use crate::fs::tracks::{
    apply_important_folder_flag, clean_legacy_memo_json, consume_work_scan_needed,
    delete_cover_images_from_disk, get_cover_path, get_track_list, make_light_memo,
    migrate_durations_from_memo, natural_sort_tree, normalize_cover_type, rows_missing_duration,
    sync_work_tracks_with_lyric, to_tree, tracks_missing_duration,
};
use crate::id_converter::{code_to_id_number, id_number_to_code};
use crate::scanner::fetch_cover_for_work;
use crate::scraper::tags::all_uncensored_tag_entries;
use crate::state::AppState;
use axum::extract::{Path as AxumPath, Query, Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;
use std::path::PathBuf;
use tower::ServiceExt;
use tower_http::services::ServeFile;

const DEFAULT_NO_IMAGE: &[u8] = include_bytes!("../../static/no-image.jpg");

#[derive(Debug, Deserialize)]
struct CoverQuery {
    #[serde(rename = "type")]
    cover_type: Option<String>,
}

async fn get_cover(
    State(state): State<AppState>,
    AxumPath(work_id): AxumPath<i64>,
    Query(q): Query<CoverQuery>,
    req: Request,
) -> Response {
    let Some(cover_type) = normalize_cover_type(q.cover_type.as_deref().unwrap_or("main")) else {
        return AppError::bad_request("无效的封面类型").into_response();
    };
    let cover_dir = state.config.read().await.cover_folder_dir.clone();
    let requested_path = get_cover_path(&cover_dir, work_id, cover_type, true);
    let cover_path = if tokio::fs::try_exists(&requested_path)
        .await
        .unwrap_or(false)
    {
        Some(requested_path)
    } else if cover_type != "main" {
        // 部分 DLsite 作品缺少 sam/240x240 缩略图时自动回退到完整 main 封面，避免客户端显示占位图
        let main_path = get_cover_path(&cover_dir, work_id, "main", true);
        tokio::fs::try_exists(&main_path)
            .await
            .unwrap_or(false)
            .then_some(main_path)
    } else {
        None
    };

    if let Some(path) = cover_path {
        let Ok(resp) = ServeFile::new(&path).oneshot(req).await;
        let mut res = resp.into_response();
        if res.status() != StatusCode::NOT_FOUND {
            if res.status().is_success() || res.status() == StatusCode::NOT_MODIFIED {
                res.headers_mut()
                    .insert(header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg"));
                res.headers_mut().insert(
                    header::CACHE_CONTROL,
                    HeaderValue::from_static("public, no-cache"),
                );
            }
            return res;
        }
    }
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg")),
            (
                header::CACHE_CONTROL,
                HeaderValue::from_static("public, max-age=300"),
            ),
        ],
        DEFAULT_NO_IMAGE,
    )
        .into_response()
}

async fn get_work(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(work_id): AxumPath<i64>,
) -> AppResult<Json<Value>> {
    let cfg = state.config.read().await.clone();
    let username = if cfg.auth { &user.name } else { "admin" };
    let work = get_work_metadata(&state.db, &cfg, work_id, username).await?;
    Ok(Json(work))
}

async fn get_work_info_by_code(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(code): AxumPath<String>,
) -> AppResult<Json<Value>> {
    let work_id = code_to_id_number(&code)
        .ok_or_else(|| AppError::bad_request(format!("无效的作品番号: {code}")))?;
    let cfg = state.config.read().await.clone();
    let username = if cfg.auth { &user.name } else { "admin" };
    let work = get_work_metadata(&state.db, &cfg, work_id, username).await?;
    Ok(Json(work))
}

async fn get_tracks(
    State(state): State<AppState>,
    AxumPath(work_id): AxumPath<i64>,
) -> AppResult<Json<Value>> {
    let row = sqlx::query(
        "SELECT title, root_folder, dir, CAST(memo AS TEXT) AS memo FROM t_work WHERE id = ?",
    )
    .bind(work_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::not_found(format!("作品 id={work_id} 不存在")))?;

    let title: String = row.get("title");
    let root_folder: String = row.get("root_folder");
    let dir: String = row.get("dir");
    let memo_raw: Option<String> = row.try_get("memo").ok().flatten();

    let loc = state.providers.resolve_work(&root_folder, &dir).await?;
    let cfg = state.config.read().await.clone();

    let tracks =
        get_track_list(&state.db, &cfg.audio_cache_folder_dir, work_id, &loc, true).await?;
    let migrated = migrate_durations_from_memo(&state.db, work_id, memo_raw.as_deref()).await?;
    if let Some(cleaned) = clean_legacy_memo_json(memo_raw.as_deref()) {
        let _ = set_work_memo(&state.db, work_id, &cleaned).await;
    }

    let final_tracks = if migrated > 0 {
        get_track_list(&state.db, &cfg.audio_cache_folder_dir, work_id, &loc, false).await?
    } else {
        tracks
    };

    let scan_needed = consume_work_scan_needed(work_id);
    if tracks_missing_duration(&final_tracks) || scan_needed {
        state
            .work_queue
            .enqueue(&[work_id], true, "tracks-query")
            .await;
    }

    let mut tree = to_tree(&cfg, &final_tracks, &title, &dir, &loc.root_folder_name);
    natural_sort_tree(&mut tree);
    apply_important_folder_flag(&mut tree, &cfg.important_work_tree_option);

    Ok(Json(json!(tree)))
}

#[derive(Debug, Deserialize)]
struct WorksListQuery {
    page: Option<usize>,
    order: Option<String>,
    sort: Option<String>,
    nsfw: Option<i32>,
    lyric: Option<String>,
    seed: Option<i64>,
}

const VALID_ORDERS: &[&str] = &[
    "release",
    "rating",
    "dl_count",
    "price",
    "rate_average_2dp",
    "review_count",
    "id",
    "created_at",
    "random",
    "betterRandom",
    "total_duration",
];

async fn list_works(
    State(state): State<AppState>,
    user: AuthUser,
    Query(q): Query<WorksListQuery>,
) -> AppResult<Json<Value>> {
    let order = q.order.unwrap_or_else(|| "release".to_string());
    if !VALID_ORDERS.contains(&order.as_str()) {
        return Err(AppError::bad_request(format!("无效的排序字段: {order}")));
    }
    let sort = q.sort.unwrap_or_else(|| "desc".to_string());
    let nsfw = q.nsfw.unwrap_or(0);
    if !(0..=2).contains(&nsfw) {
        return Err(AppError::bad_request("无效的 nsfw 参数"));
    }

    let cfg = state.config.read().await.clone();
    let page_size = cfg.page_size.max(1);
    let current_page = q.page.unwrap_or(1).max(1);
    let username = if cfg.auth { user.name } else { "admin".into() };

    let params = WorksQueryParams {
        username,
        page: current_page,
        page_size,
        order,
        sort,
        nsfw,
        lyric: q.lyric.unwrap_or_default(),
        seed: q.seed.unwrap_or(7),
        conditions: None,
    };
    let (works, total_count) = query_works_paginated(&state.db, &cfg, &params).await?;

    Ok(Json(json!({
        "works": works,
        "pagination": {
            "currentPage": current_page,
            "pageSize": page_size,
            "totalCount": total_count,
        }
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SearchQuery {
    keyword: Option<String>,
    is_advance: Option<i32>,
    page: Option<usize>,
    order: Option<String>,
    sort: Option<String>,
    nsfw: Option<i32>,
    lyric: Option<String>,
    seed: Option<i64>,
}

async fn search_works(
    State(state): State<AppState>,
    user: AuthUser,
    Query(q): Query<SearchQuery>,
) -> AppResult<Json<Value>> {
    let keyword = q.keyword.unwrap_or_default().trim().to_string();
    let is_advance = q.is_advance.unwrap_or(0) == 1;
    let conditions: Vec<SearchCondition> = if is_advance {
        if keyword.is_empty() {
            Vec::new()
        } else {
            serde_json::from_str(&keyword)
                .map_err(|e| AppError::bad_request(format!("高级搜索条件 JSON 无效: {e}")))?
        }
    } else {
        keyword_to_search_conditions(&keyword)
    };

    let cfg = state.config.read().await.clone();
    let page_size = cfg.page_size.max(1);
    let current_page = q.page.unwrap_or(1).max(1);
    let username = if cfg.auth { user.name } else { "admin".into() };

    let params = WorksQueryParams {
        username,
        page: current_page,
        page_size,
        order: q.order.unwrap_or_else(|| "release".to_string()),
        sort: q.sort.unwrap_or_else(|| "desc".to_string()),
        nsfw: q.nsfw.unwrap_or(0),
        lyric: q.lyric.unwrap_or_default(),
        seed: q.seed.unwrap_or(7),
        conditions: Some(conditions),
    };
    let (works, total_count) = query_works_paginated(&state.db, &cfg, &params).await?;

    Ok(Json(json!({
        "works": works,
        "pagination": {
            "currentPage": current_page,
            "pageSize": page_size,
            "totalCount": total_count,
        }
    })))
}

async fn taxonomy_list(state: AppState, field: &'static str) -> AppResult<Json<Value>> {
    let list = get_taxonomy_list(&state.db, field).await?;
    Ok(Json(Value::Array(list)))
}

async fn taxonomy_one(state: AppState, field: &'static str, id: String) -> AppResult<Json<Value>> {
    let item = get_taxonomy_item(&state.db, field, &id).await?;
    match item {
        Some(v) => Ok(Json(v)),
        None => {
            let label = match field {
                "circle" => "社团",
                "tag" => "标签",
                "va" => "声优",
                "illustrator" => "画师",
                _ => "项目",
            };
            Err(AppError::not_found(format!("{label}{id}不存在")))
        }
    }
}

async fn taxonomy_works(
    state: AppState,
    user: AuthUser,
    field: &'static str,
    id: String,
    q: WorksListQuery,
) -> AppResult<Json<Value>> {
    let ct = match field {
        "circle" => cond_type::CIRCLE,
        "tag" => cond_type::TAG,
        "va" => cond_type::VA,
        "illustrator" => cond_type::ILLUSTRATOR,
        _ => return Err(AppError::bad_request("无效的查询域")),
    };
    let cfg = state.config.read().await.clone();
    let page_size = cfg.page_size.max(1);
    let current_page = q.page.unwrap_or(1).max(1);
    let username = if cfg.auth { user.name } else { "admin".into() };

    let params = WorksQueryParams {
        username,
        page: current_page,
        page_size,
        order: q.order.unwrap_or_else(|| "release".to_string()),
        sort: q.sort.unwrap_or_else(|| "desc".to_string()),
        nsfw: q.nsfw.unwrap_or(0),
        lyric: q.lyric.unwrap_or_default(),
        seed: q.seed.unwrap_or(7),
        conditions: Some(vec![SearchCondition { t: ct, d: id }]),
    };
    let (works, total_count) = query_works_paginated(&state.db, &cfg, &params).await?;

    Ok(Json(json!({
        "works": works,
        "pagination": {
            "currentPage": current_page,
            "pageSize": page_size,
            "totalCount": total_count,
        }
    })))
}

async fn uncensor_tags(State(state): State<AppState>, user: AuthUser) -> AppResult<Json<Value>> {
    require_admin(&state, &user, "只有管理员能批量反和谐标签").await?;
    let lang = state.config.read().await.tag_language.clone();
    let entries = all_uncensored_tag_entries(&lang);
    let mut tx = crate::db::begin_write(&state.db).await?;
    for (tag_id, name) in entries {
        sqlx::query("UPDATE t_tag SET name = ? WHERE id = ?")
            .bind(&name)
            .bind(tag_id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(Json(json!({ "result": "finished" })))
}

async fn rescan_work(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(work_id): AxumPath<i64>,
) -> AppResult<Json<Value>> {
    require_admin(&state, &user, "只有管理员能重扫作品文件").await?;
    let row = sqlx::query(
        "SELECT root_folder, dir, lyric_status, CAST(memo AS TEXT) AS memo FROM t_work WHERE id = ?",
    )
    .bind(work_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::not_found(format!("作品 id={work_id} 不存在")))?;

    let root_folder: String = row.get("root_folder");
    let dir: String = row.get("dir");
    let lyric_status: String = row.try_get("lyric_status").unwrap_or_default();
    let memo_raw: Option<String> = row.try_get("memo").ok().flatten();

    let loc = state.providers.resolve_work(&root_folder, &dir).await?;
    let cache_dir = state.config.read().await.audio_cache_folder_dir.clone();

    let (_, has_lyric) =
        sync_work_tracks_with_lyric(&state.db, &cache_dir, work_id, &loc, true).await?;
    let memo = make_light_memo(has_lyric);
    set_work_memo(&state.db, work_id, &memo).await?;
    update_work_local_lyric_status(&state.db, has_lyric, &lyric_status, work_id).await?;
    migrate_durations_from_memo(&state.db, work_id, memo_raw.as_deref()).await?;

    let rows = get_track_rows(&state.db, work_id).await?;
    let queued = rows_missing_duration(&rows);
    if queued {
        state
            .work_queue
            .enqueue(&[work_id], true, "manual-rescan")
            .await;
    }

    Ok(Json(json!({ "memo": memo, "workScanQueued": queued })))
}

async fn fetch_work_cover(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(work_id): AxumPath<i64>,
) -> AppResult<Json<Value>> {
    require_admin(&state, &user, "只有管理员能重新抓取封面").await?;
    match fetch_cover_for_work(&state, work_id).await? {
        "added" => Ok(Json(
            json!({ "result": "added", "message": "封面抓取完成" }),
        )),
        "skipped" => Ok(Json(
            json!({ "result": "skipped", "message": "封面已完整，或 DLsite/ASMR ONE 无可用封面" }),
        )),
        _ => Err(AppError::internal(
            "封面抓取失败（DLsite/ASMR ONE 均无可用封面）",
        )),
    }
}

async fn fix_work_gbk_legacy(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(work_id): AxumPath<i64>,
) -> AppResult<Json<Value>> {
    require_admin(&state, &user, "只有管理员能修复文件名乱码").await?;
    let row = sqlx::query(
        "SELECT root_folder, dir, lyric_status, CAST(memo AS TEXT) AS memo FROM t_work WHERE id = ?",
    )
    .bind(work_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::not_found(format!("作品 id={work_id} 不存在")))?;

    let root_folder: String = row.get("root_folder");
    let dir: String = row.get("dir");
    let lyric_status: String = row.try_get("lyric_status").unwrap_or_default();
    let memo_raw: Option<String> = row.try_get("memo").ok().flatten();

    let loc = state.providers.resolve_work(&root_folder, &dir).await?;
    let work_dir = loc.require_local_root("修复文件名乱码")?;
    tokio::task::spawn_blocking(move || fix_gbk_shift_jis_recursive(&work_dir))
        .await
        .map_err(|e| AppError::internal(e.to_string()))??;

    let cache_dir = state.config.read().await.audio_cache_folder_dir.clone();
    let (_, has_lyric) =
        sync_work_tracks_with_lyric(&state.db, &cache_dir, work_id, &loc, true).await?;
    let memo = make_light_memo(has_lyric);
    set_work_memo(&state.db, work_id, &memo).await?;
    update_work_local_lyric_status(&state.db, has_lyric, &lyric_status, work_id).await?;
    migrate_durations_from_memo(&state.db, work_id, memo_raw.as_deref()).await?;

    let rows = get_track_rows(&state.db, work_id).await?;
    let queued = rows_missing_duration(&rows);
    if queued {
        state.work_queue.enqueue(&[work_id], true, "gbk-fix").await;
    }
    Ok(Json(json!({ "memo": memo, "workScanQueued": queued })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeleteWorkQuery {
    delete_files: Option<String>,
}

async fn delete_work_handler(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(work_id): AxumPath<i64>,
    Query(q): Query<DeleteWorkQuery>,
) -> AppResult<Json<Value>> {
    require_admin(&state, &user, "只有管理员能删除作品").await?;
    let delete_files = q.delete_files.as_deref() == Some("true");
    let row = sqlx::query("SELECT root_folder, dir, title FROM t_work WHERE id = ?")
        .bind(work_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| AppError::not_found(format!("作品 id={work_id} 不存在")))?;

    let root_folder: String = row.get("root_folder");
    let dir: String = row.get("dir");
    let title: String = row.get("title");

    let loc = state.providers.resolve_work(&root_folder, &dir).await.ok();
    let remote_files_kept = delete_files && loc.as_ref().is_some_and(|l| !l.writable);
    if delete_files {
        if let Some(ref l) = loc {
            if l.writable {
                if let Ok(local_dir) = l.require_local_root("删除作品文件") {
                    // 安全护栏：绝不允许删除媒体库根目录本身
                    let lib_root = l.provider.get_local_path("");
                    let is_root_itself = lib_root.as_deref() == Some(local_dir.as_path());
                    if !is_root_itself && local_dir.exists() {
                        let _ = tokio::fs::remove_dir_all(&local_dir).await;
                    }
                }
            }
        }
    }

    let (cover_dir, lyric_dir, audio_cache_dir) = {
        let cfg = state.config.read().await;
        (
            cfg.cover_folder_dir.clone(),
            cfg.lyric_folder_dir.clone(),
            cfg.audio_cache_folder_dir.clone(),
        )
    };
    let code = id_number_to_code(work_id);
    let cache_work_dir = work_cache_dir(&audio_cache_dir, work_id);
    let _ = tokio::task::spawn_blocking(move || {
        delete_cover_images_from_disk(&cover_dir, &code);
    })
    .await;
    let _ = tokio::fs::remove_dir_all(&cache_work_dir).await;
    remove_work(&state.db, &lyric_dir, work_id).await?;

    let message = if remote_files_kept {
        format!("作品 \"{title}\" 的数据库记录已删除；该作品位于只读的远程媒体库，实际文件未删除")
    } else {
        format!("作品 \"{title}\" 已删除")
    };

    Ok(Json(json!({
        "success": true,
        "message": message,
        "remoteFilesKept": remote_files_kept,
    })))
}

async fn get_work_fileinfo(
    State(state): State<AppState>,
    AxumPath(work_id): AxumPath<i64>,
) -> AppResult<Json<Value>> {
    let row = sqlx::query("SELECT root_folder, dir FROM t_work WHERE id = ?")
        .bind(work_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| AppError::not_found(format!("作品 id={work_id} 不存在")))?;

    let root_folder: String = row.get("root_folder");
    let dir: String = row.get("dir");

    let loc = state.providers.resolve_work(&root_folder, &dir).await.ok();
    let cfg = state.config.read().await.clone();
    let rf_cfg = cfg.root_folders.iter().find(|rf| rf.name() == root_folder);

    let (remote_url, remote_base_path, remote_base) = match rf_cfg {
        Some(RootFolderConfig::Openlist { url, base_path, .. }) => {
            let trimmed = url.trim_end_matches('/');
            let bp = if base_path.starts_with('/') {
                base_path.clone()
            } else {
                format!("/{base_path}")
            };
            (
                Some(url.clone()),
                Some(base_path.clone()),
                format!("{trimmed}{bp}"),
            )
        }
        _ => (None, None, String::new()),
    };

    let local_root = loc
        .as_ref()
        .and_then(|l| l.provider.get_local_path(""))
        .map(|p| p.to_string_lossy().to_string());
    let local_full = loc
        .as_ref()
        .and_then(|l| l.provider.get_local_path(&l.work_rel_path))
        .map(|p| p.to_string_lossy().to_string());

    let path_str = local_root.unwrap_or_else(|| remote_base.clone());
    let full_path = local_full.or_else(|| {
        if !remote_base.is_empty() {
            loc.as_ref()
                .map(|l| format!("{remote_base}/{}", l.work_rel_path))
        } else {
            None
        }
    });

    let root_folder_json = loc.as_ref().map(|l| {
        json!({
            "name": l.root_folder_name,
            "path": path_str,
            "type": l.provider.kind().as_str(),
            "writable": l.provider.writable(),
            "url": remote_url,
            "basePath": remote_base_path,
        })
    });

    Ok(Json(json!({
        "rootFolder": root_folder_json,
        "dir": dir,
        "fullPath": full_path,
        "writable": loc.as_ref().is_some_and(|l| l.writable),
    })))
}

async fn get_work_trackinfo(
    State(state): State<AppState>,
    AxumPath(work_id): AxumPath<i64>,
) -> AppResult<Json<Value>> {
    let row =
        sqlx::query("SELECT id, title, root_folder, dir, track_max_seq FROM t_work WHERE id = ?")
            .bind(work_id)
            .fetch_optional(&state.db)
            .await?
            .ok_or_else(|| AppError::not_found(format!("作品 id={work_id} 不存在")))?;

    let title: String = row.get("title");
    let root_folder: String = row.get("root_folder");
    let dir: String = row.get("dir");
    let track_max_seq: i64 = row.try_get("track_max_seq").unwrap_or(-1);

    let loc = state.providers.resolve_work(&root_folder, &dir).await.ok();
    let cfg = state.config.read().await.clone();
    let cache_dir = work_cache_dir(&cfg.audio_cache_folder_dir, work_id);

    let rows = get_track_rows(&state.db, work_id).await.unwrap_or_default();
    let mut tracks = Vec::with_capacity(rows.len());
    let mut audio_count = 0usize;
    let mut with_duration = 0usize;
    let mut with_lufs = 0usize;
    let mut with_waveform = 0usize;
    let mut with_transcode = 0usize;
    let mut total_size = 0i64;

    for r in rows {
        if r.file_type == "audio" {
            audio_count += 1;
        }
        if r.duration.is_some() {
            with_duration += 1;
        }
        if r.lufs.is_some() {
            with_lufs += 1;
        }
        if r.waveform_path.is_some() {
            with_waveform += 1;
        }
        if r.transcode.is_some() {
            with_transcode += 1;
        }
        total_size += r.size;

        let root_rel = loc
            .as_ref()
            .map(|l| join_posix(&l.work_rel_path, &r.rel_path))
            .unwrap_or_else(|| r.rel_path.clone());

        let waveform_file = match r.waveform_path.as_deref() {
            Some(wp) => {
                let abs = PathBuf::from(&cfg.audio_cache_folder_dir).join(wp);
                Some(match tokio::fs::metadata(&abs).await {
                    Ok(m) => json!({
                        "path": abs.to_string_lossy(),
                        "exists": true,
                        "size": m.len(),
                        "mtime": m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as i64).unwrap_or(0),
                    }),
                    Err(_) => json!({
                        "path": abs.to_string_lossy(),
                        "exists": false,
                        "size": 0,
                        "mtime": 0,
                    }),
                })
            }
            None => None,
        };

        let transcode_val: Value = r
            .transcode
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or(Value::Null);

        tracks.push(json!({
            "id": r.id,
            "seq": r.seq,
            "relPath": r.rel_path,
            "rootRelPath": root_rel,
            "ext": r.ext,
            "fileType": r.file_type,
            "size": r.size,
            "mtime": r.mtime,
            "duration": r.duration,
            "durationProbeMtime": r.duration_probe_mtime,
            "sampleRate": r.sample_rate,
            "channels": r.channels,
            "bitRate": r.bit_rate,
            "lufs": r.lufs,
            "lufsUpdatedAt": r.lufs_updated_at,
            "waveformPath": r.waveform_path,
            "waveformFormat": r.waveform_format,
            "waveformResolution": r.waveform_resolution,
            "waveformUpdatedAt": r.waveform_updated_at,
            "transcode": transcode_val,
            "createdAt": r.created_at,
            "updatedAt": r.updated_at,
            "waveformFile": waveform_file,
        }));
    }

    let rf_cfg = cfg.root_folders.iter().find(|rf| rf.name() == root_folder);
    let (remote_url, remote_bp, remote_base) = match rf_cfg {
        Some(RootFolderConfig::Openlist { url, base_path, .. }) => {
            let trimmed = url.trim_end_matches('/');
            let bp = if base_path.starts_with('/') {
                base_path.clone()
            } else {
                format!("/{base_path}")
            };
            (
                Some(url.clone()),
                Some(base_path.clone()),
                format!("{trimmed}{bp}"),
            )
        }
        _ => (None, None, String::new()),
    };

    Ok(Json(json!({
        "work": {
            "id": work_id,
            "title": title,
            "dir": dir,
            "trackMaxSeq": track_max_seq,
        },
        "mediaLibrary": {
            "name": loc.as_ref().map(|l| l.root_folder_name.as_str()).unwrap_or(&root_folder),
            "type": loc.as_ref().map(|l| l.provider.kind().as_str()).unwrap_or("local"),
            "writable": loc.as_ref().is_some_and(|l| l.writable),
            "absolutePath": loc.as_ref().and_then(|l| l.provider.get_local_path("")).map(|p| p.to_string_lossy().to_string()).unwrap_or_else(|| remote_base.clone()),
            "url": remote_url,
            "basePath": remote_bp,
        },
        "paths": {
            "dir": dir,
            "fullPath": loc.as_ref().and_then(|l| l.provider.get_local_path(&l.work_rel_path)).map(|p| p.to_string_lossy().to_string()).or(if remote_base.is_empty() { None } else { Some(remote_base) }),
            "cacheDir": cache_dir.to_string_lossy(),
        },
        "trackTableReady": true,
        "summary": {
            "total": tracks.len(),
            "audio": audio_count,
            "withDuration": with_duration,
            "withLufs": with_lufs,
            "withWaveform": with_waveform,
            "withTranscode": with_transcode,
            "totalSize": total_size,
        },
        "tracks": tracks,
    })))
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/cover/{id}", get(get_cover))
        .route("/work/{id}", get(get_work).delete(delete_work_handler))
        .route("/workInfo/{code}", get(get_work_info_by_code))
        .route("/tracks/{id}", get(get_tracks))
        .route("/works", get(list_works))
        .route("/search", get(search_works))
        .route("/uncensor/tags", post(uncensor_tags))
        .route("/work/scan/{id}", post(rescan_work))
        .route("/work/{id}/cover", post(fetch_work_cover))
        .route("/work/fix/gbk/{id}", post(fix_work_gbk_legacy))
        .route("/work/{id}/fileinfo", get(get_work_fileinfo))
        .route("/work/{id}/trackinfo", get(get_work_trackinfo))
        // circles
        .route(
            "/circles",
            get(|State(s): State<AppState>| taxonomy_list(s, "circle")),
        )
        .route(
            "/circles/",
            get(|State(s): State<AppState>| taxonomy_list(s, "circle")),
        )
        .route(
            "/circles/{id}",
            get(
                |State(s): State<AppState>, AxumPath(id): AxumPath<String>| {
                    taxonomy_one(s, "circle", id)
                },
            ),
        )
        .route(
            "/circles/{id}/works",
            get(
                |State(s): State<AppState>,
                 u: AuthUser,
                 AxumPath(id): AxumPath<String>,
                 Query(q): Query<WorksListQuery>| {
                    taxonomy_works(s, u, "circle", id, q)
                },
            ),
        )
        // tags
        .route(
            "/tags",
            get(|State(s): State<AppState>| taxonomy_list(s, "tag")),
        )
        .route(
            "/tags/",
            get(|State(s): State<AppState>| taxonomy_list(s, "tag")),
        )
        .route(
            "/tags/{id}",
            get(
                |State(s): State<AppState>, AxumPath(id): AxumPath<String>| {
                    taxonomy_one(s, "tag", id)
                },
            ),
        )
        .route(
            "/tags/{id}/works",
            get(
                |State(s): State<AppState>,
                 u: AuthUser,
                 AxumPath(id): AxumPath<String>,
                 Query(q): Query<WorksListQuery>| {
                    taxonomy_works(s, u, "tag", id, q)
                },
            ),
        )
        // vas
        .route(
            "/vas",
            get(|State(s): State<AppState>| taxonomy_list(s, "va")),
        )
        .route(
            "/vas/",
            get(|State(s): State<AppState>| taxonomy_list(s, "va")),
        )
        .route(
            "/vas/{id}",
            get(
                |State(s): State<AppState>, AxumPath(id): AxumPath<String>| {
                    taxonomy_one(s, "va", id)
                },
            ),
        )
        .route(
            "/vas/{id}/works",
            get(
                |State(s): State<AppState>,
                 u: AuthUser,
                 AxumPath(id): AxumPath<String>,
                 Query(q): Query<WorksListQuery>| taxonomy_works(s, u, "va", id, q),
            ),
        )
        // illustrators (NEW!)
        .route(
            "/illustrators",
            get(|State(s): State<AppState>| taxonomy_list(s, "illustrator")),
        )
        .route(
            "/illustrators/",
            get(|State(s): State<AppState>| taxonomy_list(s, "illustrator")),
        )
        .route(
            "/illustrators/{id}",
            get(
                |State(s): State<AppState>, AxumPath(id): AxumPath<String>| {
                    taxonomy_one(s, "illustrator", id)
                },
            ),
        )
        .route(
            "/illustrators/{id}/works",
            get(
                |State(s): State<AppState>,
                 u: AuthUser,
                 AxumPath(id): AxumPath<String>,
                 Query(q): Query<WorksListQuery>| {
                    taxonomy_works(s, u, "illustrator", id, q)
                },
            ),
        )
}
