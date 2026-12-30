use crate::db::tracks::get_track_rows;
use crate::db::works::{set_work_memo, update_work_local_lyric_status};
use crate::fs::tracks::{
    consume_work_scan_needed, make_light_memo, migrate_durations_from_memo, scan_work_durations,
    sync_work_tracks_with_lyric_unlocked, work_track_lock,
};
use crate::id_converter::id_number_to_code;
use crate::state::AppState;
use serde::{Deserialize, Serialize};
use sqlx::Row;
use std::collections::{HashSet, VecDeque};
use std::sync::Arc;
use tokio::sync::{Mutex, Notify};

const MAX_RECENT_RECORDS: usize = 10;
const MAX_LOGS: usize = 300;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkScanLog {
    pub level: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkScanCurrentItem {
    pub id: i64,
    pub code: String,
    pub title: String,
    pub reason: String,
    pub started_at: i64,
    pub phase: String,
    pub files_total: usize,
    pub files_done: usize,
    pub succeeded: usize,
    pub failed: usize,
    pub current_file: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkScanPendingItem {
    pub id: i64,
    pub code: String,
    pub reason: String,
    pub queued_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkScanRecentItem {
    pub id: i64,
    pub code: String,
    pub title: String,
    pub reason: String,
    pub finished_at: i64,
    pub scanned: usize,
    pub succeeded: usize,
    pub failed: usize,
    pub duration_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkScanBulkStatus {
    pub running: bool,
    pub total: usize,
    pub done: usize,
    pub remaining: usize,
    pub failed: usize,
    pub cancelled: bool,
    pub started_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkScanLastBulk {
    pub total: usize,
    pub done: usize,
    pub failed: usize,
    pub cancelled: bool,
    pub finished_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkScanTotals {
    pub processed: usize,
    pub succeeded: usize,
    pub failed: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkScanRound {
    pub total: usize,
    pub done: usize,
    pub failed: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkScanSettings {
    pub concurrency: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkScanQueueStatus {
    pub busy: bool,
    pub queue_length: usize,
    pub finished_works: usize,
    pub last_bulk: Option<WorkScanLastBulk>,
    pub current: Option<WorkScanCurrentItem>,
    pub pending: Vec<WorkScanPendingItem>,
    pub recent: Vec<WorkScanRecentItem>,
    pub totals: WorkScanTotals,
    pub round: WorkScanRound,
    pub bulk: WorkScanBulkStatus,
    pub logs: Vec<WorkScanLog>,
    pub settings: WorkScanSettings,
}

struct PendingEntry {
    id: i64,
    reason: String,
    queued_at: i64,
}

struct QueueInner {
    pending: VecDeque<PendingEntry>,
    pending_set: HashSet<i64>,
    running: bool,
    active_id: Option<i64>,
    rerun_active: Option<String>,
    current: Option<WorkScanCurrentItem>,
    recent: VecDeque<WorkScanRecentItem>,
    totals: WorkScanTotals,
    finished_works: usize,
    last_bulk: Option<WorkScanLastBulk>,
    logs: VecDeque<WorkScanLog>,
    round: WorkScanRound,
    bulk_starting: bool,
    bulk_set: HashSet<i64>,
    bulk_total: usize,
    bulk_done: usize,
    bulk_failed: usize,
    bulk_cancelled: bool,
    bulk_started_at: Option<i64>,
}

impl Default for QueueInner {
    fn default() -> Self {
        Self {
            pending: VecDeque::new(),
            pending_set: HashSet::new(),
            running: false,
            active_id: None,
            rerun_active: None,
            current: None,
            recent: VecDeque::new(),
            totals: WorkScanTotals {
                processed: 0,
                succeeded: 0,
                failed: 0,
            },
            finished_works: 0,
            last_bulk: None,
            logs: VecDeque::new(),
            round: WorkScanRound {
                total: 0,
                done: 0,
                failed: 0,
            },
            bulk_starting: false,
            bulk_set: HashSet::new(),
            bulk_total: 0,
            bulk_done: 0,
            bulk_failed: 0,
            bulk_cancelled: false,
            bulk_started_at: None,
        }
    }
}

pub struct WorkScanQueue {
    inner: Mutex<QueueInner>,
    notify: Notify,
}

impl Default for WorkScanQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl WorkScanQueue {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(QueueInner::default()),
            notify: Notify::new(),
        }
    }

    pub async fn is_busy(&self) -> bool {
        let guard = self.inner.lock().await;
        guard.running || !guard.pending.is_empty() || guard.bulk_starting
    }

    pub fn spawn_worker(self: &Arc<Self>, state: AppState) {
        let queue = self.clone();
        tokio::spawn(async move {
            loop {
                let next_entry = {
                    let mut guard = queue.inner.lock().await;
                    if let Some(entry) = guard.pending.pop_front() {
                        guard.running = true;
                        guard.active_id = Some(entry.id);
                        guard.rerun_active = None;
                        Some(entry)
                    } else {
                        guard.running = false;
                        guard.active_id = None;
                        guard.rerun_active = None;
                        guard.current = None;
                        None
                    }
                };

                let Some(entry) = next_entry else {
                    queue.notify.notified().await;
                    continue;
                };

                queue.process_one(&state, entry.id, &entry.reason).await;

                let became_idle = {
                    let mut guard = queue.inner.lock().await;
                    guard.active_id = None;
                    guard.current = None;
                    if let Some(rerun_reason) = guard.rerun_active.take() {
                        // 运行期间收到同作品的再次重扫请求：放回队首补扫一次，不静默丢弃
                        guard.pending.push_front(PendingEntry {
                            id: entry.id,
                            reason: rerun_reason,
                            queued_at: chrono::Utc::now().timestamp_millis(),
                        });
                        guard.round.total += 1;
                        false
                    } else {
                        guard.pending_set.remove(&entry.id);
                        if guard.pending.is_empty() {
                            guard.running = false;
                            guard.pending.shrink_to_fit();
                            guard.pending_set.shrink_to_fit();
                            guard.bulk_set.shrink_to_fit();
                            true
                        } else {
                            false
                        }
                    }
                };

                if became_idle {
                    crate::memory::reclaim_idle_resources_if_idle(&state).await;
                }
            }
        });
    }

    pub async fn enqueue(&self, work_ids: &[i64], priority: bool, reason: &str) {
        if work_ids.is_empty() {
            return;
        }
        let mut guard = self.inner.lock().await;
        enqueue_locked(&mut guard, work_ids, priority, reason);
        drop(guard);
        self.notify.notify_one();
    }

    pub async fn enqueue_all_works(
        &self,
        state: &AppState,
        root_folders: &[String],
    ) -> crate::error::AppResult<(bool, usize, String)> {
        self.enqueue_scoped_works(state, root_folders, None, None)
            .await
    }

    pub async fn enqueue_scoped_works(
        &self,
        state: &AppState,
        root_folders: &[String],
        work_code_id: Option<i64>,
        path_filter: Option<&str>,
    ) -> crate::error::AppResult<(bool, usize, String)> {
        {
            let mut guard = self.inner.lock().await;
            if guard.bulk_starting || !guard.bulk_set.is_empty() {
                return Ok((
                    false,
                    guard.bulk_total,
                    "作品文件扫描已在运行中，请等待当前扫描结束.".to_string(),
                ));
            }
            guard.bulk_starting = true;
        }

        let query_res: crate::error::AppResult<Vec<(i64, String, String)>> = async {
            let rows: Vec<(i64, String, String)> =
                sqlx::query_as("SELECT id, root_folder, dir FROM t_work")
                    .fetch_all(&state.db)
                    .await?;
            Ok(rows)
        }
        .await;

        let rows = match query_res {
            Ok(r) => r,
            Err(err) => {
                self.inner.lock().await.bulk_starting = false;
                return Err(err);
            }
        };

        let ids: Vec<i64> = rows
            .into_iter()
            .filter(|(id, rf, dir)| {
                if !root_folders.is_empty() && !root_folders.iter().any(|s| s == rf) {
                    return false;
                }
                if let Some(target_id) = work_code_id {
                    if *id != target_id {
                        return false;
                    }
                }
                if let Some(pf) = path_filter {
                    let norm_dir = dir.replace('\\', "/").trim_matches('/').to_string();
                    if !(norm_dir == pf || norm_dir.starts_with(&format!("{pf}/"))) {
                        return false;
                    }
                }
                true
            })
            .map(|(id, _, _)| id)
            .collect();

        let scope_text = if root_folders.is_empty() {
            "全部媒体库".to_string()
        } else {
            format!("媒体库 {}", root_folders.join("、"))
        };

        if ids.is_empty() {
            self.inner.lock().await.bulk_starting = false;
            return Ok((false, 0, format!("扫描范围（{scope_text}）内没有作品.")));
        }

        let total = ids.len();
        {
            // 在同一把锁内原子完成批量登记与入队，杜绝并发启动和取消竞态
            let mut guard = self.inner.lock().await;
            guard.bulk_starting = false;
            guard.bulk_set = ids.iter().copied().collect();
            guard.bulk_total = total;
            guard.bulk_done = 0;
            guard.bulk_failed = 0;
            guard.bulk_cancelled = false;
            guard.bulk_started_at = Some(chrono::Utc::now().timestamp_millis());
            push_log(
                &mut guard,
                "info",
                format!("开始扫描 {total} 个作品的文件变化（范围：{scope_text}）"),
            );
            enqueue_locked(&mut guard, &ids, false, "library-scan");
        }
        self.notify.notify_one();

        Ok((
            true,
            total,
            format!("已开始扫描 {total} 个作品（后台逐个作品进行）"),
        ))
    }

    pub async fn cancel_bulk(&self) -> (bool, usize, String) {
        let mut guard = self.inner.lock().await;
        if guard.bulk_set.is_empty() {
            return (false, 0, "当前没有正在进行的作品文件扫描.".to_string());
        }

        let mut removed = 0usize;
        let mut kept = VecDeque::with_capacity(guard.pending.len());
        while let Some(entry) = guard.pending.pop_front() {
            if guard.bulk_set.contains(&entry.id) {
                guard.pending_set.remove(&entry.id);
                guard.bulk_set.remove(&entry.id);
                guard.round.total = guard.round.total.saturating_sub(1);
                removed += 1;
            } else {
                kept.push_back(entry);
            }
        }
        guard.pending = kept;
        guard.bulk_cancelled = true;

        if guard.bulk_set.is_empty() {
            finish_bulk_locked(&mut guard);
        } else {
            push_log(
                &mut guard,
                "warn",
                format!("收到取消请求：已移除队列中剩余 {removed} 个作品，当前作品扫描完成后停止."),
            );
        }

        (
            true,
            removed,
            format!("已请求取消，从队列移除 {removed} 个待扫作品."),
        )
    }

    pub async fn status(&self, concurrency: usize) -> WorkScanQueueStatus {
        let guard = self.inner.lock().await;
        WorkScanQueueStatus {
            busy: guard.running || !guard.pending.is_empty(),
            queue_length: guard.pending.len(),
            finished_works: guard.finished_works,
            last_bulk: guard.last_bulk.clone(),
            current: guard.current.clone(),
            pending: guard
                .pending
                .iter()
                .map(|p| WorkScanPendingItem {
                    id: p.id,
                    code: id_number_to_code(p.id),
                    reason: p.reason.clone(),
                    queued_at: p.queued_at,
                })
                .collect(),
            recent: guard.recent.iter().cloned().collect(),
            totals: guard.totals.clone(),
            round: guard.round.clone(),
            bulk: WorkScanBulkStatus {
                running: !guard.bulk_set.is_empty(),
                total: guard.bulk_total,
                done: guard.bulk_done,
                remaining: guard.bulk_set.len(),
                failed: guard.bulk_failed,
                cancelled: guard.bulk_cancelled,
                started_at: guard.bulk_started_at,
            },
            logs: guard.logs.iter().cloned().collect(),
            settings: WorkScanSettings {
                concurrency: concurrency.max(1),
            },
        }
    }

    async fn process_one(&self, state: &AppState, work_id: i64, reason: &str) {
        let _ = consume_work_scan_needed(work_id);
        let code = id_number_to_code(work_id);
        let started_at = chrono::Utc::now().timestamp_millis();

        let row = match sqlx::query(
            "SELECT id, title, root_folder, dir
             FROM t_work WHERE id = ?",
        )
        .bind(work_id)
        .fetch_optional(&state.db)
        .await
        {
            Ok(Some(r)) => r,
            Ok(None) => {
                self.finish_bookkeeping(
                    work_id,
                    reason,
                    "",
                    0,
                    0,
                    0,
                    0,
                    Some("作品已不存在，跳过".into()),
                )
                .await;
                return;
            }
            Err(err) => {
                self.finish_bookkeeping(
                    work_id,
                    reason,
                    "",
                    0,
                    0,
                    0,
                    0,
                    Some(format!("查询失败: {err}")),
                )
                .await;
                return;
            }
        };

        let title: String = row.try_get("title").unwrap_or_default();
        let root_folder: String = row.get("root_folder");
        let dir: String = row.get("dir");

        let loc = match state.providers.resolve_work(&root_folder, &dir).await {
            Ok(l) => l,
            Err(err) => {
                let msg = format!("找不到媒体库 \"{root_folder}\"，跳过扫描：{err}");
                self.finish_bookkeeping(work_id, reason, &title, 0, 0, 0, 0, Some(msg))
                    .await;
                return;
            }
        };

        {
            let mut guard = self.inner.lock().await;
            guard.current = Some(WorkScanCurrentItem {
                id: work_id,
                code: code.clone(),
                title: title.clone(),
                reason: reason.to_string(),
                started_at,
                phase: "listing".to_string(),
                files_total: 0,
                files_done: 0,
                succeeded: 0,
                failed: 0,
                current_file: None,
            });
        }

        let (audio_cache_dir, concurrency) = {
            let cfg = state.config.read().await;
            (
                cfg.audio_cache_folder_dir.clone(),
                cfg.work_scan_concurrency.max(1),
            )
        };

        let run_res: crate::error::AppResult<(usize, usize, usize)> = async {
            let rows = {
                // 在作品轨锁内串行完成目录对账与 memo/lyric_status 更新，
                // 避免与 work_files 改名/移动/删除互相覆盖旧状态；耗时音频探测在释放锁后进行。
                let lock = work_track_lock(work_id);
                let _guard = lock.lock().await;
                let fresh_meta = sqlx::query(
                    "SELECT CAST(memo AS TEXT) AS memo, lyric_status FROM t_work WHERE id = ?",
                )
                .bind(work_id)
                .fetch_optional(&state.db)
                .await?;
                let Some(fresh_meta) = fresh_meta else {
                    return Ok((0, 0, 0));
                };
                let memo_raw: Option<String> = fresh_meta.try_get("memo").ok().flatten();
                let lyric_status: String = fresh_meta.try_get("lyric_status").unwrap_or_default();

                let (_, has_lyric) = sync_work_tracks_with_lyric_unlocked(
                    &state.db,
                    &audio_cache_dir,
                    work_id,
                    &loc,
                    true,
                )
                .await?;
                update_work_local_lyric_status(&state.db, has_lyric, &lyric_status, work_id)
                    .await?;
                set_work_memo(&state.db, work_id, &make_light_memo(has_lyric)).await?;
                migrate_durations_from_memo(&state.db, work_id, memo_raw.as_deref()).await?;
                get_track_rows(&state.db, work_id).await?
            };

            {
                let mut guard = self.inner.lock().await;
                if let Some(cur) = guard.current.as_mut() {
                    cur.phase = "probing".to_string();
                }
            }

            let (scanned, succeeded, failed) =
                scan_work_durations(&state.db, &loc, &rows, concurrency, |p| {
                    if let Ok(mut guard) = self.inner.try_lock() {
                        if let Some(cur) = guard.current.as_mut() {
                            cur.files_total = p.total;
                            cur.files_done = p.done;
                            cur.succeeded = p.succeeded;
                            cur.failed = p.failed;
                            cur.current_file = p.current_file;
                        }
                    }
                })
                .await?;
            Ok((scanned, succeeded, failed))
        }
        .await;

        let duration_ms = chrono::Utc::now().timestamp_millis() - started_at;
        match run_res {
            Ok((scanned, succeeded, failed)) => {
                if scanned > 0 {
                    let mut guard = self.inner.lock().await;
                    guard.totals.processed += 1;
                    guard.totals.succeeded += succeeded;
                    guard.totals.failed += failed;
                    push_log(
                        &mut guard,
                        "info",
                        format!(
                            "[{code}] 扫描完成：探测 {scanned} 个文件时长，成功 {succeeded} 个，失败 {failed} 个，耗时 {duration_ms}ms"
                        ),
                    );
                }
                self.finish_bookkeeping(
                    work_id,
                    reason,
                    &title,
                    scanned,
                    succeeded,
                    failed,
                    duration_ms,
                    None,
                )
                .await;
            }
            Err(err) => {
                let mut guard = self.inner.lock().await;
                push_log(
                    &mut guard,
                    "error",
                    format!("[{code}] 扫描作品文件失败：{err}"),
                );
                drop(guard);
                self.finish_bookkeeping(
                    work_id,
                    reason,
                    &title,
                    0,
                    0,
                    0,
                    duration_ms,
                    Some(format!("扫描出错：{err}")),
                )
                .await;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn finish_bookkeeping(
        &self,
        work_id: i64,
        reason: &str,
        title: &str,
        scanned: usize,
        succeeded: usize,
        failed: usize,
        duration_ms: i64,
        note: Option<String>,
    ) {
        let mut guard = self.inner.lock().await;
        guard.recent.push_front(WorkScanRecentItem {
            id: work_id,
            code: id_number_to_code(work_id),
            title: title.to_string(),
            reason: reason.to_string(),
            finished_at: chrono::Utc::now().timestamp_millis(),
            scanned,
            succeeded,
            failed,
            duration_ms,
            note: note.clone(),
        });
        while guard.recent.len() > MAX_RECENT_RECORDS {
            guard.recent.pop_back();
        }
        guard.finished_works += 1;
        guard.round.done += 1;
        if failed > 0 || note.is_some() {
            guard.round.failed += 1;
        }
        if guard.bulk_set.remove(&work_id) {
            guard.bulk_done += 1;
            if failed > 0 || note.is_some() {
                guard.bulk_failed += 1;
            }
            if guard.bulk_set.is_empty() {
                finish_bulk_locked(&mut guard);
            } else if guard.bulk_done % 10 == 0 {
                let done = guard.bulk_done;
                let total = guard.bulk_total;
                let bfail = guard.bulk_failed;
                push_log(
                    &mut guard,
                    "info",
                    format!("批量扫描进度：{done}/{total}（失败 {bfail} 个）"),
                );
            }
        }
    }
}

fn enqueue_locked(guard: &mut QueueInner, work_ids: &[i64], priority: bool, reason: &str) {
    let now = chrono::Utc::now().timestamp_millis();
    let idle = !guard.running && guard.pending.is_empty();
    if idle {
        guard.round = WorkScanRound {
            total: 0,
            done: 0,
            failed: 0,
        };
    }
    for &id in work_ids {
        if guard.active_id == Some(id) {
            guard.rerun_active = Some(reason.to_string());
            continue;
        }
        if guard.pending_set.contains(&id) {
            if priority {
                if let Some(pos) = guard.pending.iter().position(|e| e.id == id) {
                    if pos > 0 {
                        if let Some(mut item) = guard.pending.remove(pos) {
                            item.reason = reason.to_string();
                            guard.pending.push_front(item);
                        }
                    }
                }
            }
            continue;
        }
        guard.pending_set.insert(id);
        guard.round.total += 1;
        let entry = PendingEntry {
            id,
            reason: reason.to_string(),
            queued_at: now,
        };
        if priority {
            guard.pending.push_front(entry);
        } else {
            guard.pending.push_back(entry);
        }
    }
}

fn push_log(guard: &mut QueueInner, level: &str, message: String) {
    guard.logs.push_back(WorkScanLog {
        level: level.to_string(),
        message,
    });
    while guard.logs.len() > MAX_LOGS {
        guard.logs.pop_front();
    }
}

fn finish_bulk_locked(guard: &mut QueueInner) {
    let cancelled = guard.bulk_cancelled;
    let msg = format!(
        "{}: 共处理 {}/{} 个作品，失败 {} 个.",
        if cancelled {
            "扫描已取消"
        } else {
            "扫描完成"
        },
        guard.bulk_done,
        guard.bulk_total,
        guard.bulk_failed
    );
    if guard.bulk_total > 0 {
        guard.last_bulk = Some(WorkScanLastBulk {
            total: guard.bulk_total,
            done: guard.bulk_done,
            failed: guard.bulk_failed,
            cancelled,
            finished_at: chrono::Utc::now().timestamp_millis(),
        });
    }
    guard.bulk_set.clear();
    guard.bulk_set.shrink_to_fit();
    guard.bulk_total = 0;
    guard.bulk_done = 0;
    guard.bulk_failed = 0;
    guard.bulk_cancelled = false;
    guard.bulk_started_at = None;
    push_log(guard, "info", msg);
}
