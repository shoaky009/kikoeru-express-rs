use crate::auth::{require_admin, AuthUser};
use crate::db::works::custom_work_metadata;
use crate::error::{AppError, AppResult};
use crate::fs::tracks::{get_cover_path, normalize_cover_type};
use crate::id_converter::id_number_to_code;
use crate::scraper::dlsite::scrape_dlsite_work;
use crate::state::AppState;
use axum::extract::{DefaultBodyLimit, Multipart, Path as AxumPath, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};

async fn edit_work(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(work_id): AxumPath<i64>,
    Json(body): Json<Value>,
) -> AppResult<Json<Value>> {
    require_admin(&state, &user, "只有管理员能编辑作品信息").await?;
    custom_work_metadata(&state.db, work_id, &body).await?;
    Ok(Json(json!({ "success": true })))
}

/// 拉取 DLsite 最新元数据供编辑页预览（含画师 illustrators），不写库
async fn preview_dlsite(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(work_id): AxumPath<i64>,
) -> AppResult<Json<Value>> {
    require_admin(&state, &user, "只有管理员能预览拉取 DLsite 元数据").await?;
    let cfg = state.config.read().await.clone();
    let raw = scrape_dlsite_work(&cfg, work_id)
        .await
        .map_err(|e| AppError::internal(format!("拉取 DLsite 元数据失败：{e}")))?;

    Ok(Json(json!({
        "id": work_id,
        "code": id_number_to_code(work_id),
        "title": raw.title,
        "circle": raw.circle,
        "tags": raw.tags,
        "vas": raw.vas,
        "illustrators": raw.illustrators,
        "release": raw.release,
        "nsfw": raw.nsfw,
        "dl_count": raw.dl_count,
        "price": raw.price,
        "review_count": raw.review_count,
        "rate_count": raw.rate_count,
        "rate_average_2dp": raw.rate_average_2dp,
        "rate_count_detail": raw.rate_count_detail,
        "rank": raw.rank,
        "original_work_id": raw.original_work_id,
        "translation_lang": raw.translation_lang,
        "fetchedAt": chrono::Utc::now().to_rfc3339(),
    })))
}

async fn upload_work_cover(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(work_id): AxumPath<i64>,
    mut multipart: Multipart,
) -> AppResult<Json<Value>> {
    require_admin(&state, &user, "只有管理员能上传作品封面").await?;
    let mut cover_type = "main".to_string();
    let mut img_bytes: Option<Vec<u8>> = None;

    const MAX_WORK_COVER_BYTES: usize = 20 * 1024 * 1024;
    while let Some(mut field) = multipart
        .next_field()
        .await
        .map_err(|e| AppError::bad_request(format!("上传解析失败：{e}")))?
    {
        match field.name() {
            Some("type") => {
                if let Ok(t) = field.text().await {
                    if !t.trim().is_empty() {
                        cover_type = t.trim().to_string();
                    }
                }
            }
            Some("file") => {
                let mut buf = Vec::new();
                while let Some(chunk) = field
                    .chunk()
                    .await
                    .map_err(|e| AppError::bad_request(format!("读取上传文件失败：{e}")))?
                {
                    if buf.len().saturating_add(chunk.len()) > MAX_WORK_COVER_BYTES {
                        return Err(AppError::PayloadTooLarge("封面图片不能超过 20MB".into()));
                    }
                    buf.extend_from_slice(&chunk);
                }
                img_bytes = Some(buf);
            }
            _ => {}
        }
    }

    let cover_type = normalize_cover_type(&cover_type).ok_or_else(|| {
        AppError::bad_request("无效的封面类型，仅支持 main / sam / 240x240 / 360x360")
    })?;
    let bytes = img_bytes.ok_or_else(|| AppError::bad_request("缺少上传文件"))?;
    if !bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Err(AppError::bad_request(
            "图像文件非jpeg，无法保存自定义封面，目前只支持jpeg格式的封面",
        ));
    }

    let cover_dir = state.config.read().await.cover_folder_dir.clone();
    tokio::fs::create_dir_all(&cover_dir).await?;
    let origin_path = get_cover_path(&cover_dir, work_id, cover_type, false);
    let using_path = get_cover_path(&cover_dir, work_id, cover_type, true);

    if !tokio::fs::try_exists(&origin_path).await.unwrap_or(false)
        && tokio::fs::try_exists(&using_path).await.unwrap_or(false)
    {
        let _ = tokio::fs::copy(&using_path, &origin_path).await;
    }
    tokio::fs::write(&using_path, &bytes).await?;

    Ok(Json(json!({ "success": true })))
}

async fn recover_work_cover(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(work_id): AxumPath<i64>,
    body: axum::body::Bytes,
) -> AppResult<Json<Value>> {
    require_admin(&state, &user, "只有管理员能恢复作品封面").await?;
    let mut cover_type = "main".to_string();
    if let Ok(val) = serde_json::from_slice::<Value>(&body) {
        if let Some(t) = val
            .get("type")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            cover_type = t.to_string();
        }
    }
    let cover_type = normalize_cover_type(&cover_type).ok_or_else(|| {
        AppError::bad_request("无效的封面类型，仅支持 main / sam / 240x240 / 360x360")
    })?;
    let cover_dir = state.config.read().await.cover_folder_dir.clone();
    let origin_path = get_cover_path(&cover_dir, work_id, cover_type, false);
    let using_path = get_cover_path(&cover_dir, work_id, cover_type, true);

    if tokio::fs::try_exists(&origin_path).await.unwrap_or(false) {
        tokio::fs::copy(&origin_path, &using_path).await?;
        let _ = tokio::fs::remove_file(&origin_path).await;
        Ok(Json(json!({ "success": true })))
    } else {
        Ok(Json(
            json!({ "success": false, "message": "origin cover not exists" }),
        ))
    }
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/work/{id}", post(edit_work))
        .route("/work/{id}/dlsite", get(preview_dlsite))
        .route(
            "/img/{id}",
            post(upload_work_cover).layer(DefaultBodyLimit::max(25 * 1024 * 1024)),
        )
        .route("/recover/img/{id}", post(recover_work_cover))
}
