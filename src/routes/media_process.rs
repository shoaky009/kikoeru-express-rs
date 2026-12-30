use crate::db::tracks::{get_track_row, update_track_lufs, update_track_waveform, TrackRow};
use crate::error::{AppError, AppResult};
use crate::fs::audio_cache::{
    delete_old_transcode_files, gen_transcode_output_path, gen_waveform_path,
    relative_waveform_path,
};
use crate::fs::audio_proc::{
    calculate_lufs_read_only, compute_audio_waveform, convert_audio_to_m4a, decode_audio_waveform,
    empty_loudnorm_with_i, encode_audio_waveform, merge_audio_waveform, AudioWaveform,
    DEFAULT_WAVEFORM_BUCKET_SEC, WAVEFORM_FORMAT,
};
use crate::fs::tracks::is_supported_media_ext;
use crate::routes::media::serve_local_file;
use crate::state::AppState;
use axum::extract::{Path as AxumPath, Query, Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures::Stream;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::Row;
use std::collections::HashMap;
use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{watch, Mutex, Semaphore};
use uuid::Uuid;

pub const RESULT_WAIT_DEFAULT_MS: u64 = 15 * 60 * 1000;
pub const RESULT_WAIT_MAX_MS: u64 = 60 * 60 * 1000;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskProgressInfo {
    pub state: String, // "queued" | "running" | "done" | "failed"
    pub percent: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bit_rate: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub updated_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timemark: Option<String>,
}

#[derive(Clone)]
pub struct TaskEntry {
    pub tx: watch::Sender<TaskProgressInfo>,
    pub rx: watch::Receiver<TaskProgressInfo>,
}

pub struct TaskRegistry {
    map: Mutex<HashMap<String, TaskEntry>>,
}

impl Default for TaskRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl TaskRegistry {
    pub fn new() -> Self {
        Self {
            map: Mutex::new(HashMap::new()),
        }
    }

    pub async fn get(&self, key: &str) -> Option<TaskEntry> {
        self.map.lock().await.get(key).cloned()
    }

    pub async fn get_active(&self, key: &str) -> Option<TaskEntry> {
        let entry = self.map.lock().await.get(key).cloned()?;
        let st = entry.rx.borrow().state.clone();
        if st == "queued" || st == "running" {
            Some(entry)
        } else {
            None
        }
    }

    /// 原子检查或预留任务，避免并发请求对同一音轨重复启动 FFmpeg
    pub async fn get_or_create_active(
        &self,
        key: String,
        bit_rate: Option<u32>,
    ) -> (TaskEntry, bool) {
        let mut guard = self.map.lock().await;
        if let Some(existing) = guard.get(&key) {
            let st = existing.rx.borrow().state.clone();
            if st == "queued" || st == "running" {
                return (existing.clone(), true);
            }
        }
        let init = TaskProgressInfo {
            state: "queued".to_string(),
            percent: 0,
            bit_rate,
            error: None,
            updated_at: chrono::Utc::now().timestamp_millis(),
            timemark: None,
        };
        let (tx, rx) = watch::channel(init);
        let entry = TaskEntry { tx, rx };
        guard.insert(key, entry.clone());
        (entry, false)
    }

    pub async fn remove_later(self: &Arc<Self>, key: String, keep: Duration) {
        let reg = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(keep).await;
            let mut guard = reg.map.lock().await;
            if let Some(e) = guard.get(&key) {
                let st = e.rx.borrow().state.clone();
                if st == "done" || st == "failed" {
                    guard.remove(&key);
                }
            }
        });
    }
}

pub struct MediaTaskManager {
    pub transcode: Arc<TaskRegistry>,
    pub loudnorm: Arc<TaskRegistry>,
    pub waveform: Arc<TaskRegistry>,
    pub transcode_sem: Arc<Semaphore>,
    pub light_sem: Arc<Semaphore>,
    pub heavy_sem: Arc<Semaphore>,
}

impl Default for MediaTaskManager {
    fn default() -> Self {
        Self::new()
    }
}

impl MediaTaskManager {
    pub fn new() -> Self {
        Self {
            transcode: Arc::new(TaskRegistry::new()),
            loudnorm: Arc::new(TaskRegistry::new()),
            waveform: Arc::new(TaskRegistry::new()),
            transcode_sem: Arc::new(Semaphore::new(2)),
            light_sem: Arc::new(Semaphore::new(2)),
            heavy_sem: Arc::new(Semaphore::new(1)),
        }
    }
}

pub fn transcode_task_key(work_id: i64, seq: i64, bit_rate: u32) -> String {
    format!("{work_id}_{seq}_{bit_rate}")
}

pub fn track_task_key(work_id: i64, seq: i64) -> String {
    format!("{work_id}/{seq}")
}

pub async fn resolve_track_source(
    state: &AppState,
    work_id: i64,
    row: &TrackRow,
) -> AppResult<String> {
    let work_row = sqlx::query("SELECT root_folder, dir FROM t_work WHERE id = ?")
        .bind(work_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| AppError::not_found(format!("作品 id={work_id} 不存在")))?;
    let rf: String = work_row.get("root_folder");
    let dir: String = work_row.get("dir");
    let loc = state.providers.resolve_work(&rf, &dir).await?;
    let root_rel = loc.to_root_rel_path(&row.rel_path);
    if let Some(local) = loc.provider.get_local_path(&root_rel) {
        return Ok(local.to_string_lossy().to_string());
    }
    loc.provider.resolve_source(&root_rel).await
}

pub fn has_cached_waveform(audio_cache_dir: &str, row: &TrackRow) -> bool {
    let (Some(wp), Some(wf)) = (&row.waveform_path, &row.waveform_format) else {
        return false;
    };
    if wf != WAVEFORM_FORMAT {
        return false;
    }
    PathBuf::from(audio_cache_dir).join(wp).is_file()
}

pub async fn read_cached_waveform(
    state: &AppState,
    work_id: i64,
    seq: i64,
) -> AppResult<Option<(Vec<u8>, AudioWaveform)>> {
    let Some(row) = get_track_row(&state.db, work_id, seq).await? else {
        return Ok(None);
    };
    let (Some(wp), Some(wf)) = (row.waveform_path, row.waveform_format) else {
        return Ok(None);
    };
    if wf != WAVEFORM_FORMAT {
        return Ok(None);
    }
    let cache_dir = state.config.read().await.audio_cache_folder_dir.clone();
    let abs = PathBuf::from(cache_dir).join(wp);
    let Ok(bytes) = tokio::fs::read(&abs).await else {
        return Ok(None);
    };
    match decode_audio_waveform(&bytes) {
        Ok(decoded) => Ok(Some((bytes, decoded))),
        Err(_) => Ok(None),
    }
}

/// 校验转码缓存是否有效（同时核对源文件 mtime，防止替换音频文件后仍播放旧转码缓存）
pub fn is_transcode_ready(
    audio_cache_dir: &str,
    work_id: i64,
    seq: i64,
    bit_rate: u32,
    row: &TrackRow,
) -> bool {
    let out_path = gen_transcode_output_path(audio_cache_dir, work_id, seq, bit_rate);
    if !out_path.is_file() {
        return false;
    }
    if let Some(ref tc_raw) = row.transcode {
        if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(tc_raw) {
            if let Some(entry) = map.get(&bit_rate.to_string()) {
                if let Some(recorded_mtime) = entry.get("mtime").and_then(Value::as_i64) {
                    if recorded_mtime == row.mtime {
                        return true;
                    }
                    let _ = std::fs::remove_file(&out_path);
                    return false;
                }
            }
        }
    }
    // 兼容历史未写 transcode 元数据的缓存文件：若缓存文件早于源文件 mtime 则视为过期
    if row.mtime > 0 {
        if let Ok(meta) = std::fs::metadata(&out_path) {
            if let Ok(modified) = meta.modified() {
                if let Ok(dur) = modified.duration_since(std::time::UNIX_EPOCH) {
                    let cache_ms = (dur.as_secs_f64() * 1000.0).round() as i64;
                    if cache_ms + 1000 < row.mtime {
                        let _ = std::fs::remove_file(&out_path);
                        return false;
                    }
                }
            }
        }
    }
    true
}

async fn record_track_transcode_meta(
    pool: &sqlx::SqlitePool,
    work_id: i64,
    seq: i64,
    bit_rate: u32,
    source_mtime: i64,
) -> AppResult<()> {
    let existing: Option<String> = sqlx::query_scalar(
        "SELECT CAST(transcode AS TEXT) FROM t_track WHERE work_id = ? AND seq = ?",
    )
    .bind(work_id)
    .bind(seq)
    .fetch_optional(pool)
    .await?
    .flatten();

    let mut map = existing
        .as_deref()
        .and_then(|s| serde_json::from_str::<serde_json::Map<String, Value>>(s).ok())
        .unwrap_or_default();
    map.insert(
        bit_rate.to_string(),
        json!({
            "mtime": source_mtime,
            "updatedAt": chrono::Utc::now().timestamp_millis(),
        }),
    );
    let serialized = serde_json::to_string(&Value::Object(map)).unwrap_or_else(|_| "{}".into());
    sqlx::query(
        "UPDATE t_track SET transcode = ?, updated_at = CURRENT_TIMESTAMP WHERE work_id = ? AND seq = ?",
    )
    .bind(serialized)
    .bind(work_id)
    .bind(seq)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn start_transcode_task(
    state: AppState,
    work_id: i64,
    seq: i64,
    bit_rate: u32,
) -> AppResult<(TaskEntry, bool)> {
    let row = get_track_row(&state.db, work_id, seq)
        .await?
        .ok_or_else(|| AppError::not_found(format!("找不到 track: {work_id}/{seq}")))?;
    if !is_supported_media_ext(&row.ext) {
        return Err(AppError::bad_request("Unsupported media type"));
    }

    let key = transcode_task_key(work_id, seq, bit_rate);
    let (entry, already_running) = state
        .media_tasks
        .transcode
        .get_or_create_active(key.clone(), Some(bit_rate))
        .await;
    if already_running {
        return Ok((entry, true));
    }

    let tx = entry.tx.clone();
    let state_bg = state.clone();
    let key_bg = key.clone();
    tokio::spawn(async move {
        let res: AppResult<()> = async {
            let _permit = state_bg
                .media_tasks
                .transcode_sem
                .acquire()
                .await
                .map_err(|e| AppError::internal(e.to_string()))?;

            let (cache_dir, keep_count) = {
                let cfg = state_bg.config.read().await;
                (cfg.audio_cache_folder_dir.clone(), cfg.transcode_keep_count)
            };
            let out_path = gen_transcode_output_path(&cache_dir, work_id, seq, bit_rate);
            if is_transcode_ready(&cache_dir, work_id, seq, bit_rate, &row) {
                return Ok(());
            }
            let source = resolve_track_source(&state_bg, work_id, &row).await?;
            if let Some(parent) = out_path.parent() {
                tokio::fs::create_dir_all(parent).await?;
            }
            // 同目录唯一临时文件，完成后原子 rename 发布，避免并发覆写与半截文件
            let temp_path = out_path.with_file_name(format!(
                ".transcode_{}_{}_{}_{}.m4a.tmp",
                work_id,
                seq,
                bit_rate,
                Uuid::new_v4()
            ));
            let _ = tx.send(TaskProgressInfo {
                state: "running".into(),
                percent: 0,
                bit_rate: Some(bit_rate),
                error: None,
                updated_at: chrono::Utc::now().timestamp_millis(),
                timemark: None,
            });
            let tx_prog = tx.clone();
            let conv_res = convert_audio_to_m4a(
                &source,
                &temp_path,
                bit_rate,
                row.duration,
                move |pct, timemark| {
                    let _ = tx_prog.send(TaskProgressInfo {
                        state: "running".into(),
                        percent: pct.min(99),
                        bit_rate: Some(bit_rate),
                        error: None,
                        updated_at: chrono::Utc::now().timestamp_millis(),
                        timemark,
                    });
                },
            )
            .await;

            if let Err(err) = conv_res {
                let _ = tokio::fs::remove_file(&temp_path).await;
                return Err(err);
            }
            if let Err(err) = tokio::fs::rename(&temp_path, &out_path).await {
                let _ = tokio::fs::remove_file(&temp_path).await;
                return Err(AppError::Io(err));
            }
            let _ =
                record_track_transcode_meta(&state_bg.db, work_id, seq, bit_rate, row.mtime).await;
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(10)).await;
                let _ = tokio::task::spawn_blocking(move || {
                    delete_old_transcode_files(&cache_dir, keep_count);
                })
                .await;
            });
            Ok(())
        }
        .await;

        match res {
            Ok(()) => {
                let _ = tx.send(TaskProgressInfo {
                    state: "done".into(),
                    percent: 100,
                    bit_rate: Some(bit_rate),
                    error: None,
                    updated_at: chrono::Utc::now().timestamp_millis(),
                    timemark: None,
                });
            }
            Err(err) => {
                let _ = tx.send(TaskProgressInfo {
                    state: "failed".into(),
                    percent: 0,
                    bit_rate: Some(bit_rate),
                    error: Some(err.to_string()),
                    updated_at: chrono::Utc::now().timestamp_millis(),
                    timemark: None,
                });
            }
        }
        state_bg
            .media_tasks
            .transcode
            .remove_later(key_bg, Duration::from_secs(60))
            .await;
    });

    Ok((entry, false))
}

pub async fn start_loudnorm_task(
    state: AppState,
    work_id: i64,
    seq: i64,
    row: TrackRow,
) -> AppResult<(TaskEntry, bool)> {
    let key = track_task_key(work_id, seq);
    let (entry, already_running) = state
        .media_tasks
        .loudnorm
        .get_or_create_active(key.clone(), None)
        .await;
    if already_running {
        return Ok((entry, true));
    }

    let tx = entry.tx.clone();
    let state_bg = state.clone();
    let key_bg = key.clone();

    tokio::spawn(async move {
        let res: AppResult<()> = async {
            let _permit = state_bg
                .media_tasks
                .light_sem
                .acquire()
                .await
                .map_err(|e| AppError::internal(e.to_string()))?;
            let source = resolve_track_source(&state_bg, work_id, &row).await?;
            let _ = tx.send(TaskProgressInfo {
                state: "running".into(),
                percent: 0,
                bit_rate: None,
                error: None,
                updated_at: chrono::Utc::now().timestamp_millis(),
                timemark: None,
            });
            let tx_prog = tx.clone();
            let loudnorm = calculate_lufs_read_only(&source, row.duration, move |pct| {
                let _ = tx_prog.send(TaskProgressInfo {
                    state: "running".into(),
                    percent: pct.min(99),
                    bit_rate: None,
                    error: None,
                    updated_at: chrono::Utc::now().timestamp_millis(),
                    timemark: None,
                });
            })
            .await?;
            if let Ok(val) = loudnorm.input_i.parse::<f64>() {
                if val.is_finite() {
                    update_track_lufs(&state_bg.db, work_id, seq, val).await?;
                }
            }
            Ok(())
        }
        .await;

        match res {
            Ok(()) => {
                let _ = tx.send(TaskProgressInfo {
                    state: "done".into(),
                    percent: 100,
                    bit_rate: None,
                    error: None,
                    updated_at: chrono::Utc::now().timestamp_millis(),
                    timemark: None,
                });
            }
            Err(err) => {
                let _ = tx.send(TaskProgressInfo {
                    state: "failed".into(),
                    percent: 0,
                    bit_rate: None,
                    error: Some(err.to_string()),
                    updated_at: chrono::Utc::now().timestamp_millis(),
                    timemark: None,
                });
            }
        }
        state_bg
            .media_tasks
            .loudnorm
            .remove_later(key_bg, Duration::from_secs(60))
            .await;
    });

    Ok((entry, false))
}

pub async fn start_waveform_task(
    state: AppState,
    work_id: i64,
    seq: i64,
    row: TrackRow,
) -> AppResult<(TaskEntry, bool)> {
    let key = track_task_key(work_id, seq);
    let (entry, already_running) = state
        .media_tasks
        .waveform
        .get_or_create_active(key.clone(), None)
        .await;
    if already_running {
        return Ok((entry, true));
    }

    let tx = entry.tx.clone();
    let state_bg = state.clone();
    let key_bg = key.clone();

    tokio::spawn(async move {
        let res: AppResult<()> = async {
            let _permit = state_bg
                .media_tasks
                .heavy_sem
                .acquire()
                .await
                .map_err(|e| AppError::internal(e.to_string()))?;
            let source = resolve_track_source(&state_bg, work_id, &row).await?;
            let _ = tx.send(TaskProgressInfo {
                state: "running".into(),
                percent: 0,
                bit_rate: None,
                error: None,
                updated_at: chrono::Utc::now().timestamp_millis(),
                timemark: None,
            });
            let tx_prog = tx.clone();
            let wf = compute_audio_waveform(&source, move |pct| {
                let _ = tx_prog.send(TaskProgressInfo {
                    state: "running".into(),
                    percent: pct.min(99),
                    bit_rate: None,
                    error: None,
                    updated_at: chrono::Utc::now().timestamp_millis(),
                    timemark: None,
                });
            })
            .await?;
            let encoded = encode_audio_waveform(&wf);
            let cache_dir = state_bg.config.read().await.audio_cache_folder_dir.clone();
            let abs = gen_waveform_path(&cache_dir, work_id, seq);
            if let Some(parent) = abs.parent() {
                tokio::fs::create_dir_all(parent).await?;
            }
            let tmp = abs.with_extension(format!("kwav.{}.tmp", Uuid::new_v4()));
            tokio::fs::write(&tmp, &encoded).await?;
            if let Err(err) = tokio::fs::rename(&tmp, &abs).await {
                let _ = tokio::fs::remove_file(&tmp).await;
                return Err(AppError::Io(err));
            }
            let rel = relative_waveform_path(work_id, seq);
            update_track_waveform(
                &state_bg.db,
                work_id,
                seq,
                &rel,
                WAVEFORM_FORMAT,
                wf.bucket_duration_sec,
            )
            .await?;
            Ok(())
        }
        .await;

        match res {
            Ok(()) => {
                let _ = tx.send(TaskProgressInfo {
                    state: "done".into(),
                    percent: 100,
                    bit_rate: None,
                    error: None,
                    updated_at: chrono::Utc::now().timestamp_millis(),
                    timemark: None,
                });
            }
            Err(err) => {
                let _ = tx.send(TaskProgressInfo {
                    state: "failed".into(),
                    percent: 0,
                    bit_rate: None,
                    error: Some(err.to_string()),
                    updated_at: chrono::Utc::now().timestamp_millis(),
                    timemark: None,
                });
            }
        }
        state_bg
            .media_tasks
            .waveform
            .remove_later(key_bg, Duration::from_secs(60))
            .await;
    });

    Ok((entry, false))
}

pub async fn wait_task_done(entry: &TaskEntry, timeout: Duration) -> Option<TaskProgressInfo> {
    let mut rx = entry.rx.clone();
    let deadline = tokio::time::sleep(timeout);
    tokio::pin!(deadline);
    loop {
        let info = rx.borrow().clone();
        if info.state == "done" || info.state == "failed" {
            return Some(info);
        }
        tokio::select! {
            _ = &mut deadline => return None,
            changed = rx.changed() => {
                if changed.is_err() {
                    return Some(rx.borrow().clone());
                }
            }
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TaskQuery {
    bit_rate: Option<u32>,
    resolution: Option<f64>,
    bucket_duration_sec: Option<f64>,
    wait: Option<String>,
    blocking: Option<String>,
    wait_ms: Option<u64>,
    timeout_ms: Option<u64>,
}

fn parse_wait_flag(v: Option<&str>) -> bool {
    matches!(
        v.map(|s| s.to_lowercase()).as_deref(),
        Some("1" | "true" | "yes" | "on")
    )
}

fn normalize_resolution(q: &TaskQuery) -> f64 {
    let raw = q
        .resolution
        .or(q.bucket_duration_sec)
        .unwrap_or(DEFAULT_WAVEFORM_BUCKET_SEC);
    if !raw.is_finite() || raw <= DEFAULT_WAVEFORM_BUCKET_SEC {
        DEFAULT_WAVEFORM_BUCKET_SEC
    } else if raw > 60.0 {
        60.0
    } else {
        raw
    }
}

fn validate_task_name(task: &str) -> AppResult<&str> {
    match task {
        "transcode" | "loudnorm" | "waveform" => Ok(task),
        other => Err(AppError::not_found(format!("未知任务类型: {other}"))),
    }
}

async fn is_task_ready(
    state: &AppState,
    task: &str,
    work_id: i64,
    seq: i64,
    bit_rate: u32,
    row: &TrackRow,
) -> bool {
    let cache_dir = state.config.read().await.audio_cache_folder_dir.clone();
    match task {
        "transcode" => is_transcode_ready(&cache_dir, work_id, seq, bit_rate, row),
        "loudnorm" => row.lufs.is_some(),
        "waveform" => has_cached_waveform(&cache_dir, row),
        _ => false,
    }
}

fn registry_for<'a>(state: &'a AppState, task: &str) -> &'a Arc<TaskRegistry> {
    match task {
        "transcode" => &state.media_tasks.transcode,
        "loudnorm" => &state.media_tasks.loudnorm,
        _ => &state.media_tasks.waveform,
    }
}

fn key_for(task: &str, work_id: i64, seq: i64, bit_rate: u32) -> String {
    if task == "transcode" {
        transcode_task_key(work_id, seq, bit_rate)
    } else {
        track_task_key(work_id, seq)
    }
}

async fn task_status(
    State(state): State<AppState>,
    AxumPath((task, work_id, seq)): AxumPath<(String, i64, i64)>,
    Query(q): Query<TaskQuery>,
) -> AppResult<Json<Value>> {
    validate_task_name(&task)?;
    let bit_rate = q.bit_rate.unwrap_or(128);
    let row = get_track_row(&state.db, work_id, seq)
        .await?
        .ok_or_else(|| AppError::not_found(format!("找不到 track: {work_id}/{seq}")))?;

    let ready = is_task_ready(&state, &task, work_id, seq, bit_rate, &row).await;
    let reg = registry_for(&state, &task);
    let key = key_for(&task, work_id, seq, bit_rate);
    let active = reg.get_active(&key).await;
    let latest = reg.get(&key).await;

    let derived = if let Some(ref a) = active {
        a.rx.borrow().state.clone()
    } else if ready {
        "done".to_string()
    } else if latest
        .as_ref()
        .is_some_and(|t| t.rx.borrow().state == "failed")
    {
        "failed".to_string()
    } else {
        "absent".to_string()
    };

    let progress = active.as_ref().map(|a| a.rx.borrow().clone());
    let mut obj = serde_json::Map::new();
    obj.insert("task".into(), json!(task));
    obj.insert("workId".into(), json!(work_id));
    obj.insert("seq".into(), json!(seq));
    if task == "transcode" {
        obj.insert("bitRate".into(), json!(bit_rate));
    }
    obj.insert("ready".into(), json!(ready));
    obj.insert("active".into(), json!(active.is_some()));
    obj.insert("state".into(), json!(derived));
    obj.insert("progress".into(), json!(progress));
    Ok(Json(Value::Object(obj)))
}

async fn task_start(
    State(state): State<AppState>,
    AxumPath((task, work_id, seq)): AxumPath<(String, i64, i64)>,
    Query(q): Query<TaskQuery>,
) -> AppResult<Json<Value>> {
    validate_task_name(&task)?;
    let bit_rate = q.bit_rate.unwrap_or(128);
    let row = get_track_row(&state.db, work_id, seq)
        .await?
        .ok_or_else(|| AppError::not_found(format!("找不到 track: {work_id}/{seq}")))?;

    let ready = is_task_ready(&state, &task, work_id, seq, bit_rate, &row).await;
    let notify_url = if task == "transcode" {
        format!("/api/media/task/{task}/stream_notify/{work_id}/{seq}?bitRate={bit_rate}")
    } else {
        format!("/api/media/task/{task}/stream_notify/{work_id}/{seq}")
    };

    if ready {
        let mut obj = serde_json::Map::new();
        obj.insert("status".into(), json!("ready"));
        obj.insert("task".into(), json!(task));
        obj.insert("workId".into(), json!(work_id));
        obj.insert("seq".into(), json!(seq));
        if task == "transcode" {
            obj.insert("bitRate".into(), json!(bit_rate));
        }
        obj.insert("ready".into(), json!(true));
        obj.insert("active".into(), json!(false));
        obj.insert("started".into(), json!(false));
        obj.insert("alreadyRunning".into(), json!(false));
        obj.insert("state".into(), json!("done"));
        obj.insert("progress".into(), Value::Null);
        obj.insert("notifyUrl".into(), json!(notify_url));
        return Ok(Json(Value::Object(obj)));
    }

    let (entry, already_running) = match task.as_str() {
        "transcode" => start_transcode_task(state.clone(), work_id, seq, bit_rate).await?,
        "loudnorm" => start_loudnorm_task(state.clone(), work_id, seq, row).await?,
        _ => start_waveform_task(state.clone(), work_id, seq, row).await?,
    };
    let info = entry.rx.borrow().clone();
    let mut obj = serde_json::Map::new();
    obj.insert("status".into(), json!("started"));
    obj.insert("task".into(), json!(task));
    obj.insert("workId".into(), json!(work_id));
    obj.insert("seq".into(), json!(seq));
    if task == "transcode" {
        obj.insert("bitRate".into(), json!(bit_rate));
    }
    obj.insert("ready".into(), json!(false));
    obj.insert("active".into(), json!(true));
    obj.insert("started".into(), json!(!already_running));
    obj.insert("alreadyRunning".into(), json!(already_running));
    obj.insert("state".into(), json!(info.state));
    obj.insert("progress".into(), json!(info));
    obj.insert("notifyUrl".into(), json!(notify_url));
    Ok(Json(Value::Object(obj)))
}

async fn task_stream_notify(
    State(state): State<AppState>,
    AxumPath((task, work_id, seq)): AxumPath<(String, i64, i64)>,
    Query(q): Query<TaskQuery>,
) -> AppResult<Sse<impl Stream<Item = Result<Event, Infallible>>>> {
    validate_task_name(&task)?;
    let bit_rate = q.bit_rate.unwrap_or(128);
    let row = get_track_row(&state.db, work_id, seq)
        .await?
        .ok_or_else(|| AppError::not_found(format!("找不到 track: {work_id}/{seq}")))?;

    let reg = registry_for(&state, &task);
    let key = key_for(&task, work_id, seq, bit_rate);
    let existing = reg.get(&key).await;
    let ready = is_task_ready(&state, &task, work_id, seq, bit_rate, &row).await;

    let stream = async_stream::stream! {
        let Some(entry) = existing else {
            let idle = if ready {
                json!({ "state": "done", "percent": 100, "updatedAt": chrono::Utc::now().timestamp_millis() })
            } else {
                json!({ "state": "idle", "percent": 0, "updatedAt": chrono::Utc::now().timestamp_millis() })
            };
            yield Ok(Event::default().data(idle.to_string()));
            return;
        };

        let mut rx = entry.rx.clone();
        loop {
            let info = rx.borrow().clone();
            let done = info.state == "done" || info.state == "failed";
            let payload = serde_json::to_string(&info).unwrap_or_else(|_| "{}".to_string());
            yield Ok(Event::default().data(payload));
            if done {
                break;
            }
            if rx.changed().await.is_err() {
                break;
            }
        }
    };

    Ok(Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("keep-alive"),
    ))
}

async fn task_result(
    State(state): State<AppState>,
    AxumPath((task, work_id, seq)): AxumPath<(String, i64, i64)>,
    Query(q): Query<TaskQuery>,
    req: Request,
) -> AppResult<Response> {
    validate_task_name(&task)?;
    let bit_rate = q.bit_rate.unwrap_or(128);
    let mut row = get_track_row(&state.db, work_id, seq)
        .await?
        .ok_or_else(|| AppError::not_found(format!("找不到 track: {work_id}/{seq}")))?;

    let mut ready = is_task_ready(&state, &task, work_id, seq, bit_rate, &row).await;
    if !ready {
        let reg = registry_for(&state, &task);
        let key = key_for(&task, work_id, seq, bit_rate);
        if let Some(active) = reg.get_active(&key).await {
            let wants_wait =
                parse_wait_flag(q.wait.as_deref()) || parse_wait_flag(q.blocking.as_deref());
            if wants_wait {
                let wait_ms = q
                    .wait_ms
                    .or(q.timeout_ms)
                    .unwrap_or(RESULT_WAIT_DEFAULT_MS)
                    .clamp(100, RESULT_WAIT_MAX_MS);
                match wait_task_done(&active, Duration::from_millis(wait_ms)).await {
                    Some(info) => {
                        if info.state == "failed" {
                            return Err(AppError::internal(
                                info.error.unwrap_or_else(|| "任务执行失败".into()),
                            ));
                        }
                        if let Some(fresh) = get_track_row(&state.db, work_id, seq).await? {
                            row = fresh;
                        }
                        ready = is_task_ready(&state, &task, work_id, seq, bit_rate, &row).await;
                    }
                    None => {
                        let mut res = (
                            StatusCode::SERVICE_UNAVAILABLE,
                            Json(json!({ "error": "等待任务完成超时" })),
                        )
                            .into_response();
                        res.headers_mut()
                            .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
                        return Ok(res);
                    }
                }
            } else {
                let info = active.rx.borrow().clone();
                let notify_url = if task == "transcode" {
                    format!(
                        "/api/media/task/{task}/stream_notify/{work_id}/{seq}?bitRate={bit_rate}"
                    )
                } else {
                    format!("/api/media/task/{task}/stream_notify/{work_id}/{seq}")
                };
                let mut res = (
                    StatusCode::ACCEPTED,
                    Json(json!({
                        "status": "not_ready",
                        "task": task,
                        "workId": work_id,
                        "seq": seq,
                        "state": info.state,
                        "progress": info,
                        "notifyUrl": notify_url,
                    })),
                )
                    .into_response();
                res.headers_mut()
                    .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
                return Ok(res);
            }
        }
    }

    if !ready {
        return Err(AppError::not_found(format!("尚无 {task} 产物")));
    }

    match task.as_str() {
        "transcode" => {
            let cache_dir = state.config.read().await.audio_cache_folder_dir.clone();
            let path = gen_transcode_output_path(&cache_dir, work_id, seq, bit_rate);
            serve_local_file(path, req, Some("audio/mp4"), None).await
        }
        "loudnorm" => {
            let lufs = row.lufs.unwrap_or(0.0);
            Ok(Json(json!({
                "loudnorm": empty_loudnorm_with_i(lufs),
                "peakLevels": [],
            }))
            .into_response())
        }
        _ => {
            let Some((raw_bytes, wf)) = read_cached_waveform(&state, work_id, seq).await? else {
                return Err(AppError::not_found("波形结果不存在"));
            };
            let resolution = normalize_resolution(&q);
            let body = if resolution > wf.bucket_duration_sec {
                encode_audio_waveform(&merge_audio_waveform(&wf, resolution))
            } else {
                raw_bytes
            };
            Ok((
                StatusCode::OK,
                [(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("application/octet-stream"),
                )],
                body,
            )
                .into_response())
        }
    }
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/task/{task}/status/{id}/{seq}", get(task_status))
        .route("/task/{task}/start/{id}/{seq}", post(task_start))
        .route(
            "/task/{task}/stream_notify/{id}/{seq}",
            get(task_stream_notify),
        )
        .route("/task/{task}/result/{id}/{seq}", get(task_result))
}
