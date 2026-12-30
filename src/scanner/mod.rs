pub mod work_queue;

use crate::db::works::{
    fill_new_custom_meta_info, insert_work_metadata, remove_work, update_work_metadata, IdName,
    UpdateWorkOptions, WorkMetadataInput,
};
use crate::error::{AppError, AppResult};
use crate::fs::audio_cache::work_cache_dir;
use crate::fs::provider::join_posix;
use crate::fs::tracks::{
    delete_cover_images_from_disk, get_folder_list, get_lost_cover_types, is_contain_lyric,
    ScanFolder,
};
use crate::id_converter::{
    code_to_id_number, find_work_code_span, get_id_type_number, id_number_to_code, is_custom_code,
    match_work_code, try_normalize_code,
};
use crate::scraper::dlsite::default_nva;
use crate::scraper::{
    download_cover_images, download_cover_images_with_prefetched, scrape_work_with_fallback_cancel,
    CoverDownloadResult,
};
use crate::state::AppState;
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::Row;
use std::collections::{HashMap, HashSet, VecDeque};
use tokio::sync::{broadcast, Mutex};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const MAX_MAIN_LOGS: usize = 300;
const MAX_RESULTS: usize = 300;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanStartRequest {
    /// "scan" | "update" | "cover" | "cleanup" | "work_files"
    #[serde(default = "default_action")]
    pub action: String,
    /// 兼容外部脚本传单个媒体库名 `rootFolder`
    #[serde(default)]
    pub root_folder: Option<String>,
    #[serde(default)]
    pub root_folders: Option<Vec<String>>,
    #[serde(default)]
    pub include_orphan_works: Option<bool>,
    #[serde(default)]
    pub all_root_folders: Option<bool>,
    /// 可选：指定单个番号快速扫描
    #[serde(default)]
    pub work_code: Option<String>,
    /// 可选：指定媒体库内相对路径快速扫描
    #[serde(default)]
    pub path: Option<String>,
}

impl ScanStartRequest {
    pub fn effective_root_folders(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(single) = self
            .root_folder
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            out.push(single.to_string());
        }
        if let Some(list) = &self.root_folders {
            for item in list {
                let t = item.trim();
                if !t.is_empty() && !out.iter().any(|x| x == t) {
                    out.push(t.to_string());
                }
            }
        }
        out
    }
}

fn validate_scan_path(raw: Option<&str>) -> AppResult<Option<String>> {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if raw.contains('\0') {
        return Err(AppError::bad_request("path 包含非法空字符"));
    }
    let clean = raw.replace('\\', "/");
    if clean.starts_with('/')
        || (clean.len() >= 2
            && clean.as_bytes()[0].is_ascii_alphabetic()
            && clean.as_bytes()[1] == b':')
    {
        return Err(AppError::bad_request(
            "path 必须是相对媒体库根目录的路径，不能为绝对路径",
        ));
    }
    if clean.split('/').any(|seg| seg == "..") {
        return Err(AppError::bad_request("path 不允许包含上级目录跳转 (..)"));
    }
    let norm = clean.trim_matches('/').to_string();
    if norm.is_empty() {
        return Ok(None);
    }
    Ok(Some(norm))
}

fn validate_scan_work_code(raw: Option<&str>) -> AppResult<Option<(String, i64)>> {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let norm = try_normalize_code(raw)
        .ok_or_else(|| AppError::bad_request(format!("无效的作品番号 workCode: {raw}")))?;
    let wid = code_to_id_number(&norm)
        .ok_or_else(|| AppError::bad_request(format!("不支持的作品番号类型 workCode: {raw}")))?;
    Ok(Some((norm, wid)))
}

fn dir_matches_path_filter(dir: &str, path_filter: &str) -> bool {
    let norm_dir = dir.replace('\\', "/").trim_matches('/').to_string();
    norm_dir == path_filter || norm_dir.starts_with(&format!("{path_filter}/"))
}

fn default_action() -> String {
    "scan".to_string()
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct ScanStats {
    pub total: usize,
    pub added: usize,
    pub updated: usize,
    pub skipped: usize,
    pub failed: usize,
    pub removed: usize,
    pub kept: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScanLogEntry {
    pub level: String,
    pub message: String,
    pub timestamp: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScanResultEntry {
    pub code: String,
    pub result: String,
    pub count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct ActiveScanTask {
    pub code: String,
    pub logs: Vec<ScanLogEntry>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanStartResult {
    pub started: bool,
    /// 当前已有任务在跑时，记录为「当前完成后再执行一次」
    pub queued: bool,
    pub job_id: Option<String>,
    pub message: String,
}

fn coalesce_pending_request(
    existing: Option<ScanStartRequest>,
    mut incoming: ScanStartRequest,
) -> ScanStartRequest {
    incoming.action = incoming.action.trim().to_lowercase();
    let Some(prev) = existing else {
        return incoming;
    };

    if prev.action == "scan" && incoming.action == "scan" {
        let prev_roots = prev.effective_root_folders();
        let next_roots = incoming.effective_root_folders();
        let all_roots = prev.all_root_folders == Some(true)
            || incoming.all_root_folders == Some(true)
            || prev_roots.is_empty()
            || next_roots.is_empty();

        let (root_folders, all_root_folders) = if all_roots {
            (None, Some(true))
        } else {
            let mut merged = prev_roots;
            for r in next_roots {
                if !merged.iter().any(|x| x == &r) {
                    merged.push(r);
                }
            }
            (Some(merged), Some(false))
        };

        let norm_code = |c: Option<&str>| {
            c.map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| try_normalize_code(s).unwrap_or_else(|| s.to_ascii_uppercase()))
        };
        let norm_path = |p: Option<&str>| {
            p.map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.replace('\\', "/").trim_matches('/').to_string())
                .filter(|s| !s.is_empty())
        };

        let pc = norm_code(prev.work_code.as_deref());
        let nc = norm_code(incoming.work_code.as_deref());
        let pp = norm_path(prev.path.as_deref());
        let np = norm_path(incoming.path.as_deref());

        // 若两次单作触发目标完全一致则保持精准过滤；若不同或包含全量触发，则合并为对应媒体库的一次增量扫描避免漏扫
        let (work_code, path) = if pc == nc && pp == np {
            (nc, np)
        } else {
            (None, None)
        };

        return ScanStartRequest {
            action: "scan".to_string(),
            root_folder: None,
            root_folders,
            include_orphan_works: None,
            all_root_folders,
            work_code,
            path,
        };
    }

    // 非 scan 动作不做静默放宽，保留最新一次请求
    incoming
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanStatusSnapshot {
    pub running: bool,
    pub pending_rescan: bool,
    pub action: Option<String>,
    pub job_id: Option<String>,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
    pub summary: Option<String>,
    pub stats: ScanStats,
    pub active_tasks: Vec<ActiveScanTask>,
    pub results: Vec<ScanResultEntry>,
    pub main_logs: Vec<ScanLogEntry>,
}

#[derive(Default)]
struct ScanInner {
    running: bool,
    /// 运行期间再次收到触发时记录一次待补扫请求（不建队列，多次触发合并为一次）
    pending_next: Option<ScanStartRequest>,
    action: Option<String>,
    job_id: Option<String>,
    started_at: Option<i64>,
    finished_at: Option<i64>,
    summary: Option<String>,
    stats: ScanStats,
    active_tasks: HashMap<String, Vec<ScanLogEntry>>,
    results: VecDeque<ScanResultEntry>,
    main_logs: VecDeque<ScanLogEntry>,
    cancel_token: Option<CancellationToken>,
}

pub struct ScanManager {
    inner: Mutex<ScanInner>,
    /// 串行化自定义 CC 作品 ID 分配、目录改名与入库，防止并发分配重复番号
    cc_alloc_lock: Mutex<()>,
    events: broadcast::Sender<Value>,
}

impl Default for ScanManager {
    fn default() -> Self {
        Self::new()
    }
}

impl ScanManager {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(256);
        Self {
            inner: Mutex::new(ScanInner::default()),
            cc_alloc_lock: Mutex::new(()),
            events: tx,
        }
    }

    pub async fn is_running(&self) -> bool {
        self.inner.lock().await.running
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Value> {
        self.events.subscribe()
    }

    pub async fn status_snapshot(&self) -> ScanStatusSnapshot {
        let g = self.inner.lock().await;
        ScanStatusSnapshot {
            running: g.running,
            pending_rescan: g.pending_next.is_some(),
            action: g.action.clone(),
            job_id: g.job_id.clone(),
            started_at: g.started_at,
            finished_at: g.finished_at,
            summary: g.summary.clone(),
            stats: g.stats.clone(),
            active_tasks: g
                .active_tasks
                .iter()
                .map(|(code, logs)| ActiveScanTask {
                    code: code.clone(),
                    logs: logs.clone(),
                })
                .collect(),
            results: g.results.iter().cloned().collect(),
            main_logs: g.main_logs.iter().cloned().collect(),
        }
    }

    async fn log_main(&self, level: &str, message: impl Into<String>) {
        let message = message.into();
        let ts = chrono::Utc::now().timestamp_millis();
        tracing::info!("[Scan:{level}] {message}");
        let entry = ScanLogEntry {
            level: level.to_string(),
            message: message.clone(),
            timestamp: ts,
        };
        {
            let mut g = self.inner.lock().await;
            g.main_logs.push_back(entry);
            while g.main_logs.len() > MAX_MAIN_LOGS {
                g.main_logs.pop_front();
            }
        }
        let _ = self.events.send(json!({
            "type": "log",
            "level": level,
            "message": message,
            "timestamp": ts,
        }));
    }

    async fn log_task(&self, code: &str, level: &str, message: impl Into<String>) {
        let message = message.into();
        let ts = chrono::Utc::now().timestamp_millis();
        {
            let mut g = self.inner.lock().await;
            let list = g.active_tasks.entry(code.to_string()).or_default();
            list.push(ScanLogEntry {
                level: level.to_string(),
                message: message.clone(),
                timestamp: ts,
            });
            if list.len() > 100 {
                list.remove(0);
            }
        }
        let _ = self.events.send(json!({
            "type": "task",
            "code": code,
            "level": level,
            "message": message,
            "timestamp": ts,
        }));
    }

    async fn finish_task(&self, code: &str, result: &str, count: usize, record_result: bool) {
        {
            let mut g = self.inner.lock().await;
            g.active_tasks.remove(code);
            if record_result {
                g.results.push_back(ScanResultEntry {
                    code: code.to_string(),
                    result: result.to_string(),
                    count,
                });
                while g.results.len() > MAX_RESULTS {
                    g.results.pop_front();
                }
            }
        }
        let _ = self.events.send(json!({
            "type": "task_done",
            "code": code,
            "result": result,
            "count": count,
        }));
    }

    pub async fn stop(&self) -> (bool, String) {
        let mut g = self.inner.lock().await;
        let had_pending = g.pending_next.take().is_some();
        if !g.running {
            return (
                had_pending,
                if had_pending {
                    "已取消待执行的补扫标记.".to_string()
                } else {
                    "当前没有正在运行的扫描任务.".to_string()
                },
            );
        }
        if let Some(token) = g.cancel_token.take() {
            token.cancel();
        }
        drop(g);
        self.log_main("warn", "收到停止请求，正在终止当前扫描任务...")
            .await;
        (true, "已发送停止扫描信号.".to_string())
    }

    pub async fn start_job(
        &self,
        state: AppState,
        mut req: ScanStartRequest,
    ) -> AppResult<ScanStartResult> {
        let action = req.action.trim().to_lowercase();
        req.action = action.clone();
        let effective_roots = req.effective_root_folders();
        let validated_path = validate_scan_path(req.path.as_deref())?;
        let validated_code = validate_scan_work_code(req.work_code.as_deref())?;

        if !matches!(
            action.as_str(),
            "scan" | "update" | "cover" | "cleanup" | "work_files"
        ) {
            return Err(AppError::bad_request(format!(
                "不支持的扫描动作: {action}（可选: scan / update / cover / cleanup / work_files）"
            )));
        }

        // 防止显式 allRootFolders=false 且未指定任何范围时静默扩大为全库扫描/清理（对 work_files 同样生效）
        if req.all_root_folders == Some(false)
            && effective_roots.is_empty()
            && validated_code.is_none()
            && validated_path.is_none()
            && !(action == "cleanup" && req.include_orphan_works == Some(true))
        {
            return Err(AppError::bad_request(
                "未指定扫描范围：请提供 rootFolders / rootFolder / workCode / path，或设置 allRootFolders=true",
            ));
        }

        if action == "work_files" {
            let (started, _total, msg) = state
                .work_queue
                .enqueue_scoped_works(
                    &state,
                    &effective_roots,
                    validated_code.map(|(_, id)| id),
                    validated_path.as_deref(),
                )
                .await?;
            return Ok(ScanStartResult {
                started,
                queued: false,
                job_id: None,
                message: msg,
            });
        }

        let token = CancellationToken::new();
        let job_id = Uuid::new_v4().to_string();
        {
            let mut g = self.inner.lock().await;
            if g.running {
                let merged = coalesce_pending_request(g.pending_next.take(), req);
                g.pending_next = Some(merged);
                let running_job_id = g.job_id.clone();
                let running_action = g.action.clone().unwrap_or_default();
                drop(g);
                self.log_main(
                    "info",
                    format!(
                        "当前已有 {running_action} 任务运行中，已标记在完成后自动再执行一次 {action}"
                    ),
                )
                .await;
                return Ok(ScanStartResult {
                    started: false,
                    queued: true,
                    job_id: running_job_id,
                    message: format!(
                        "已有扫描任务正在运行，已记录并在完成后自动再次执行 ({action})"
                    ),
                });
            }
            g.running = true;
            g.pending_next = None;
            g.action = Some(action.clone());
            g.job_id = Some(job_id.clone());
            g.started_at = Some(chrono::Utc::now().timestamp_millis());
            g.finished_at = None;
            g.summary = None;
            g.stats = ScanStats::default();
            g.active_tasks.clear();
            g.results.clear();
            g.main_logs.clear();
            g.cancel_token = Some(token.clone());
        }

        let scanner = state.scanner.clone();
        let state_bg = state.clone();
        let action_bg = action.clone();
        tokio::spawn(async move {
            let mut cur_req = req;
            let mut cur_action = action_bg;
            let mut cur_token = token;

            loop {
                // 在独立子任务中执行实际扫描，即使内部发生 panic 也能由外层捕获并可靠复位 running=false
                let scanner_inner = scanner.clone();
                let state_inner = state_bg.clone();
                let action_inner = cur_action.clone();
                let req_inner = cur_req;
                let token_inner = cur_token.clone();
                let join_res = tokio::spawn(async move {
                    match action_inner.as_str() {
                        "scan" => {
                            scanner_inner
                                .run_scan(&state_inner, &req_inner, &token_inner)
                                .await
                        }
                        "update" => {
                            scanner_inner
                                .run_update(&state_inner, &req_inner, &token_inner)
                                .await
                        }
                        "cover" => {
                            scanner_inner
                                .run_cover_scan(&state_inner, &req_inner, &token_inner)
                                .await
                        }
                        "cleanup" => {
                            scanner_inner
                                .run_cleanup(&state_inner, &req_inner, &token_inner)
                                .await
                        }
                        _ => Ok("完成".to_string()),
                    }
                })
                .await;

                let (summary, is_err) = match join_res {
                    Ok(Ok(msg)) => (msg, false),
                    Ok(Err(err)) => (format!("扫描异常终止: {err}"), true),
                    Err(join_err) => (format!("扫描任务内部异常退出: {join_err}"), true),
                };
                let was_cancelled = cur_token.is_cancelled();

                let (stats, next_run) = {
                    let mut g = scanner.inner.lock().await;
                    let completed_stats = g.stats.clone();
                    if !was_cancelled {
                        if let Some(next_req) = g.pending_next.take() {
                            let next_action = next_req.action.trim().to_lowercase();
                            let next_job_id = Uuid::new_v4().to_string();
                            let next_token = CancellationToken::new();
                            g.action = Some(next_action.clone());
                            g.job_id = Some(next_job_id);
                            g.started_at = Some(chrono::Utc::now().timestamp_millis());
                            g.finished_at = None;
                            g.summary = Some(summary.clone());
                            g.stats = ScanStats::default();
                            g.active_tasks.clear();
                            g.results.clear();
                            g.cancel_token = Some(next_token.clone());
                            (completed_stats, Some((next_req, next_action, next_token)))
                        } else {
                            g.running = false;
                            g.finished_at = Some(chrono::Utc::now().timestamp_millis());
                            g.summary = Some(summary.clone());
                            g.cancel_token = None;
                            g.active_tasks.clear();
                            g.active_tasks.shrink_to_fit();
                            g.results.shrink_to_fit();
                            g.main_logs.shrink_to_fit();
                            (completed_stats, None)
                        }
                    } else {
                        g.pending_next = None;
                        g.running = false;
                        g.finished_at = Some(chrono::Utc::now().timestamp_millis());
                        g.summary = Some(summary.clone());
                        g.cancel_token = None;
                        g.active_tasks.clear();
                        g.active_tasks.shrink_to_fit();
                        g.results.shrink_to_fit();
                        g.main_logs.shrink_to_fit();
                        (completed_stats, None)
                    }
                };

                if let Some((next_req, next_action, next_token)) = next_run {
                    if is_err {
                        scanner.log_main("error", &summary).await;
                    } else {
                        scanner.log_main("info", &summary).await;
                    }
                    scanner
                        .log_main(
                            "info",
                            format!("检测到运行期间收到新的触发请求，自动开始下一轮 {next_action} 任务..."),
                        )
                        .await;
                    cur_req = next_req;
                    cur_action = next_action;
                    cur_token = next_token;
                    continue;
                }

                if is_err {
                    scanner.log_main("error", &summary).await;
                    let _ = scanner.events.send(json!({
                        "type": "error",
                        "message": summary,
                    }));
                } else {
                    scanner.log_main("info", &summary).await;
                    let _ = scanner.events.send(json!({
                        "type": "finished",
                        "action": cur_action,
                        "message": summary,
                        "stats": stats,
                    }));
                }
                crate::scraper::dlsite::clear_http_client_cache();
                crate::memory::reclaim_idle_resources_if_idle(&state_bg).await;
                break;
            }
        });

        Ok(ScanStartResult {
            started: true,
            queued: false,
            job_id: Some(job_id),
            message: format!("已启动 {action} 任务"),
        })
    }

    async fn run_scan(
        &self,
        state: &AppState,
        req: &ScanStartRequest,
        token: &CancellationToken,
    ) -> AppResult<String> {
        let cfg = state.config_snapshot().await;
        tokio::fs::create_dir_all(&cfg.cover_folder_dir).await?;

        let selected_roots = req.effective_root_folders();
        let path_filter = validate_scan_path(req.path.as_deref())?;
        let work_code_filter = validate_scan_work_code(req.work_code.as_deref())?;

        let all_providers = state.providers.list().await;
        let providers: Vec<_> = if selected_roots.is_empty() {
            all_providers
        } else {
            all_providers
                .into_iter()
                .filter(|p| selected_roots.iter().any(|s| s == p.name()))
                .collect()
        };

        let scope_desc = if selected_roots.is_empty() {
            "全部媒体库".to_string()
        } else {
            selected_roots.join("、")
        };
        self.log_main("info", format!("开始扫描，范围：{scope_desc}"))
            .await;

        let mut folders: Vec<ScanFolder> = Vec::new();

        // 支持外部 HTTP API 传入具体 `path` 快速单作品扫描（已校验不越界）
        if let Some(ref norm_path) = path_filter {
            for provider in &providers {
                if token.is_cancelled() {
                    return Ok("扫描已取消".to_string());
                }
                if let Ok(Some(st)) = provider.stat(norm_path).await {
                    if st.is_dir {
                        let folder_name = norm_path.rsplit('/').next().unwrap_or(norm_path);
                        if let Some(raw_code) = match_work_code(folder_name) {
                            if let Some(code) = try_normalize_code(&raw_code) {
                                folders.push(ScanFolder {
                                    provider: provider.clone(),
                                    relative_path: norm_path.clone(),
                                    root_folder_name: provider.name().to_string(),
                                    code,
                                });
                                continue;
                            }
                        }
                        // 如果传入的是父目录，递归列出其下作品文件夹
                        if let Ok(sub) =
                            get_folder_list(provider.clone(), cfg.scanner_max_recursion_depth).await
                        {
                            for f in sub {
                                if dir_matches_path_filter(&f.relative_path, norm_path) {
                                    folders.push(f);
                                }
                            }
                        }
                    }
                }
            }
        } else {
            for provider in &providers {
                if token.is_cancelled() {
                    return Ok("扫描已取消".to_string());
                }
                match get_folder_list(provider.clone(), cfg.scanner_max_recursion_depth).await {
                    Ok(mut list) => folders.append(&mut list),
                    Err(err) => {
                        self.log_main(
                            "warn",
                            format!("扫描媒体库 \"{}\" 失败，跳过: {err}", provider.name()),
                        )
                        .await;
                    }
                }
            }
        }

        // 若指定了 workCode，则只过滤匹配的番号
        if let Some((ref target_code, _)) = work_code_filter {
            folders.retain(|f| f.code.eq_ignore_ascii_case(target_code));
        }

        self.log_main("info", format!("共找到 {} 个音声文件夹.", folders.len()))
            .await;

        // 分离 CC 自定义作品与常规 DLsite 番号作品，并去重
        let mut custom_folders = Vec::new();
        let mut unique_dlsite = Vec::new();
        let mut seen_codes: HashSet<String> = HashSet::new();
        let mut dup_count = 0usize;

        for folder in folders {
            if is_custom_code(&folder.code) {
                custom_folders.push(folder);
            } else if seen_codes.insert(folder.code.clone()) {
                unique_dlsite.push(folder);
            } else {
                dup_count += 1;
                self.log_main(
                    "warn",
                    format!(
                        "[{}] 发现重复文件夹，跳过: [{}] {}",
                        folder.code, folder.root_folder_name, folder.relative_path
                    ),
                )
                .await;
            }
        }

        let existing_rows: Vec<(i64, String, String)> =
            sqlx::query_as("SELECT id, root_folder, dir FROM t_work")
                .fetch_all(&state.db)
                .await?;
        let existing_works: HashMap<i64, (String, String)> = existing_rows
            .into_iter()
            .map(|(id, rf, dir)| (id, (rf, dir)))
            .collect();

        // 一次批量比对，已入库且目录未移动的常规作品直接 O(1) 跳过，避免增量扫描时对数千旧作品逐条查库
        let mut work_list: Vec<ScanFolder> = Vec::new();
        let mut unchanged_skipped = 0usize;
        for folder in unique_dlsite.into_iter().chain(custom_folders) {
            if !is_custom_code(&folder.code) {
                if let Some(wid) = code_to_id_number(&folder.code) {
                    if let Some((old_root, old_dir)) = existing_works.get(&wid) {
                        if old_root == &folder.root_folder_name && old_dir == &folder.relative_path
                        {
                            unchanged_skipped += 1;
                            continue;
                        }
                    }
                }
            }
            work_list.push(folder);
        }
        drop(existing_works);

        {
            let mut g = self.inner.lock().await;
            g.stats.total = work_list.len() + dup_count + unchanged_skipped;
            g.stats.skipped += dup_count + unchanged_skipped;
        }

        let concurrency = cfg.max_parallelism.max(1);
        futures::stream::iter(work_list)
            .for_each_concurrent(concurrency, |folder| {
                let cfg = cfg.clone();
                async move {
                    if token.is_cancelled() {
                        return;
                    }
                    self.process_one_folder(state, &cfg, folder, token).await;
                }
            })
            .await;

        let stats = self.inner.lock().await.stats.clone();
        Ok(format!(
            "扫描完成: 更新 {}, 新增 {}, 跳过 {}, 失败 {}.",
            stats.updated, stats.added, stats.skipped, stats.failed
        ))
    }

    async fn maybe_update_moved_work(
        &self,
        state: &AppState,
        work_id: i64,
        code: &str,
        new_root: &str,
        new_dir: &str,
    ) -> bool {
        let existing_loc: Option<(String, String)> =
            sqlx::query_as("SELECT root_folder, dir FROM t_work WHERE id = ?")
                .bind(work_id)
                .fetch_optional(&state.db)
                .await
                .ok()
                .flatten();

        let Some((old_root, old_dir)) = existing_loc else {
            return false;
        };
        if old_root == new_root && old_dir == new_dir {
            return false;
        }

        // 仅当原路径确实已不存在时才迁移路径（防止误把重复目录覆盖掉原目录）
        let old_gone = match state.providers.resolve_work(&old_root, &old_dir).await {
            Ok(old_loc) => matches!(
                old_loc.provider.exists(&old_loc.work_rel_path).await,
                Ok(false)
            ),
            Err(_) => false,
        };
        if !old_gone {
            return false;
        }

        if let Err(err) = sqlx::query(
            "UPDATE t_work SET root_folder = ?, dir = ?, updated_at = CURRENT_TIMESTAMP WHERE id = ?",
        )
        .bind(new_root)
        .bind(new_dir)
        .bind(work_id)
        .execute(&state.db)
        .await
        {
            self.log_task(code, "error", format!("更新移动后作品路径失败: {err}"))
                .await;
            return false;
        }

        self.log_task(
            code,
            "info",
            format!(
                "检测到作品目录移动，已更新路径: [{old_root}] {old_dir} -> [{new_root}] {new_dir}"
            ),
        )
        .await;
        state
            .work_queue
            .enqueue(&[work_id], true, "move-update")
            .await;
        let count = {
            let mut g = self.inner.lock().await;
            g.stats.updated += 1;
            g.stats.updated
        };
        self.finish_task(code, "updated", count, true).await;
        true
    }

    async fn process_one_folder(
        &self,
        state: &AppState,
        cfg: &crate::config::Config,
        mut folder: ScanFolder,
        token: &CancellationToken,
    ) {
        if token.is_cancelled() {
            return;
        }
        let loc = folder.to_location();
        let Some(work_id) = code_to_id_number(&folder.code) else {
            return;
        };

        if is_custom_code(&folder.code) {
            // 串行化自定义 CC 作品 ID 分配 + 重命名 + 入库，避免高并发下分配重复番号
            let _cc_guard = self.cc_alloc_lock.lock().await;
            if token.is_cancelled() {
                return;
            }
            let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM t_work WHERE id = ?")
                .bind(work_id)
                .fetch_one(&state.db)
                .await
                .unwrap_or(0);
            if exists > 0 {
                if !self
                    .maybe_update_moved_work(
                        state,
                        work_id,
                        &folder.code,
                        &folder.root_folder_name,
                        &folder.relative_path,
                    )
                    .await
                {
                    let mut g = self.inner.lock().await;
                    g.stats.skipped += 1;
                }
                return;
            }
            let has_lyric = is_contain_lyric(&loc).await.unwrap_or(false);
            let folder_base = loc
                .work_rel_path
                .rsplit('/')
                .next()
                .unwrap_or(&loc.work_rel_path)
                .to_string();
            let mut meta = WorkMetadataInput {
                id: work_id,
                root_folder_name: loc.root_folder_name.clone(),
                dir: loc.work_rel_path.clone(),
                title: folder_base.clone(),
                circle: IdName {
                    id: 0,
                    name: "自定义".to_string(),
                },
                nsfw: false,
                release: chrono::Utc::now().format("%Y-%m-%d").to_string(),
                dl_count: 0,
                price: 0,
                review_count: 0,
                rate_count: 0,
                rate_average_2dp: 0.0,
                rate_count_detail: json!([]),
                rank: None,
                lyric_status: if has_lyric {
                    "local".into()
                } else {
                    String::new()
                },
                original_work_id: work_id,
                tags: Vec::new(),
                vas: vec![default_nva()],
                illustrators: Vec::new(),
                translation_lang: None,
            };

            if let Err(err) = fill_new_custom_meta_info(&state.db, &mut meta).await {
                self.log_task(
                    &folder.code,
                    "error",
                    format!("分配自定义作品 ID 失败: {err}"),
                )
                .await;
                let count = {
                    let mut g = self.inner.lock().await;
                    g.stats.failed += 1;
                    g.stats.failed
                };
                self.finish_task(&folder.code, "failed", count, true).await;
                return;
            }

            let new_code = id_number_to_code(meta.id);
            folder.code = new_code.clone();
            let parent_dir = loc
                .work_rel_path
                .rsplit_once('/')
                .map(|(p, _)| p)
                .unwrap_or("");
            let new_base = if folder_base
                .get(..2)
                .is_some_and(|p| p.eq_ignore_ascii_case("cc"))
            {
                find_work_code_span(&folder_base)
                    .map(|(start, end)| {
                        format!("{}{new_code}{}", &folder_base[..start], &folder_base[end..])
                    })
                    .unwrap_or_else(|| format!("{new_code} {folder_base}"))
            } else {
                format!("{new_code} {folder_base}")
            };
            let new_rel = join_posix(parent_dir, &new_base);
            let orig_rel = loc.work_rel_path.clone();
            let renamed = new_rel != orig_rel;

            if renamed {
                if let Err(err) = loc.provider.rename(&orig_rel, &new_rel).await {
                    self.log_task(
                        &new_code,
                        "error",
                        format!("重命名自定义作品文件夹失败，放弃入库: {err}"),
                    )
                    .await;
                    let count = {
                        let mut g = self.inner.lock().await;
                        g.stats.failed += 1;
                        g.stats.failed
                    };
                    self.finish_task(&new_code, "failed", count, true).await;
                    return;
                }
            }
            meta.dir = new_rel.clone();

            match insert_work_metadata(&state.db, &meta).await {
                Ok(()) => {
                    state.work_queue.enqueue(&[meta.id], false, "import").await;
                    let count = {
                        let mut g = self.inner.lock().await;
                        g.stats.added += 1;
                        g.stats.added
                    };
                    self.finish_task(&new_code, "added", count, true).await;
                }
                Err(err) => {
                    // 写入失败时回滚文件夹改名，避免留下孤立改名目录
                    if renamed {
                        let _ = loc.provider.rename(&new_rel, &orig_rel).await;
                    }
                    self.log_task(&new_code, "error", format!("写入自定义作品失败: {err}"))
                        .await;
                    let count = {
                        let mut g = self.inner.lock().await;
                        g.stats.failed += 1;
                        g.stats.failed
                    };
                    self.finish_task(&new_code, "failed", count, true).await;
                }
            }
            return;
        }

        let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM t_work WHERE id = ?")
            .bind(work_id)
            .fetch_one(&state.db)
            .await
            .unwrap_or(0);

        // 常规作品：已入库则检查是否发生移动，未移动则跳过
        if exists > 0 {
            if !self
                .maybe_update_moved_work(
                    state,
                    work_id,
                    &folder.code,
                    &folder.root_folder_name,
                    &folder.relative_path,
                )
                .await
            {
                let mut g = self.inner.lock().await;
                g.stats.skipped += 1;
            }
            return;
        }

        let code = folder.code.clone();
        self.log_task(
            &code,
            "info",
            format!(
                "发现新文件夹: [{}] {}",
                loc.root_folder_name, loc.work_rel_path
            ),
        )
        .await;

        let has_lyric = is_contain_lyric(&loc).await.unwrap_or(false);
        self.log_task(&code, "info", "从 DLsite / ASMR ONE 抓取元数据...")
            .await;

        let scraped = match scrape_work_with_fallback_cancel(cfg, work_id, Some(token)).await {
            Ok(s) => s,
            Err(err) => {
                if token.is_cancelled() {
                    return;
                }
                self.log_task(&code, "error", format!("元数据抓取失败: {err}"))
                    .await;
                let count = {
                    let mut g = self.inner.lock().await;
                    g.stats.failed += 1;
                    g.stats.failed
                };
                self.finish_task(&code, "failed", count, true).await;
                return;
            }
        };

        if token.is_cancelled() {
            return;
        }

        let mut meta = scraped.meta;
        meta.root_folder_name = folder.root_folder_name.clone();
        meta.dir = folder.relative_path.clone();
        meta.lyric_status = if has_lyric {
            "local".to_string()
        } else {
            String::new()
        };

        if let Err(err) = insert_work_metadata(&state.db, &meta).await {
            self.log_task(&code, "error", format!("写入数据库失败: {err}"))
                .await;
            let count = {
                let mut g = self.inner.lock().await;
                g.stats.failed += 1;
                g.stats.failed
            };
            self.finish_task(&code, "failed", count, true).await;
            return;
        }

        // 异步补扫轨道文件与音频时长
        state.work_queue.enqueue(&[work_id], false, "import").await;

        if token.is_cancelled() {
            return;
        }

        // 下载封面（先检查本地 covers/ 是否已存在非空封面，已完整则直接跳过不发请求；
        // 复用元数据抓取阶段顺带解析出的封面链接，避免重复请求元数据接口）
        let lost_covers = get_lost_cover_types(&cfg.cover_folder_dir, &code);
        let (prefetched_dlsite, prefetched_fallback) = if scraped.from_fallback {
            (None, scraped.cover_urls)
        } else {
            (scraped.cover_urls, None)
        };
        let cover_res = if lost_covers.is_empty() {
            CoverDownloadResult::Skipped
        } else {
            tokio::select! {
                _ = token.cancelled() => return,
                res = download_cover_images_with_prefetched(
                    cfg,
                    &code,
                    &lost_covers,
                    true,
                    prefetched_dlsite,
                    prefetched_fallback,
                ) => res,
            }
        };
        match cover_res {
            CoverDownloadResult::Added | CoverDownloadResult::Skipped => {
                let count = {
                    let mut g = self.inner.lock().await;
                    g.stats.added += 1;
                    g.stats.added
                };
                self.log_task(&code, "info", format!("添加成功! Added: {count}"))
                    .await;
                self.finish_task(&code, "added", count, true).await;
            }
            CoverDownloadResult::Failed => {
                let count = {
                    let mut g = self.inner.lock().await;
                    g.stats.failed += 1;
                    g.stats.failed
                };
                self.finish_task(&code, "failed", count, true).await;
            }
        }
    }

    async fn select_scoped_works(
        &self,
        state: &AppState,
        req: &ScanStartRequest,
    ) -> AppResult<Vec<(i64, i64)>> {
        let selected_roots = req.effective_root_folders();
        let path_filter = validate_scan_path(req.path.as_deref())?;
        let work_code_filter = validate_scan_work_code(req.work_code.as_deref())?;

        let rows: Vec<(i64, i64, String, String)> =
            sqlx::query_as("SELECT id, COALESCE(is_custom_meta, 0), root_folder, dir FROM t_work")
                .fetch_all(&state.db)
                .await?;

        Ok(rows
            .into_iter()
            .filter(|(id, _, rf, dir)| {
                if !selected_roots.is_empty() && !selected_roots.iter().any(|s| s == rf) {
                    return false;
                }
                if let Some((_, target_id)) = work_code_filter {
                    if *id != target_id {
                        return false;
                    }
                }
                if let Some(ref p) = path_filter {
                    if !dir_matches_path_filter(dir, p) {
                        return false;
                    }
                }
                true
            })
            .map(|(id, is_custom, _, _)| (id, is_custom))
            .collect())
    }

    async fn run_update(
        &self,
        state: &AppState,
        req: &ScanStartRequest,
        token: &CancellationToken,
    ) -> AppResult<String> {
        let cfg = state.config_snapshot().await;
        let works = self.select_scoped_works(state, req).await?;

        {
            let mut g = self.inner.lock().await;
            g.stats.total = works.len();
        }
        self.log_main(
            "info",
            format!("共 {} 个作品，开始刷新全量元数据（含画师）", works.len()),
        )
        .await;

        let concurrency = cfg.max_parallelism.max(1);
        futures::stream::iter(works)
            .for_each_concurrent(concurrency, |(wid, is_custom)| {
                let cfg = cfg.clone();
                async move {
                    if token.is_cancelled() {
                        return;
                    }
                    let code = id_number_to_code(wid);
                    if is_custom >= 1 || get_id_type_number(wid) == 3 {
                        self.log_task(&code, "info", "存在自定义元数据或 CC 作品，跳过自动刷新")
                            .await;
                        let count = {
                            let mut g = self.inner.lock().await;
                            g.stats.skipped += 1;
                            g.stats.skipped
                        };
                        self.finish_task(&code, "skipped", count, false).await;
                        return;
                    }
                    match scrape_work_with_fallback_cancel(&cfg, wid, Some(token)).await {
                        Ok(scraped) => {
                            if token.is_cancelled() {
                                return;
                            }
                            // 回退到 ASMR ONE 等次级源时不覆盖已有的画师与 original_work_id
                            let opts = UpdateWorkOptions {
                                refresh_all: true,
                                include_va: true,
                                include_illustrators: !scraped.from_fallback,
                                include_tags: true,
                                purge_tags: true,
                                include_nsfw: true,
                                preserve_original_work_id: scraped.from_fallback,
                            };
                            match update_work_metadata(&state.db, &scraped.meta, &opts).await {
                                Ok(()) => {
                                    let count = {
                                        let mut g = self.inner.lock().await;
                                        g.stats.updated += 1;
                                        g.stats.updated
                                    };
                                    self.finish_task(&code, "updated", count, true).await;
                                }
                                Err(err) => {
                                    self.log_task(
                                        &code,
                                        "error",
                                        format!("更新元数据写入失败: {err}"),
                                    )
                                    .await;
                                    let count = {
                                        let mut g = self.inner.lock().await;
                                        g.stats.failed += 1;
                                        g.stats.failed
                                    };
                                    self.finish_task(&code, "failed", count, true).await;
                                }
                            }
                        }
                        Err(err) => {
                            if token.is_cancelled() {
                                return;
                            }
                            self.log_task(&code, "error", format!("抓取元数据失败: {err}"))
                                .await;
                            let count = {
                                let mut g = self.inner.lock().await;
                                g.stats.failed += 1;
                                g.stats.failed
                            };
                            self.finish_task(&code, "failed", count, true).await;
                        }
                    }
                }
            })
            .await;

        let stats = self.inner.lock().await.stats.clone();
        Ok(format!(
            "元数据刷新完成: 更新 {}, 跳过 {}, 失败 {}.",
            stats.updated, stats.skipped, stats.failed
        ))
    }

    async fn run_cover_scan(
        &self,
        state: &AppState,
        req: &ScanStartRequest,
        token: &CancellationToken,
    ) -> AppResult<String> {
        let cfg = state.config_snapshot().await;
        let works = self.select_scoped_works(state, req).await?;

        {
            let mut g = self.inner.lock().await;
            g.stats.total = works.len();
        }
        self.log_main(
            "info",
            format!("共 {} 个作品，开始检查缺失封面", works.len()),
        )
        .await;

        futures::stream::iter(works)
            .for_each_concurrent(2, |(wid, is_custom)| {
                let cfg = cfg.clone();
                async move {
                    if token.is_cancelled() {
                        return;
                    }
                    let code = id_number_to_code(wid);
                    if is_custom >= 1 || get_id_type_number(wid) == 3 {
                        let mut g = self.inner.lock().await;
                        g.stats.skipped += 1;
                        return;
                    }
                    let lost = get_lost_cover_types(&cfg.cover_folder_dir, &code);
                    if lost.is_empty() {
                        let mut g = self.inner.lock().await;
                        g.stats.skipped += 1;
                        return;
                    }
                    self.log_task(&code, "info", format!("缺失封面 {:?}，尝试补齐...", lost))
                        .await;
                    let res = tokio::select! {
                        _ = token.cancelled() => return,
                        r = download_cover_images(&cfg, &code, &lost, false) => r,
                    };
                    match res {
                        CoverDownloadResult::Added => {
                            let count = {
                                let mut g = self.inner.lock().await;
                                g.stats.added += 1;
                                g.stats.added
                            };
                            self.finish_task(&code, "added", count, true).await;
                        }
                        _ => {
                            let count = {
                                let mut g = self.inner.lock().await;
                                g.stats.failed += 1;
                                g.stats.failed
                            };
                            self.finish_task(&code, "failed", count, true).await;
                        }
                    }
                }
            })
            .await;

        let stats = self.inner.lock().await.stats.clone();
        Ok(format!(
            "缺失封面扫描完成: 补齐 {}, 跳过 {}, 失败 {}.",
            stats.added, stats.skipped, stats.failed
        ))
    }

    async fn run_cleanup(
        &self,
        state: &AppState,
        req: &ScanStartRequest,
        token: &CancellationToken,
    ) -> AppResult<String> {
        let cfg = state.config.read().await.clone();
        let configured_roots: HashSet<String> = cfg
            .root_folders
            .iter()
            .map(|r| r.name().to_string())
            .collect();
        let selected_roots = req.effective_root_folders();
        let path_filter = validate_scan_path(req.path.as_deref())?;
        let work_code_filter = validate_scan_work_code(req.work_code.as_deref())?;
        let include_orphans = req.include_orphan_works.unwrap_or(false);
        let has_narrow_filter = work_code_filter.is_some() || path_filter.is_some();
        let include_all_configured = match req.all_root_folders {
            Some(true) => true,
            Some(false) => selected_roots.is_empty() && has_narrow_filter,
            None => selected_roots.is_empty() && (!include_orphans || has_narrow_filter),
        };

        let all_works = sqlx::query("SELECT id, root_folder, dir FROM t_work")
            .fetch_all(&state.db)
            .await?;

        let mut target_works = Vec::new();
        for row in all_works {
            let id: i64 = row.get("id");
            let rf: String = row.get("root_folder");
            let dir: String = row.get("dir");
            if let Some((_, target_id)) = work_code_filter {
                if id != target_id {
                    continue;
                }
            }
            if let Some(ref p) = path_filter {
                if !dir_matches_path_filter(&dir, p) {
                    continue;
                }
            }
            let is_configured = configured_roots.contains(&rf);
            if !is_configured {
                if include_orphans {
                    target_works.push((id, rf, dir, false));
                }
            } else if include_all_configured || selected_roots.iter().any(|s| s == &rf) {
                target_works.push((id, rf, dir, true));
            }
        }

        // 先对所有仍在配置中的目标媒体库进行根目录健康与非空挂载检查，离线/未挂载空目录绝不误删！
        let mut root_health: HashMap<String, Result<(), String>> = HashMap::new();
        for (_, rf, _, is_configured) in &target_works {
            if !*is_configured || root_health.contains_key(rf) {
                continue;
            }
            let status = match state.providers.get(rf).await {
                None => Err(format!(
                    "媒体库 \"{rf}\" 仍在配置中但当前离线或初始化失败，已跳过清理以防误删"
                )),
                Some(provider) => match provider.exists("").await {
                    Ok(true) => match provider.list("").await {
                        Ok(entries) if entries.is_empty() => Err(format!(
                            "媒体库 \"{rf}\" 根目录当前为空目录（疑似 NAS/磁盘未挂载），为防止误删全部作品与评论已中止清理"
                        )),
                        Ok(_) => Ok(()),
                        Err(err) => Err(format!(
                            "媒体库 \"{rf}\" 根目录读取失败（可能挂载异常），已跳过清理以防误删: {err}"
                        )),
                    },
                    Ok(false) => Err(format!(
                        "媒体库 \"{rf}\" 根目录当前不存在（可能 NAS/挂载尚未就绪），已跳过清理以防误删"
                    )),
                    Err(err) => Err(format!(
                        "媒体库 \"{rf}\" 根目录检查失败，已跳过清理以防误删: {err}"
                    )),
                },
            };
            if let Err(ref msg) = status {
                self.log_main("error", msg.clone()).await;
            }
            root_health.insert(rf.clone(), status);
        }

        {
            let mut g = self.inner.lock().await;
            g.stats.total = target_works.len();
        }
        self.log_main(
            "info",
            format!(
                "共 {} 个作品，开始检查文件夹是否存在...",
                target_works.len()
            ),
        )
        .await;

        for (wid, rf, dir, is_configured) in target_works {
            if token.is_cancelled() {
                break;
            }
            let code = id_number_to_code(wid);

            if is_configured {
                if let Some(Err(_)) = root_health.get(&rf) {
                    let mut g = self.inner.lock().await;
                    g.stats.failed += 1;
                    continue;
                }
                let loc = match state.providers.resolve_work(&rf, &dir).await {
                    Ok(l) => l,
                    Err(err) => {
                        self.log_main(
                            "error",
                            format!("[{code}] 解析媒体库 \"{rf}\" 失败，跳过（不误删）: {err}"),
                        )
                        .await;
                        let mut g = self.inner.lock().await;
                        g.stats.failed += 1;
                        continue;
                    }
                };
                match loc.provider.exists(&loc.work_rel_path).await {
                    Ok(true) => {
                        let mut g = self.inner.lock().await;
                        g.stats.kept += 1;
                        continue;
                    }
                    Ok(false) => {
                        // 媒体库健康且确认作品目录不存在 -> 允许清理
                    }
                    Err(err) => {
                        self.log_main(
                            "error",
                            format!("[{code}] 检查作品文件夹出错，跳过（不误删）: {err}"),
                        )
                        .await;
                        let mut g = self.inner.lock().await;
                        g.stats.failed += 1;
                        continue;
                    }
                }
            }

            match remove_work(&state.db, &cfg.lyric_folder_dir, wid).await {
                Ok(()) => {
                    let cover_dir = cfg.cover_folder_dir.clone();
                    let code_clone = code.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        delete_cover_images_from_disk(&cover_dir, &code_clone);
                    })
                    .await;
                    let _ =
                        tokio::fs::remove_dir_all(work_cache_dir(&cfg.audio_cache_folder_dir, wid))
                            .await;
                    self.log_main("info", format!("[{code}] 作品文件夹已不存在，已清理记录"))
                        .await;
                    let mut g = self.inner.lock().await;
                    g.stats.removed += 1;
                }
                Err(err) => {
                    self.log_main("error", format!("[{code}] 清理数据失败: {err}"))
                        .await;
                    let mut g = self.inner.lock().await;
                    g.stats.failed += 1;
                }
            }
        }

        let stats = self.inner.lock().await.stats.clone();
        Ok(format!(
            "清理完成: 移除 {} 个，保留 {} 个，失败 {} 个.",
            stats.removed, stats.kept, stats.failed
        ))
    }
}

/// 作品详情页「抓取封面」单作品快捷入口
pub async fn fetch_cover_for_work(state: &AppState, work_id: i64) -> AppResult<&'static str> {
    let row = sqlx::query(
        "SELECT COALESCE(is_custom_meta, 0) AS is_custom_meta FROM t_work WHERE id = ?",
    )
    .bind(work_id)
    .fetch_optional(&state.db)
    .await?;
    let Some(row) = row else {
        return Ok("failed");
    };
    let is_custom: i64 = row.get("is_custom_meta");
    if is_custom >= 1 {
        return Ok("skipped");
    }
    let cfg = state.config.read().await.clone();
    let code = id_number_to_code(work_id);
    let lost = get_lost_cover_types(&cfg.cover_folder_dir, &code);
    if lost.is_empty() {
        return Ok("skipped");
    }
    match download_cover_images(&cfg, &code, &lost, false).await {
        CoverDownloadResult::Added => Ok("added"),
        CoverDownloadResult::Skipped => Ok("skipped"),
        CoverDownloadResult::Failed => Ok("failed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan_req(
        root: Option<&str>,
        work_code: Option<&str>,
        path: Option<&str>,
    ) -> ScanStartRequest {
        ScanStartRequest {
            action: "scan".to_string(),
            root_folder: root.map(String::from),
            root_folders: None,
            include_orphan_works: None,
            all_root_folders: Some(root.is_none()),
            work_code: work_code.map(String::from),
            path: path.map(String::from),
        }
    }

    #[test]
    fn coalesce_keeps_identical_single_work_and_widens_distinct_scans() {
        // 相同单作重复触发 -> 保持精准单作过滤
        let r1 = scan_req(Some("LibA"), Some("RJ123456"), None);
        let r2 = scan_req(Some("LibA"), Some("rj123456"), None);
        let merged = coalesce_pending_request(Some(r1), r2);
        assert_eq!(merged.work_code.as_deref(), Some("RJ123456"));
        assert_eq!(merged.effective_root_folders(), vec!["LibA".to_string()]);

        // 不同单作连续触发 -> 合并为两个媒体库并集的增量扫描，避免漏扫前一个
        let a = scan_req(Some("LibA"), Some("RJ111111"), None);
        let b = scan_req(Some("LibB"), Some("RJ222222"), None);
        let merged2 = coalesce_pending_request(Some(a), b);
        assert_eq!(merged2.work_code, None);
        assert_eq!(merged2.path, None);
        assert_eq!(
            merged2.effective_root_folders(),
            vec!["LibA".to_string(), "LibB".to_string()]
        );

        // 其中一个是全库扫描 -> 合并结果为全库扫描
        let full = scan_req(None, None, None);
        let merged3 = coalesce_pending_request(Some(merged2), full);
        assert_eq!(merged3.all_root_folders, Some(true));
        assert!(merged3.effective_root_folders().is_empty());
    }
}
