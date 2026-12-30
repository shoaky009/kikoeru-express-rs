use crate::auth::{require_admin, AuthUser};
use crate::error::{AppError, AppResult};
use crate::scraper::tags::resolve_tag_name;
use crate::state::AppState;
use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use std::sync::Arc;

#[derive(Debug, Deserialize)]
struct PutAdminConfigBody {
    config: Value,
}

async fn rename_tags_to_language(state: &AppState, tag_language: &str) -> AppResult<usize> {
    let rows: Vec<(i64, String)> = sqlx::query_as("SELECT id, name FROM t_tag")
        .fetch_all(&state.db)
        .await?;
    let mut updated = 0usize;
    let mut tx = crate::db::begin_write(&state.db).await?;
    for (id, current_name) in rows {
        if let Some(new_name) = resolve_tag_name(id, tag_language) {
            if new_name != current_name {
                sqlx::query("UPDATE t_tag SET name = ? WHERE id = ?")
                    .bind(&new_name)
                    .bind(id)
                    .execute(&mut *tx)
                    .await?;
                updated += 1;
            }
        }
    }
    tx.commit().await?;
    Ok(updated)
}

async fn get_admin_config(State(state): State<AppState>, user: AuthUser) -> AppResult<Json<Value>> {
    require_admin(&state, &user, "只有 admin 账号能读取管理配置文件.").await?;
    let cfg = state.config.read().await;
    Ok(Json(json!({ "config": cfg.redacted_json() })))
}

async fn put_admin_config(
    State(state): State<AppState>,
    user: AuthUser,
    Json(body): Json<PutAdminConfigBody>,
) -> AppResult<Json<Value>> {
    require_admin(&state, &user, "只有 admin 账号能修改配置文件.").await?;

    // 串行化完整配置更新链路（落盘 -> 发布内存配置 -> 重载媒体库 -> 标签改名），避免并发 PUT 乱序覆盖
    let _update_guard = state.config_update_lock.lock().await;

    let (old_lang, new_lang, updated_cfg) = {
        let current = state.config_snapshot().await;
        let old_lang = current.tag_language.clone();
        let data_dir = state.data_dir.clone();
        let patch = body.config;
        let next = tokio::task::spawn_blocking(move || {
            let mut draft = (*current).clone();
            draft.apply_admin_patch(patch, &data_dir)?;
            Ok::<_, anyhow::Error>(draft)
        })
        .await
        .map_err(|e| AppError::internal(format!("保存配置任务异常: {e}")))?
        .map_err(|e| AppError::internal(format!("保存配置失败: {e}")))?;

        let new_lang = next.tag_language.clone();
        let arc = Arc::new(next);
        *state.config.write().await = arc.clone();
        (old_lang, new_lang, arc)
    };

    // 重建媒体库 provider 注册表
    state.providers.reload(&updated_cfg).await;

    if new_lang != old_lang {
        let updated = rename_tags_to_language(&state, &new_lang).await?;
        Ok(Json(json!({
            "message": format!("保存成功，已根据 tagLanguage={new_lang} 更新 {updated} 个标签名称.")
        })))
    } else {
        Ok(Json(json!({ "message": "保存成功." })))
    }
}

async fn refresh_tags(State(state): State<AppState>, user: AuthUser) -> AppResult<Json<Value>> {
    require_admin(&state, &user, "只有 admin 账号能修改配置文件.").await?;
    let lang = state.config.read().await.tag_language.clone();
    let updated = rename_tags_to_language(&state, &lang).await?;
    Ok(Json(json!({
        "message": format!("已根据 tagLanguage={lang} 刷新 {updated} 个标签名称.")
    })))
}

async fn get_shared_config(State(state): State<AppState>) -> AppResult<Json<Value>> {
    let cfg = state.config.read().await;
    Ok(Json(json!({
        "sharedConfig": {
            "rewindSeekTime": cfg.rewind_seek_time,
            "forwardSeekTime": cfg.forward_seek_time,
        }
    })))
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/admin", get(get_admin_config).put(put_admin_config))
        .route("/admin/refresh-tags", post(refresh_tags))
        .route("/shared", get(get_shared_config))
}
