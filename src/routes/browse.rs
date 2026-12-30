use crate::auth::{require_admin, AuthUser};
use crate::config::CREDENTIAL_PLACEHOLDER;
use crate::error::{AppError, AppResult};
use crate::fs::openlist::OpenListProvider;
use crate::fs::provider::FileSystemProvider;
use crate::fs::tracks::natural_cmp_strings;
use crate::state::AppState;
use axum::extract::State;
use axum::routing::post;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const MAX_ENTRIES: usize = 2000;

#[derive(Debug, Deserialize, Default)]
struct LocalBrowseBody {
    path: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct OpenListBrowseBody {
    name: Option<String>,
    url: Option<String>,
    username: Option<String>,
    password: Option<String>,
    path: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct CheckBrowseBody {
    mode: Option<String>,
    path: Option<String>,
    name: Option<String>,
    url: Option<String>,
    username: Option<String>,
    password: Option<String>,
}

fn home_dir() -> String {
    dirs::home_dir()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| "/".to_string())
}

fn list_local_dirs(dir: &Path) -> std::io::Result<Vec<Value>> {
    let mut entries = Vec::new();
    for item in std::fs::read_dir(dir)? {
        let Ok(de) = item else { continue };
        let Ok(meta) = std::fs::metadata(de.path()) else {
            continue;
        };
        if !meta.is_dir() {
            continue;
        }
        let Some(name) = de.file_name().to_str().map(String::from) else {
            continue;
        };
        entries.push((name, de.path().to_string_lossy().to_string()));
        if entries.len() >= MAX_ENTRIES {
            break;
        }
    }
    entries.sort_by(|a, b| natural_cmp_strings(&a.0, &b.0));
    Ok(entries
        .into_iter()
        .map(|(name, path)| json!({ "name": name, "path": path }))
        .collect())
}

async fn browse_local(
    State(state): State<AppState>,
    user: AuthUser,
    Json(body): Json<LocalBrowseBody>,
) -> AppResult<Json<Value>> {
    require_admin(&state, &user, "只有 admin 账号能浏览文件夹.").await?;
    let default_path = state.config.read().await.voice_work_default_path.clone();
    let requested = body
        .path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            if default_path.is_empty() {
                PathBuf::from(home_dir())
            } else {
                PathBuf::from(default_path)
            }
        });

    let target = if requested.is_absolute() {
        requested
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("/"))
            .join(requested)
    };

    let t_clone = target.clone();
    match tokio::task::spawn_blocking(move || list_local_dirs(&t_clone))
        .await
        .map_err(|e| AppError::internal(e.to_string()))?
    {
        Ok(entries) => {
            let parent = target.parent().map(|p| p.to_string_lossy().to_string());
            Ok(Json(json!({
                "path": target.to_string_lossy(),
                "parent": parent,
                "home": home_dir(),
                "entries": entries,
                "notice": null,
            })))
        }
        Err(err) => {
            let fallback = PathBuf::from(home_dir());
            if target != fallback {
                let fb = fallback.clone();
                if let Ok(Ok(entries)) =
                    tokio::task::spawn_blocking(move || list_local_dirs(&fb)).await
                {
                    let parent = fallback.parent().map(|p| p.to_string_lossy().to_string());
                    return Ok(Json(json!({
                        "path": fallback.to_string_lossy(),
                        "parent": parent,
                        "home": home_dir(),
                        "entries": entries,
                        "notice": format!("原路径 {} 不可用（{err}），已定位到主目录", target.display()),
                    })));
                }
            }
            Err(AppError::bad_request(format!(
                "无法读取文件夹 {}：{err}",
                target.display()
            )))
        }
    }
}

async fn resolve_openlist_params(
    state: &AppState,
    name: Option<&str>,
    url: Option<&str>,
    username: Option<&str>,
    password: Option<&str>,
    path: Option<&str>,
) -> AppResult<(String, String, String, String)> {
    let clean_url = url.unwrap_or("").trim().trim_end_matches('/').to_string();
    if clean_url.is_empty() {
        return Err(AppError::bad_request("请先填写 OpenList 地址."));
    }
    let mut pw = password.unwrap_or("").to_string();
    let user = username.unwrap_or("").to_string();
    if pw == CREDENTIAL_PLACEHOLDER {
        let cfg = state.config.read().await;
        pw = name
            .and_then(|n| cfg.find_openlist_password(n))
            .unwrap_or_default();
    }
    let target_path = path
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("/")
        .to_string();
    Ok((clean_url, user, pw, target_path))
}

async fn browse_openlist(
    State(state): State<AppState>,
    user: AuthUser,
    Json(body): Json<OpenListBrowseBody>,
) -> AppResult<Json<Value>> {
    require_admin(&state, &user, "只有 admin 账号能浏览文件夹.").await?;
    let (url, username, password, target_path) = resolve_openlist_params(
        &state,
        body.name.as_deref(),
        body.url.as_deref(),
        body.username.as_deref(),
        body.password.as_deref(),
        body.path.as_deref(),
    )
    .await?;

    let provider = OpenListProvider::new(
        "__browse__".into(),
        url,
        target_path.clone(),
        username,
        password,
        Some(15_000),
        None,
        Vec::new(),
    );
    provider
        .init()
        .await
        .map_err(|e| AppError::bad_request(e.to_string()))?;
    let listed = provider
        .list("")
        .await
        .map_err(|e| AppError::bad_request(e.to_string()))?;
    let entries: Vec<Value> = listed
        .into_iter()
        .filter(|e| e.is_dir)
        .take(MAX_ENTRIES)
        .map(|e| {
            let full = if target_path == "/" {
                format!("/{}", e.rel_path)
            } else {
                format!("{}/{}", target_path.trim_end_matches('/'), e.rel_path)
            };
            json!({ "name": e.name, "path": full })
        })
        .collect();

    let parent = if target_path == "/" {
        None
    } else {
        let p = Path::new(&target_path)
            .parent()
            .map(|p| p.to_string_lossy().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "/".to_string());
        Some(p)
    };

    Ok(Json(json!({
        "path": target_path,
        "parent": parent,
        "home": "/",
        "entries": entries,
    })))
}

async fn browse_check(
    State(state): State<AppState>,
    user: AuthUser,
    Json(body): Json<CheckBrowseBody>,
) -> AppResult<Json<Value>> {
    require_admin(&state, &user, "只有 admin 账号能浏览文件夹.").await?;
    let mode = body.mode.as_deref().unwrap_or("local");
    let raw_path = body.path.as_deref().unwrap_or("").trim();
    if raw_path.is_empty() {
        return Ok(Json(json!({
            "ok": false,
            "error": if mode == "openlist" { "请填写 OpenList 根路径." } else { "请填写文件夹绝对路径." }
        })));
    }

    if mode != "openlist" {
        let target = PathBuf::from(raw_path);
        match tokio::fs::metadata(&target).await {
            Ok(meta) if meta.is_dir() => Ok(Json(
                json!({ "ok": true, "path": target.to_string_lossy() }),
            )),
            Ok(_) => Ok(Json(
                json!({ "ok": false, "path": target.to_string_lossy(), "error": format!("不是文件夹：{}", target.display()) }),
            )),
            Err(err) => Ok(Json(
                json!({ "ok": false, "path": target.to_string_lossy(), "error": format!("文件夹不可用：{}（{err}）", target.display()) }),
            )),
        }
    } else {
        match resolve_openlist_params(
            &state,
            body.name.as_deref(),
            body.url.as_deref(),
            body.username.as_deref(),
            body.password.as_deref(),
            Some(raw_path),
        )
        .await
        {
            Err(err) => Ok(Json(json!({ "ok": false, "error": err.to_string() }))),
            Ok((url, username, password, target_path)) => {
                let provider = OpenListProvider::new(
                    "__browse__".into(),
                    url,
                    target_path.clone(),
                    username,
                    password,
                    Some(15_000),
                    None,
                    Vec::new(),
                );
                match provider.init().await {
                    Ok(()) => Ok(Json(json!({ "ok": true, "path": target_path }))),
                    Err(err) => Ok(Json(
                        json!({ "ok": false, "path": target_path, "error": err.to_string() }),
                    )),
                }
            }
        }
    }
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/local", post(browse_local))
        .route("/openlist", post(browse_openlist))
        .route("/check", post(browse_check))
}
