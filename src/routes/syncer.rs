use crate::auth::{require_admin, AuthUser};
use crate::config::RootFolderConfig;
use crate::error::{AppError, AppResult};
use crate::fs::local::assert_path_within_root;
use crate::id_converter::code_to_id_number;
use crate::state::AppState;
use axum::extract::{Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::io::AsyncWriteExt;
use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncNode {
    pub title: String,
    #[serde(rename = "type")]
    pub node_type: String,
    #[serde(default)]
    pub children: Option<Vec<SyncNode>>,
    #[serde(default)]
    pub media_download_url: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncTaskSnapshot {
    pub id: String,
    pub code: String,
    pub host: String,
    pub overwrite: bool,
    pub root_folder_name: String,
    pub write_folder_path: String,
    pub finished: bool,
    pub error: bool,
    pub stop: bool,
    pub status: String,
}

struct SyncTaskInner {
    id: String,
    code: String,
    host: String,
    overwrite: bool,
    root_folder_name: String,
    root_path: PathBuf,
    write_folder_path: PathBuf,
    tree_tracks: Vec<SyncNode>,
    finished: AtomicBool,
    error: AtomicBool,
    stop: AtomicBool,
    status: Mutex<String>,
    /// 串行化该任务的停止/重启/运行句柄，避免重复下载与临时文件竞争
    runner: Mutex<Option<(CancellationToken, JoinHandle<()>)>>,
}

impl SyncTaskInner {
    async fn snapshot(&self) -> SyncTaskSnapshot {
        SyncTaskSnapshot {
            id: self.id.clone(),
            code: self.code.clone(),
            host: self.host.clone(),
            overwrite: self.overwrite,
            root_folder_name: self.root_folder_name.clone(),
            write_folder_path: self.write_folder_path.to_string_lossy().to_string(),
            finished: self.finished.load(Ordering::Relaxed),
            error: self.error.load(Ordering::Relaxed),
            stop: self.stop.load(Ordering::Relaxed),
            status: self.status.lock().await.clone(),
        }
    }

    async fn cancel_and_wait(&self) {
        self.stop.store(true, Ordering::Relaxed);
        let prev = self.runner.lock().await.take();
        if let Some((token, handle)) = prev {
            token.cancel();
            let _ = handle.await;
        }
    }
}

#[derive(Default)]
struct SyncerRegistry {
    tasks: HashMap<String, Arc<SyncTaskInner>>,
    code_map: HashMap<String, String>,
}

pub struct SyncerManager {
    registry: Mutex<SyncerRegistry>,
}

impl Default for SyncerManager {
    fn default() -> Self {
        Self::new()
    }
}

impl SyncerManager {
    pub fn new() -> Self {
        Self {
            registry: Mutex::new(SyncerRegistry::default()),
        }
    }
}

fn validate_sync_code(raw: &str) -> AppResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || !trimmed.is_ascii()
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || trimmed.contains('\0')
        || code_to_id_number(trimmed).is_none()
    {
        return Err(AppError::bad_request(format!(
            "非法的作品番号 code（必须为 RJ/BJ/VJ/CC + 数字）: {raw}"
        )));
    }
    Ok(trimmed.to_ascii_uppercase())
}

fn validate_sync_segment(title: &str) -> AppResult<&str> {
    let trimmed = title.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains('\0')
    {
        return Err(AppError::bad_request(format!(
            "同步文件树包含非法路径段: {title}"
        )));
    }
    Ok(trimmed)
}

fn count_nodes(nodes: &[SyncNode]) -> usize {
    let mut c = 0;
    for n in nodes {
        c += 1;
        if let Some(ch) = &n.children {
            c += count_nodes(ch);
        }
    }
    c
}

fn flatten_nodes(
    nodes: &[SyncNode],
    prefix: &Path,
    out: &mut Vec<(PathBuf, SyncNode)>,
) -> AppResult<()> {
    for n in nodes {
        let safe_title = validate_sync_segment(&n.title)?;
        let p = prefix.join(safe_title);
        out.push((p.clone(), n.clone()));
        if n.node_type == "folder" {
            if let Some(ch) = &n.children {
                flatten_nodes(ch, &p, out)?;
            }
        }
    }
    Ok(())
}

async fn spawn_download_task(task: Arc<SyncTaskInner>) {
    task.cancel_and_wait().await;
    task.stop.store(false, Ordering::Relaxed);
    task.finished.store(false, Ordering::Relaxed);
    task.error.store(false, Ordering::Relaxed);

    let token = CancellationToken::new();
    let token_bg = token.clone();
    let task_bg = task.clone();
    let handle = tokio::spawn(async move {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(300))
            .pool_max_idle_per_host(4)
            .pool_idle_timeout(std::time::Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        let run: Result<(), String> = async {
            assert_path_within_root(&task_bg.root_path, &task_bg.write_folder_path)
                .map_err(|e| e.to_string())?;
            tokio::fs::create_dir_all(&task_bg.write_folder_path)
                .await
                .map_err(|e| e.to_string())?;
            assert_path_within_root(&task_bg.root_path, &task_bg.write_folder_path)
                .map_err(|e| e.to_string())?;

            let mut items = Vec::new();
            flatten_nodes(&task_bg.tree_tracks, Path::new(""), &mut items)
                .map_err(|e| e.to_string())?;
            let total = count_nodes(&task_bg.tree_tracks).max(items.len());

            for (idx, (rel, node)) in items.into_iter().enumerate() {
                if token_bg.is_cancelled() || task_bg.stop.load(Ordering::Relaxed) {
                    return Err("任务已手动停止".to_string());
                }
                let dest = task_bg.write_folder_path.join(&rel);
                assert_path_within_root(&task_bg.write_folder_path, &dest)
                    .map_err(|e| e.to_string())?;
                if dest.exists() {
                    *task_bg.status.lock().await = format!("跳过已存在文件: {}", node.title);
                    continue;
                }
                if node.node_type == "folder" {
                    tokio::fs::create_dir_all(&dest)
                        .await
                        .map_err(|e| e.to_string())?;
                    assert_path_within_root(&task_bg.write_folder_path, &dest)
                        .map_err(|e| e.to_string())?;
                    continue;
                }
                let Some(raw_url) = node.media_download_url.as_deref().filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let full_url = if raw_url.starts_with("http://") || raw_url.starts_with("https://")
                {
                    raw_url.to_string()
                } else {
                    format!("{}{}", task_bg.host.trim_end_matches('/'), raw_url)
                };

                if let Some(parent) = dest.parent() {
                    tokio::fs::create_dir_all(parent)
                        .await
                        .map_err(|e| e.to_string())?;
                    assert_path_within_root(&task_bg.write_folder_path, parent)
                        .map_err(|e| e.to_string())?;
                }
                let file_name = dest
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("file");
                let tmp = dest.with_file_name(format!(".{file_name}.{}.part", Uuid::new_v4()));
                assert_path_within_root(&task_bg.write_folder_path, &tmp)
                    .map_err(|e| e.to_string())?;

                let resp = tokio::select! {
                    _ = token_bg.cancelled() => return Err("任务已手动停止".to_string()),
                    res = client.get(&full_url).send() => res.map_err(|e| format!("下载请求失败 {}: {e}", node.title))?,
                };
                if !resp.status().is_success() {
                    return Err(format!("HTTP {} 下载 {}", resp.status(), node.title));
                }
                let content_len = resp.content_length().unwrap_or(0);
                let mut file = tokio::fs::File::create(&tmp)
                    .await
                    .map_err(|e| e.to_string())?;
                let mut stream = resp.bytes_stream();
                let mut downloaded = 0u64;
                loop {
                    let next_chunk = tokio::select! {
                        _ = token_bg.cancelled() => {
                            let _ = tokio::fs::remove_file(&tmp).await;
                            return Err("任务已手动停止".to_string());
                        }
                        chunk = stream.next() => chunk,
                    };
                    let Some(chunk) = next_chunk else {
                        break;
                    };
                    if task_bg.stop.load(Ordering::Relaxed) {
                        let _ = tokio::fs::remove_file(&tmp).await;
                        return Err("任务已手动停止".to_string());
                    }
                    let bytes = match chunk {
                        Ok(b) => b,
                        Err(e) => {
                            let _ = tokio::fs::remove_file(&tmp).await;
                            return Err(e.to_string());
                        }
                    };
                    if let Err(e) = file.write_all(&bytes).await {
                        let _ = tokio::fs::remove_file(&tmp).await;
                        return Err(e.to_string());
                    }
                    downloaded += bytes.len() as u64;
                    *task_bg.status.lock().await = format!(
                        "{} [{}/{}files] [{downloaded}/{content_len} bytes]",
                        node.title,
                        idx + 1,
                        total
                    );
                }
                file.flush().await.map_err(|e| e.to_string())?;
                if let Err(e) = tokio::fs::rename(&tmp, &dest).await {
                    let _ = tokio::fs::remove_file(&tmp).await;
                    return Err(e.to_string());
                }
            }
            Ok(())
        }
        .await;

        match run {
            Ok(()) => {
                *task_bg.status.lock().await = "finished".to_string();
            }
            Err(err) => {
                task_bg.error.store(true, Ordering::Relaxed);
                *task_bg.status.lock().await = format!("sync task error: {err}");
            }
        }
        task_bg.finished.store(true, Ordering::Relaxed);
    });

    *task.runner.lock().await = Some((token, handle));
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PreviewSyncQuery {
    host: String,
    meta_api: String,
    track_api: String,
    filter: String,
}

async fn preview_sync(
    State(state): State<AppState>,
    user: AuthUser,
    Query(q): Query<PreviewSyncQuery>,
) -> AppResult<Json<Value>> {
    require_admin(&state, &user, "只有管理员能使用同步器功能").await?;
    if q.host.is_empty() || q.meta_api.is_empty() || q.track_api.is_empty() || q.filter.is_empty() {
        return Err(AppError::bad_request("parameter should not be empty"));
    }
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .pool_max_idle_per_host(4)
        .pool_idle_timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|e| AppError::internal(e.to_string()))?;

    let meta_url = format!(
        "{}{}",
        q.host.trim_end_matches('/'),
        q.meta_api.replace("{code_for_the_work}", &q.filter)
    );
    let meta_res = match client.get(&meta_url).send().await {
        Ok(r) if r.status().is_success() => r.json::<Value>().await.ok(),
        _ => None,
    };

    let meta = match meta_res {
        Some(v) => v,
        None if q.meta_api.contains("workInfo") => {
            let num =
                code_to_id_number(&q.filter).ok_or_else(|| AppError::bad_request("无效的番号"))?;
            let alt_url = format!(
                "{}{}",
                q.host.trim_end_matches('/'),
                q.meta_api
                    .replace("workInfo", "work")
                    .replace("{code_for_the_work}", &num.to_string())
            );
            client
                .get(&alt_url)
                .send()
                .await
                .map_err(|e| AppError::internal(format!("获取远端元数据失败: {e}")))?
                .json::<Value>()
                .await
                .map_err(|e| AppError::internal(format!("解析远端元数据失败: {e}")))?
        }
        None => return Err(AppError::internal("获取远端作品元数据失败")),
    };

    let id = meta
        .get("id")
        .and_then(|v| {
            v.as_i64()
                .map(|n| n.to_string())
                .or_else(|| v.as_str().map(String::from))
        })
        .ok_or_else(|| AppError::internal("远端元数据缺少 id"))?;

    let track_url = format!(
        "{}{}",
        q.host.trim_end_matches('/'),
        q.track_api.replace("{code_for_the_work}", &id)
    );
    let tracks: Value = client
        .get(&track_url)
        .send()
        .await
        .map_err(|e| AppError::internal(format!("获取远端轨道失败: {e}")))?
        .json()
        .await
        .map_err(|e| AppError::internal(format!("解析远端轨道失败: {e}")))?;

    if !tracks.is_array() {
        return Err(AppError::internal("get tracks failed, result is not array"));
    }
    Ok(Json(json!({ "success": true, "tracks": tracks })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StartSyncBody {
    host: String,
    code: String,
    root_folder_name: String,
    #[serde(default)]
    overwrite: bool,
    tree_tracks: Vec<SyncNode>,
}

async fn start_sync(
    State(state): State<AppState>,
    user: AuthUser,
    Json(body): Json<StartSyncBody>,
) -> AppResult<Json<Value>> {
    require_admin(&state, &user, "只有管理员能启动同步任务").await?;
    if body.host.is_empty() || body.code.is_empty() || body.tree_tracks.is_empty() {
        return Err(AppError::bad_request("parameter should not be empty"));
    }
    let safe_code = validate_sync_code(&body.code)?;
    // 启动前先校验所有文件树节点名称，拒绝任何路径穿越
    let mut validated_items = Vec::new();
    flatten_nodes(&body.tree_tracks, Path::new(""), &mut validated_items)?;

    let root_path = {
        let cfg = state.config.read().await;
        let rf = cfg
            .root_folders
            .iter()
            .find(|r| r.name() == body.root_folder_name)
            .ok_or_else(|| {
                AppError::internal(format!("root folder not found: {}", body.root_folder_name))
            })?;
        match rf {
            RootFolderConfig::Openlist { .. } => {
                return Err(AppError::unsupported_on_remote(
                    "远程媒体库不支持同步写入",
                    &body.root_folder_name,
                ));
            }
            RootFolderConfig::Local { path, .. } => PathBuf::from(path),
        }
    };

    if !root_path.is_dir() {
        return Err(AppError::internal(format!(
            "root folder path not exists: {}",
            root_path.display()
        )));
    }
    let write_folder_path = root_path.join(&safe_code);
    assert_path_within_root(&root_path, &write_folder_path)?;

    let prev_to_stop = {
        let reg = state.syncer.registry.lock().await;
        if let Some(existing_id) = reg.code_map.get(&safe_code) {
            if let Some(t) = reg.tasks.get(existing_id) {
                if !t.finished.load(Ordering::Relaxed) {
                    if !body.overwrite {
                        return Err(AppError::internal(format!(
                            "same code task is not finished yet: {safe_code}"
                        )));
                    }
                    Some(t.clone())
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        }
    };

    if let Some(prev) = prev_to_stop {
        prev.cancel_and_wait().await;
    }

    let task_id = Uuid::new_v4().to_string();
    let task = Arc::new(SyncTaskInner {
        id: task_id.clone(),
        code: safe_code.clone(),
        host: body.host,
        overwrite: body.overwrite,
        root_folder_name: body.root_folder_name,
        root_path,
        write_folder_path,
        tree_tracks: body.tree_tracks,
        finished: AtomicBool::new(false),
        error: AtomicBool::new(false),
        stop: AtomicBool::new(false),
        status: Mutex::new("started".to_string()),
        runner: Mutex::new(None),
    });

    {
        let mut reg = state.syncer.registry.lock().await;
        reg.tasks.insert(task_id.clone(), task.clone());
        reg.code_map.insert(safe_code, task_id.clone());
    }

    spawn_download_task(task).await;

    // 修复原版 taskId: randomUUID 传函数引用丢失的 bug
    Ok(Json(json!({ "success": true, "taskId": task_id })))
}

#[derive(Debug, Deserialize)]
struct TaskIdQuery {
    id: Option<String>,
}

async fn get_sync_tasks(
    State(state): State<AppState>,
    user: AuthUser,
    Query(q): Query<TaskIdQuery>,
) -> AppResult<Json<Value>> {
    require_admin(&state, &user, "只有管理员能查看同步任务").await?;
    let reg = state.syncer.registry.lock().await;
    if let Some(id) = q.id.filter(|s| !s.is_empty()) {
        let task = reg
            .tasks
            .get(&id)
            .ok_or_else(|| AppError::not_found("task not found"))?
            .clone();
        drop(reg);
        let snap = task.snapshot().await;
        return Ok(Json(json!({ "success": true, "info": [snap] })));
    }
    let list: Vec<Arc<SyncTaskInner>> = reg.tasks.values().cloned().collect();
    drop(reg);
    let mut snaps = Vec::with_capacity(list.len());
    for t in list {
        snaps.push(t.snapshot().await);
    }
    Ok(Json(json!({ "success": true, "info": snaps })))
}

async fn delete_sync_task(
    State(state): State<AppState>,
    user: AuthUser,
    Query(q): Query<TaskIdQuery>,
) -> AppResult<Json<Value>> {
    require_admin(&state, &user, "只有管理员能删除同步任务").await?;
    let id =
        q.id.ok_or_else(|| AppError::bad_request("missing task id"))?;
    let removed_task = {
        let mut reg = state.syncer.registry.lock().await;
        let task = reg
            .tasks
            .get(&id)
            .ok_or_else(|| AppError::not_found(format!("invalid task id: {id}")))?;
        if !task.stop.load(Ordering::Relaxed) && !task.finished.load(Ordering::Relaxed) {
            return Err(AppError::internal(format!(
                "task is not stopped or not finished yet, must stop first, then delete: {id}"
            )));
        }
        let code = task.code.clone();
        let removed = reg.tasks.remove(&id);
        if reg.code_map.get(&code).map(String::as_str) == Some(id.as_str()) {
            reg.code_map.remove(&code);
        }
        removed
    };
    if let Some(task) = removed_task {
        task.cancel_and_wait().await;
    }
    Ok(Json(json!({ "success": true })))
}

async fn stop_sync_task(
    State(state): State<AppState>,
    user: AuthUser,
    Query(q): Query<TaskIdQuery>,
) -> AppResult<Json<Value>> {
    require_admin(&state, &user, "只有管理员能停止同步任务").await?;
    let id =
        q.id.ok_or_else(|| AppError::bad_request("missing task id"))?;
    let task = {
        let reg = state.syncer.registry.lock().await;
        reg.tasks
            .get(&id)
            .cloned()
            .ok_or_else(|| AppError::not_found(format!("invalid task id: {id}")))?
    };
    task.stop.store(true, Ordering::Relaxed);
    if let Some((token, _)) = task.runner.lock().await.as_ref() {
        token.cancel();
    }
    Ok(Json(json!({ "success": true })))
}

async fn restart_sync_task(
    State(state): State<AppState>,
    user: AuthUser,
    Query(q): Query<TaskIdQuery>,
) -> AppResult<Json<Value>> {
    require_admin(&state, &user, "只有管理员能重启同步任务").await?;
    let id =
        q.id.ok_or_else(|| AppError::bad_request("missing task id"))?;
    let task = {
        let reg = state.syncer.registry.lock().await;
        reg.tasks
            .get(&id)
            .cloned()
            .ok_or_else(|| AppError::not_found(format!("invalid task id: {id}")))?
    };
    *task.status.lock().await = "waiting for restart".to_string();
    spawn_download_task(task).await;
    Ok(Json(json!({ "success": true })))
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/", get(preview_sync).post(start_sync))
        .route("/task", get(get_sync_tasks).delete(delete_sync_task))
        .route("/task/stop", post(stop_sync_task))
        .route("/task/restart", post(restart_sync_task))
}
