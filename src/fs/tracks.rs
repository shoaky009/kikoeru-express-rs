use crate::config::Config;
use crate::db::tracks::{
    allocate_and_insert, batch_update_track_durations, delete_track_rows, get_track_rows,
    make_track_hash, update_track_duration, update_track_file_meta, NewTrackRow,
    TrackDurationUpdate, TrackRow,
};
use crate::error::AppResult;
use crate::fs::audio_cache::delete_track_cache_files;
use crate::fs::audio_proc::{probe_audio_duration_ffprobe, probe_local_audio_duration_fast};
use crate::fs::provider::{relative_posix, FileSystemProvider, WorkLocation};
use crate::id_converter::{
    id_number_to_code, is_work_folder_name, match_work_code, try_normalize_code,
};
use futures::StreamExt;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::SqlitePool;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex, OnceLock, Weak};
use tokio::sync::Mutex;

pub const SUPPORTED_MEDIA_EXTS: &[&str] = &[
    ".mp3", ".ogg", ".opus", ".wav", ".aac", ".flac", ".webm", ".mp4", ".m4a", ".mka", ".aiff",
    ".avi",
];
pub const SUPPORTED_SUBTITLE_EXTS: &[&str] = &[".lrc", ".srt", ".ass", ".vtt"];
pub const SUPPORTED_IMAGE_EXTS: &[&str] = &[".jpg", ".jpeg", ".png", ".webp"];

pub fn is_supported_media_ext(ext: &str) -> bool {
    SUPPORTED_MEDIA_EXTS.contains(&ext)
}

pub fn is_supported_subtitle_ext(ext: &str) -> bool {
    SUPPORTED_SUBTITLE_EXTS.contains(&ext)
}

pub fn is_supported_image_ext(ext: &str) -> bool {
    SUPPORTED_IMAGE_EXTS.contains(&ext)
}

pub fn ext_lower(name: &str) -> String {
    Path::new(name)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| format!(".{}", s.to_lowercase()))
        .unwrap_or_default()
}

pub fn classify_work_file_type(ext: &str) -> Option<&'static str> {
    if is_supported_media_ext(ext) {
        Some("audio")
    } else if is_supported_image_ext(ext) {
        Some("image")
    } else if is_supported_subtitle_ext(ext) || ext == ".txt" {
        Some("text")
    } else if ext == ".pdf" {
        Some("unknown")
    } else {
        None
    }
}

/// 将全角数字 ０-９ 转为半角 0-9（与 utils.ts fullWidthToHalfWidth 一致）
pub fn full_width_to_half_width(s: &str) -> String {
    s.chars()
        .map(|c| {
            if ('\u{FF10}'..='\u{FF19}').contains(&c) {
                char::from_u32(c as u32 - 0xFEE0).unwrap_or(c)
            } else {
                c
            }
        })
        .collect()
}

/// 自然排序比较（对标 JS `natural-compare-lite` / `natural-orderby`：数字段按数值、字母忽略大小写兜底原序）
pub fn natural_cmp_strings(a: &str, b: &str) -> Ordering {
    let a = full_width_to_half_width(a);
    let b = full_width_to_half_width(b);
    let mut ia = a.chars().peekable();
    let mut ib = b.chars().peekable();

    loop {
        match (ia.peek(), ib.peek()) {
            (None, None) => return a.cmp(&b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(&ca), Some(&cb)) => {
                if ca.is_ascii_digit() && cb.is_ascii_digit() {
                    let mut na = String::new();
                    while let Some(&c) = ia.peek() {
                        if c.is_ascii_digit() {
                            na.push(c);
                            ia.next();
                        } else {
                            break;
                        }
                    }
                    let mut nb = String::new();
                    while let Some(&c) = ib.peek() {
                        if c.is_ascii_digit() {
                            nb.push(c);
                            ib.next();
                        } else {
                            break;
                        }
                    }
                    let ta = na.trim_start_matches('0');
                    let tb = nb.trim_start_matches('0');
                    let ord = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                    if ord != Ordering::Equal {
                        return ord;
                    }
                    let len_ord = na.len().cmp(&nb.len());
                    if len_ord != Ordering::Equal {
                        return len_ord;
                    }
                } else {
                    ia.next();
                    ib.next();
                    let la = ca.to_lowercase().to_string();
                    let lb = cb.to_lowercase().to_string();
                    let ord = la.cmp(&lb);
                    if ord != Ordering::Equal {
                        return ord;
                    }
                }
            }
        }
    }
}

fn natural_cmp_opt(a: Option<&str>, b: Option<&str>) -> Ordering {
    match (a, b) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater, // JS natural-orderby puts null after strings
        (Some(_), None) => Ordering::Less,
        (Some(sa), Some(sb)) => natural_cmp_strings(sa, sb),
    }
}

#[derive(Debug, Clone)]
pub struct WorkFileEntry {
    pub rel_path: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub ext: String,
    pub file_type: String,
    pub size: i64,
    pub mtime: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackItem {
    pub title: String,
    pub subtitle: Option<String>,
    pub hash: String,
    pub seq: i64,
    #[serde(rename = "relPath")]
    pub rel_path: String,
    pub ext: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TreeNode {
    #[serde(rename = "type")]
    pub node_type: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    #[serde(rename = "workTitle", skip_serializing_if = "Option::is_none")]
    pub work_title: Option<String>,
    #[serde(rename = "mediaStreamUrl", skip_serializing_if = "Option::is_none")]
    pub media_stream_url: Option<String>,
    #[serde(rename = "mediaDownloadUrl", skip_serializing_if = "Option::is_none")]
    pub media_download_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub children: Option<Vec<TreeNode>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub important: Option<bool>,
    #[serde(rename = "relPath", skip_serializing_if = "Option::is_none")]
    pub rel_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub untracked: Option<bool>,
    #[serde(rename = "downloadUrl", skip_serializing_if = "Option::is_none")]
    pub download_url: Option<String>,
    #[serde(rename = "contentUrl", skip_serializing_if = "Option::is_none")]
    pub content_url: Option<String>,
}

static WORK_TRACK_LOCKS: OnceLock<StdMutex<HashMap<i64, Weak<Mutex<()>>>>> = OnceLock::new();

/// 同一作品的 t_track seed/sync 及文件改名对账串行化锁（采用 Weak 引用，避免随作品数增长永久常驻内存）
pub fn work_track_lock(work_id: i64) -> Arc<Mutex<()>> {
    let map = WORK_TRACK_LOCKS.get_or_init(|| StdMutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(existing) = guard.get(&work_id).and_then(Weak::upgrade) {
        return existing;
    }
    if guard.len() >= 64 {
        guard.retain(|_, weak| weak.strong_count() > 0);
    }
    let lock = Arc::new(Mutex::new(()));
    guard.insert(work_id, Arc::downgrade(&lock));
    lock
}

/// 清理已释放的弱引用锁并收缩哈希表容量。
pub fn prune_work_track_locks() {
    if let Some(map) = WORK_TRACK_LOCKS.get() {
        let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, weak| weak.strong_count() > 0);
        guard.shrink_to_fit();
    }
}

static WORK_SCAN_NEEDED: OnceLock<StdMutex<HashSet<i64>>> = OnceLock::new();

pub fn mark_work_scan_needed(work_id: i64) {
    let set = WORK_SCAN_NEEDED.get_or_init(|| StdMutex::new(HashSet::new()));
    if let Ok(mut g) = set.lock() {
        g.insert(work_id);
    }
}

pub fn consume_work_scan_needed(work_id: i64) -> bool {
    let set = WORK_SCAN_NEEDED.get_or_init(|| StdMutex::new(HashSet::new()));
    set.lock().map(|mut g| g.remove(&work_id)).unwrap_or(false)
}

/// 单次目录遍历同时枚举作品内纳入索引的文件并检测是否包含本地字幕，避免重复 `list_recursive` I/O。
pub async fn list_work_file_entries_with_lyric(
    loc: &WorkLocation,
    stat_missing: bool,
) -> AppResult<(Vec<WorkFileEntry>, bool)> {
    let entries = loc.provider.list_recursive(&loc.work_rel_path).await?;
    let mut items = Vec::new();
    let mut has_lyric = false;
    for entry in entries {
        if entry.is_dir {
            continue;
        }
        let ext = ext_lower(&entry.name);
        if !has_lyric && is_supported_subtitle_ext(&ext) {
            has_lyric = true;
        }
        let Some(file_type) = classify_work_file_type(&ext) else {
            continue;
        };
        let rel_path = relative_posix(&loc.work_rel_path, &entry.rel_path);
        let subtitle = rel_path
            .rsplit_once('/')
            .map(|(dir, _)| dir.to_string())
            .filter(|d| !d.is_empty());

        let mut size = entry.size as i64;
        let mut mtime = entry.mtime_ms;
        if stat_missing && size == 0 && mtime == 0 {
            if let Ok(Some(st)) = loc.provider.stat(&entry.rel_path).await {
                size = st.size as i64;
                mtime = st.mtime_ms;
            }
        }

        items.push(WorkFileEntry {
            rel_path,
            title: entry.name,
            subtitle,
            ext,
            file_type: file_type.to_string(),
            size,
            mtime,
        });
    }

    items.sort_by(|a, b| {
        natural_cmp_opt(a.subtitle.as_deref(), b.subtitle.as_deref())
            .then_with(|| natural_cmp_strings(&a.title, &b.title))
            .then_with(|| natural_cmp_strings(&a.ext, &b.ext))
    });
    Ok((items, has_lyric))
}

/// 枚举作品内纳入索引的文件并按 `(subtitle, title, ext)` 自然序排序（确保首次 seed seq 与原版一致）
pub async fn list_work_file_entries(
    loc: &WorkLocation,
    stat_missing: bool,
) -> AppResult<Vec<WorkFileEntry>> {
    list_work_file_entries_with_lyric(loc, stat_missing)
        .await
        .map(|(items, _)| items)
}

pub async fn is_contain_lyric(loc: &WorkLocation) -> AppResult<bool> {
    let entries = loc.provider.list_recursive(&loc.work_rel_path).await?;
    Ok(entries
        .iter()
        .any(|e| !e.is_dir && is_supported_subtitle_ext(&ext_lower(&e.name))))
}

pub async fn sync_work_tracks(
    pool: &SqlitePool,
    audio_cache_dir: &str,
    work_id: i64,
    loc: &WorkLocation,
    stat_missing: bool,
) -> AppResult<bool> {
    let lock = work_track_lock(work_id);
    let _guard = lock.lock().await;
    sync_work_tracks_unlocked(pool, audio_cache_dir, work_id, loc, stat_missing).await
}

/// 已持有 `work_track_lock` 时单次目录遍历同步 t_track 并返回 `(tracks_changed, has_lyric)`。
pub async fn sync_work_tracks_with_lyric_unlocked(
    pool: &SqlitePool,
    audio_cache_dir: &str,
    work_id: i64,
    loc: &WorkLocation,
    stat_missing: bool,
) -> AppResult<(bool, bool)> {
    let (entries, has_lyric) = list_work_file_entries_with_lyric(loc, stat_missing).await?;
    let changed =
        sync_work_tracks_entries(pool, audio_cache_dir, work_id, &entries, stat_missing).await?;
    Ok((changed, has_lyric))
}

/// 单次目录遍历同时同步 t_track 并返回 `(tracks_changed, has_lyric)`。
pub async fn sync_work_tracks_with_lyric(
    pool: &SqlitePool,
    audio_cache_dir: &str,
    work_id: i64,
    loc: &WorkLocation,
    stat_missing: bool,
) -> AppResult<(bool, bool)> {
    let lock = work_track_lock(work_id);
    let _guard = lock.lock().await;
    sync_work_tracks_with_lyric_unlocked(pool, audio_cache_dir, work_id, loc, stat_missing).await
}

pub async fn sync_work_tracks_unlocked(
    pool: &SqlitePool,
    audio_cache_dir: &str,
    work_id: i64,
    loc: &WorkLocation,
    stat_missing: bool,
) -> AppResult<bool> {
    let entries = list_work_file_entries(loc, stat_missing).await?;
    sync_work_tracks_entries(pool, audio_cache_dir, work_id, &entries, stat_missing).await
}

async fn sync_work_tracks_entries(
    pool: &SqlitePool,
    audio_cache_dir: &str,
    work_id: i64,
    entries: &[WorkFileEntry],
    stat_missing: bool,
) -> AppResult<bool> {
    let existing = get_track_rows(pool, work_id).await?;

    if existing.is_empty() {
        let new_rows: Vec<NewTrackRow> = entries
            .iter()
            .map(|e| NewTrackRow {
                rel_path: e.rel_path.clone(),
                ext: e.ext.clone(),
                file_type: e.file_type.clone(),
                size: e.size,
                mtime: e.mtime,
            })
            .collect();
        allocate_and_insert(pool, work_id, &new_rows).await?;
        return Ok(!new_rows.is_empty());
    }

    let entry_by_rel: HashMap<&str, &WorkFileEntry> =
        entries.iter().map(|e| (e.rel_path.as_str(), e)).collect();
    let existing_by_rel: HashMap<&str, &TrackRow> =
        existing.iter().map(|r| (r.rel_path.as_str(), r)).collect();

    let mut to_add = Vec::new();
    for e in entries {
        if !existing_by_rel.contains_key(e.rel_path.as_str()) {
            to_add.push(NewTrackRow {
                rel_path: e.rel_path.clone(),
                ext: e.ext.clone(),
                file_type: e.file_type.clone(),
                size: e.size,
                mtime: e.mtime,
            });
        }
    }

    let mut to_delete = Vec::new();
    for r in &existing {
        if !entry_by_rel.contains_key(r.rel_path.as_str()) {
            to_delete.push((r.id, r.seq));
        }
    }

    if stat_missing {
        for e in entries {
            if let Some(r) = existing_by_rel.get(e.rel_path.as_str()) {
                let content_changed = r.size != e.size || r.mtime != e.mtime;
                if content_changed || r.ext != e.ext || r.file_type != e.file_type {
                    update_track_file_meta(
                        pool,
                        r.id,
                        &e.ext,
                        &e.file_type,
                        e.size,
                        e.mtime,
                        content_changed,
                    )
                    .await?;
                    if content_changed {
                        delete_track_cache_files(audio_cache_dir, work_id, r.seq);
                    }
                }
            }
        }
    }

    if !to_add.is_empty() {
        allocate_and_insert(pool, work_id, &to_add).await?;
    }
    if !to_delete.is_empty() {
        let ids: Vec<i64> = to_delete.iter().map(|(id, _)| *id).collect();
        delete_track_rows(pool, &ids).await?;
        for (_, seq) in &to_delete {
            delete_track_cache_files(audio_cache_dir, work_id, *seq);
        }
    }

    Ok(!to_add.is_empty() || !to_delete.is_empty())
}

pub async fn get_track_list(
    pool: &SqlitePool,
    audio_cache_dir: &str,
    work_id: i64,
    loc: &WorkLocation,
    sync: bool,
) -> AppResult<Vec<TrackItem>> {
    let mut rows = get_track_rows(pool, work_id).await?;
    if rows.is_empty() {
        sync_work_tracks(pool, audio_cache_dir, work_id, loc, true).await?;
        rows = get_track_rows(pool, work_id).await?;
    } else if sync {
        let changed = sync_work_tracks(pool, audio_cache_dir, work_id, loc, false).await?;
        if changed {
            mark_work_scan_needed(work_id);
        }
        rows = get_track_rows(pool, work_id).await?;
    }

    Ok(rows
        .into_iter()
        .map(|row| {
            let (subtitle, title) = match row.rel_path.rsplit_once('/') {
                Some((dir, name)) if !dir.is_empty() => (Some(dir.to_string()), name.to_string()),
                _ => (None, row.rel_path.clone()),
            };
            let duration = if is_supported_media_ext(&row.ext) {
                row.duration
            } else {
                None
            };
            TrackItem {
                title,
                subtitle,
                hash: make_track_hash(work_id, row.seq),
                seq: row.seq,
                rel_path: row.rel_path,
                ext: row.ext,
                duration,
            }
        })
        .collect())
}

pub fn tracks_missing_duration(tracks: &[TrackItem]) -> bool {
    tracks
        .iter()
        .any(|t| is_supported_media_ext(&t.ext) && t.duration.is_none())
}

pub fn rows_missing_duration(rows: &[TrackRow]) -> bool {
    rows.iter()
        .any(|r| is_supported_media_ext(&r.ext) && r.duration.is_none())
}

/// D4 惰性迁移：将历史 t_work.memo 中的 duration 搬进 t_track
pub async fn migrate_durations_from_memo(
    pool: &SqlitePool,
    work_id: i64,
    memo_raw: Option<&str>,
) -> AppResult<usize> {
    let Some(raw) = memo_raw else {
        return Ok(0);
    };
    let Ok(memo) = serde_json::from_str::<Value>(raw) else {
        return Ok(0);
    };
    let Some(dur_map) = memo.get("duration").and_then(Value::as_object) else {
        return Ok(0);
    };
    if dur_map.is_empty() {
        return Ok(0);
    }
    let mtime_map = memo.get("mtime").and_then(Value::as_object);
    let rows = get_track_rows(pool, work_id).await?;
    let mut migrated = 0;
    for row in rows {
        if row.duration.is_some() || !is_supported_media_ext(&row.ext) {
            continue;
        }
        let Some(dur) = dur_map.get(&row.rel_path).and_then(Value::as_f64) else {
            continue;
        };
        let memo_mtime = mtime_map
            .and_then(|m| m.get(&row.rel_path))
            .and_then(Value::as_f64)
            .map(|v| v.round() as i64)
            .unwrap_or(-1);
        if memo_mtime != row.mtime {
            continue;
        }
        update_track_duration(pool, row.id, Some(dur), Some(row.mtime), None, None, None).await?;
        migrated += 1;
    }
    Ok(migrated)
}

#[derive(Debug, Clone)]
pub struct DurationScanProgress {
    pub total: usize,
    pub done: usize,
    pub succeeded: usize,
    pub failed: usize,
    pub current_file: Option<String>,
}

pub type AudioProbeMeta = (f64, Option<i64>, Option<i64>, Option<i64>);

/// 扫描单个作品中缺时长的音频轨道（本地优先用纯 Rust lofty，极快；失败或远程库回退 ffprobe）
pub async fn scan_work_durations<F>(
    pool: &SqlitePool,
    loc: &WorkLocation,
    rows: &[TrackRow],
    concurrency: usize,
    on_progress: F,
) -> AppResult<(usize, usize, usize)>
where
    F: Fn(DurationScanProgress) + Send + Sync,
{
    let targets: Vec<TrackRow> = rows
        .iter()
        .filter(|r| {
            is_supported_media_ext(&r.ext)
                && r.duration.is_none()
                && r.duration_probe_mtime != Some(r.mtime)
        })
        .cloned()
        .collect();

    let total = targets.len();
    on_progress(DurationScanProgress {
        total,
        done: 0,
        succeeded: 0,
        failed: 0,
        current_file: None,
    });
    if total == 0 {
        return Ok((0, 0, 0));
    }

    let mut stream = futures::stream::iter(targets)
        .map(|row| {
            let loc = loc.clone();
            async move {
                let rel_path = row.rel_path;
                let root_rel = loc.to_root_rel_path(&rel_path);
                let mut probed: Option<AudioProbeMeta> = None;
                let is_local;

                // 1. 本地库先用纯 Rust lofty 秒级探测，免去起 ffprobe 进程开销
                if let Some(local_path) = loc.provider.get_local_path(&root_rel) {
                    is_local = true;
                    let p_clone = local_path.clone();
                    probed = tokio::task::spawn_blocking(move || {
                        probe_local_audio_duration_fast(&p_clone)
                    })
                    .await
                    .ok()
                    .flatten();
                    if probed.is_none() {
                        let s = local_path.to_string_lossy().to_string();
                        probed = probe_audio_duration_ffprobe(&s).await;
                    }
                } else {
                    is_local = false;
                    if let Ok(url) = loc.provider.resolve_source(&root_rel).await {
                        probed = probe_audio_duration_ffprobe(&url).await;
                    }
                }

                (row.id, row.mtime, rel_path, is_local, probed)
            }
        })
        .buffer_unordered(concurrency.max(1));

    const DB_FLUSH_BATCH: usize = 32;
    let mut pending_updates: Vec<TrackDurationUpdate> =
        Vec::with_capacity(total.min(DB_FLUSH_BATCH));
    let mut done = 0usize;
    let mut succeeded = 0usize;
    let mut failed = 0usize;
    while let Some((id, mtime, rel_path, is_local, probed)) = stream.next().await {
        if let Some((dur, sr, ch, br)) = probed {
            if dur.is_finite() && dur > 0.0 {
                pending_updates.push((id, Some(dur), Some(mtime), sr, ch, br));
                succeeded += 1;
            } else {
                if is_local {
                    pending_updates.push((id, None, Some(mtime), None, None, None));
                }
                failed += 1;
            }
        } else {
            // 仅本地文件探测失败时记录 duration_probe_mtime 避免死循环；远程库超时/抖动不永久写死失败标记
            if is_local {
                pending_updates.push((id, None, Some(mtime), None, None, None));
            }
            failed += 1;
        }
        if pending_updates.len() >= DB_FLUSH_BATCH {
            batch_update_track_durations(pool, &pending_updates).await?;
            pending_updates.clear();
        }
        done += 1;
        on_progress(DurationScanProgress {
            total,
            done,
            succeeded,
            failed,
            current_file: Some(rel_path),
        });
    }
    if !pending_updates.is_empty() {
        batch_update_track_durations(pool, &pending_updates).await?;
    }

    Ok((total, succeeded, failed))
}

fn join_url_fragments(base: &str, parts: &[&str]) -> String {
    let mut out = base.trim_end_matches('/').to_string();
    for part in parts {
        let trimmed = part.trim_matches('/');
        if !trimmed.is_empty() {
            out.push('/');
            out.push_str(trimmed);
        }
    }
    out
}

/// 将轨道列表构建为树状结构（兼容 GET /api/tracks/:id 响应格式）
pub fn to_tree(
    cfg: &Config,
    tracks: &[TrackItem],
    work_title: &str,
    work_dir: &str,
    root_folder_name: &str,
) -> Vec<TreeNode> {
    let mut tree: Vec<TreeNode> = Vec::new();

    for track in tracks {
        let folders: Vec<&str> = track
            .subtitle
            .as_deref()
            .unwrap_or("")
            .split(['/', '\\'])
            .filter(|s| !s.is_empty())
            .collect();

        // 递归定位或创建文件夹节点
        let mut current_level = &mut tree;
        let mut parent_rel = String::new();
        for folder_name in &folders {
            let folder_rel = if parent_rel.is_empty() {
                (*folder_name).to_string()
            } else {
                format!("{parent_rel}/{folder_name}")
            };
            let pos = current_level
                .iter()
                .position(|n| n.node_type == "folder" && n.title == *folder_name);
            let idx = match pos {
                Some(i) => i,
                None => {
                    current_level.push(TreeNode {
                        node_type: "folder".to_string(),
                        title: (*folder_name).to_string(),
                        subtitle: None,
                        hash: None,
                        duration: None,
                        work_title: None,
                        media_stream_url: None,
                        media_download_url: None,
                        children: Some(Vec::new()),
                        important: None,
                        rel_path: Some(folder_rel.clone()),
                        size: None,
                        untracked: None,
                        download_url: None,
                        content_url: None,
                    });
                    current_level.len() - 1
                }
            };
            parent_rel = folder_rel;
            current_level = current_level[idx].children.get_or_insert_with(Vec::new);
        }

        let offload_stream_url = join_url_fragments(
            &cfg.offload_stream_path,
            &[
                root_folder_name,
                work_dir,
                track.subtitle.as_deref().unwrap_or(""),
                &track.title,
            ],
        );
        let offload_download_url = join_url_fragments(
            &cfg.offload_download_path,
            &[
                root_folder_name,
                work_dir,
                track.subtitle.as_deref().unwrap_or(""),
                &track.title,
            ],
        );

        let text_stream_url = format!("/api/media/stream/{}", track.hash);
        let media_stream_url = if cfg.offload_media {
            offload_stream_url
        } else {
            format!("/api/media/stream/{}", track.hash)
        };
        let media_download_url = if cfg.offload_media {
            offload_download_url
        } else {
            format!("/api/media/download/{}", track.hash)
        };

        let (node_type, stream_url, duration) = match track.ext.as_str() {
            ".txt" | ".lrc" | ".srt" | ".ass" | ".vtt" => ("text", text_stream_url, None),
            ".jpg" | ".jpeg" | ".png" | ".webp" => ("image", media_stream_url, None),
            ".pdf" => ("other", media_stream_url, None),
            _ => ("audio", media_stream_url, track.duration),
        };

        current_level.push(TreeNode {
            node_type: node_type.to_string(),
            title: track.title.clone(),
            subtitle: track.subtitle.clone(),
            hash: Some(track.hash.clone()),
            duration,
            work_title: Some(work_title.to_string()),
            media_stream_url: Some(stream_url),
            media_download_url: Some(media_download_url),
            children: None,
            important: None,
            rel_path: Some(track.rel_path.clone()),
            size: None,
            untracked: None,
            download_url: None,
            content_url: None,
        });
    }

    tree
}

pub fn natural_sort_tree(tree: &mut [TreeNode]) {
    for node in tree.iter_mut() {
        if node.node_type == "folder" {
            if let Some(children) = node.children.as_mut() {
                natural_sort_tree(children);
            }
        }
    }
    tree.sort_by(|a, b| {
        let a_dir = a.node_type == "folder";
        let b_dir = b.node_type == "folder";
        b_dir
            .cmp(&a_dir)
            .then_with(|| natural_cmp_strings(&a.title, &b.title))
    });
}

fn calc_max_audio_folder(tree: &[TreeNode], mode: &str, re: &Regex) -> (Vec<String>, f64) {
    let mut local_metric = 0.0f64;
    for node in tree.iter().filter(|n| n.node_type != "folder") {
        let joined = match node.subtitle.as_deref() {
            Some(sub) if !sub.is_empty() => format!("{sub}/{}", node.title),
            _ => node.title.clone(),
        };
        if re.is_match(&joined) {
            if mode == "time" {
                local_metric += node.duration.unwrap_or(1.0);
            } else {
                local_metric += 1.0;
            }
        }
    }
    let mut max_val = local_metric;
    let mut best_path: Vec<String> = Vec::new();
    for folder in tree.iter().filter(|n| n.node_type == "folder") {
        if let Some(children) = &folder.children {
            let (mut sub_path, sub_val) = calc_max_audio_folder(children, mode, re);
            if sub_val > max_val {
                max_val = sub_val;
                sub_path.insert(0, folder.title.clone());
                best_path = sub_path;
            }
        }
    }
    (best_path, max_val)
}

pub fn apply_important_folder_flag(tree: &mut [TreeNode], option: &str) {
    if option == "off" {
        return;
    }
    let Some((mode, pattern)) = option.split_once(':') else {
        return;
    };
    if mode != "time" && mode != "count" {
        return;
    }
    let Ok(re) = Regex::new(&format!("(?i){pattern}")) else {
        return;
    };
    let (path_arr, _) = calc_max_audio_folder(tree, mode, &re);
    assign_important_path(tree, &path_arr);
}

fn assign_important_path(tree: &mut [TreeNode], path_arr: &[String]) {
    let Some((first, rest)) = path_arr.split_first() else {
        return;
    };
    for node in tree.iter_mut().filter(|n| n.node_type == "folder") {
        if node.title == *first {
            node.important = Some(true);
            if let Some(children) = node.children.as_mut() {
                assign_important_path(children, rest);
            }
        }
    }
}

#[derive(Clone)]
pub struct ScanFolder {
    pub provider: Arc<dyn FileSystemProvider>,
    pub relative_path: String,
    pub root_folder_name: String,
    pub code: String,
}

impl ScanFolder {
    pub fn to_location(&self) -> WorkLocation {
        WorkLocation {
            provider: self.provider.clone(),
            root_folder_name: self.root_folder_name.clone(),
            work_rel_path: self.relative_path.clone(),
            writable: self.provider.writable(),
        }
    }
}

/// 递归枚举媒体库中的作品文件夹（遵守 scannerMaxRecursionDepth）
pub async fn get_folder_list(
    provider: Arc<dyn FileSystemProvider>,
    max_depth: usize,
) -> AppResult<Vec<ScanFolder>> {
    let mut results = Vec::new();
    let mut stack: Vec<(String, usize)> = vec![(String::new(), 0)];
    while let Some((current, depth)) = stack.pop() {
        let entries = provider.list(&current).await?;
        for entry in entries {
            if !entry.is_dir {
                continue;
            }
            if is_work_folder_name(&entry.name) {
                if let Some(raw_code) = match_work_code(&entry.name) {
                    if let Some(code) = try_normalize_code(&raw_code) {
                        results.push(ScanFolder {
                            provider: provider.clone(),
                            relative_path: entry.rel_path,
                            root_folder_name: provider.name().to_string(),
                            code,
                        });
                    }
                }
            } else if depth + 1 < max_depth {
                stack.push((entry.rel_path, depth + 1));
            }
        }
    }
    Ok(results)
}

/// 规范化封面规格白名单，防止未校验的 `type` 参数引发路径穿越。
pub fn normalize_cover_type(raw: &str) -> Option<&'static str> {
    match raw.trim() {
        "" | "main" => Some("main"),
        "sam" => Some("sam"),
        "240x240" => Some("240x240"),
        "360x360" => Some("360x360"),
        _ => None,
    }
}

pub fn get_cover_path(
    cover_folder_dir: &str,
    work_id: i64,
    cover_type: &str,
    current_using: bool,
) -> PathBuf {
    let safe_type = normalize_cover_type(cover_type).unwrap_or("main");
    let code = id_number_to_code(work_id);
    let tag = if current_using { "" } else { "_origin" };
    Path::new(cover_folder_dir).join(format!("{code}_img_{safe_type}{tag}.jpg"))
}

pub fn delete_cover_images_from_disk(cover_folder_dir: &str, code: &str) {
    for cover_type in ["main", "sam", "240x240", "360x360"] {
        let p = Path::new(cover_folder_dir).join(format!("{code}_img_{cover_type}.jpg"));
        let _ = std::fs::remove_file(p);
    }
}

pub fn get_lost_cover_types(cover_folder_dir: &str, code: &str) -> Vec<&'static str> {
    ["main", "sam", "240x240"]
        .into_iter()
        .filter(|t| {
            let p = Path::new(cover_folder_dir).join(format!("{code}_img_{t}.jpg"));
            !std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() > 0)
        })
        .collect()
}

pub fn clean_legacy_memo_json(memo_raw: Option<&str>) -> Option<Value> {
    let raw = memo_raw?;
    let mut obj = serde_json::from_str::<Value>(raw).ok()?;
    let map = obj.as_object_mut()?;
    let had_legacy = map.contains_key("duration")
        || map.contains_key("mtime")
        || map.contains_key("durationFail");
    if !had_legacy {
        return None;
    }
    map.remove("duration");
    map.remove("mtime");
    map.remove("durationFail");
    Some(obj)
}

pub fn make_light_memo(has_lyric: bool) -> Value {
    json!({ "isContainLyric": has_lyric })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_track_lock_reuses_live_arc_and_prunes_dropped_entries() {
        let work_id = 9_999_001;
        let lock_a = work_track_lock(work_id);
        let lock_b = work_track_lock(work_id);
        assert!(Arc::ptr_eq(&lock_a, &lock_b));
        drop(lock_a);
        drop(lock_b);

        prune_work_track_locks();
        let map = WORK_TRACK_LOCKS.get().expect("locks map initialized");
        let guard = map.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!guard.contains_key(&work_id));
    }

    #[test]
    fn cover_type_allowlist_blocks_path_traversal() {
        assert_eq!(normalize_cover_type(""), Some("main"));
        assert_eq!(normalize_cover_type("main"), Some("main"));
        assert_eq!(normalize_cover_type("sam"), Some("sam"));
        assert_eq!(normalize_cover_type("240x240"), Some("240x240"));
        assert_eq!(normalize_cover_type("360x360"), Some("360x360"));
        assert_eq!(normalize_cover_type("../../etc/passwd"), None);
        assert_eq!(normalize_cover_type("main/../../x"), None);

        let p = get_cover_path("/covers", 123456, "../../etc/passwd", true);
        assert_eq!(p, PathBuf::from("/covers/RJ123456_img_main.jpg"));
    }
}
