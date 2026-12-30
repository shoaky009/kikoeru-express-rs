use crate::error::{AppError, AppResult};
use serde::{Deserialize, Serialize};
use sqlx::{Executor, FromRow, Sqlite, SqlitePool};
use std::collections::HashSet;

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct TrackRow {
    pub id: i64,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
    pub work_id: i64,
    pub seq: i64,
    pub rel_path: String,
    pub ext: String,
    pub file_type: String,
    pub size: i64,
    pub mtime: i64,
    pub duration: Option<f64>,
    pub duration_probe_mtime: Option<i64>,
    pub sample_rate: Option<i64>,
    pub channels: Option<i64>,
    pub bit_rate: Option<i64>,
    pub lufs: Option<f64>,
    pub lufs_updated_at: Option<i64>,
    pub waveform_path: Option<String>,
    pub waveform_format: Option<String>,
    pub waveform_resolution: Option<f64>,
    pub waveform_updated_at: Option<i64>,
    pub transcode: Option<String>,
}

#[derive(Debug, Clone)]
pub struct NewTrackRow {
    pub rel_path: String,
    pub ext: String,
    pub file_type: String,
    pub size: i64,
    pub mtime: i64,
}

#[derive(Debug, Clone)]
pub struct RelPathMapping {
    pub from: String,
    pub to: String,
}

pub fn make_track_hash(work_id: i64, seq: i64) -> String {
    format!("{work_id}/{seq}")
}

pub fn parse_track_hash(hash: &str) -> Option<(i64, i64)> {
    let trimmed = hash.trim();
    let (w, s) = trimmed.split_once('/')?;
    Some((w.parse().ok()?, s.parse().ok()?))
}

pub async fn get_track_rows(pool: &SqlitePool, work_id: i64) -> AppResult<Vec<TrackRow>> {
    let rows = sqlx::query_as::<_, TrackRow>(
        "SELECT id, CAST(created_at AS TEXT) AS created_at, CAST(updated_at AS TEXT) AS updated_at,
                work_id, seq, rel_path, ext, file_type, size,
                CAST(ROUND(mtime) AS INTEGER) AS mtime,
                duration,
                CASE WHEN duration_probe_mtime IS NOT NULL THEN CAST(ROUND(duration_probe_mtime) AS INTEGER) ELSE NULL END AS duration_probe_mtime,
                sample_rate, channels, bit_rate, lufs, lufs_updated_at,
                waveform_path, waveform_format, waveform_resolution, waveform_updated_at,
                CAST(transcode AS TEXT) AS transcode
         FROM t_track
         WHERE work_id = ?
         ORDER BY seq ASC",
    )
    .bind(work_id)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

pub async fn get_track_row(
    pool: &SqlitePool,
    work_id: i64,
    seq: i64,
) -> AppResult<Option<TrackRow>> {
    let row = sqlx::query_as::<_, TrackRow>(
        "SELECT id, CAST(created_at AS TEXT) AS created_at, CAST(updated_at AS TEXT) AS updated_at,
                work_id, seq, rel_path, ext, file_type, size,
                CAST(ROUND(mtime) AS INTEGER) AS mtime,
                duration,
                CASE WHEN duration_probe_mtime IS NOT NULL THEN CAST(ROUND(duration_probe_mtime) AS INTEGER) ELSE NULL END AS duration_probe_mtime,
                sample_rate, channels, bit_rate, lufs, lufs_updated_at,
                waveform_path, waveform_format, waveform_resolution, waveform_updated_at,
                CAST(transcode AS TEXT) AS transcode
         FROM t_track
         WHERE work_id = ? AND seq = ?",
    )
    .bind(work_id)
    .bind(seq)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

pub async fn allocate_and_insert(
    pool: &SqlitePool,
    work_id: i64,
    rows: &[NewTrackRow],
) -> AppResult<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let mut tx = crate::db::begin_write(pool).await?;
    let (current_max, actual_max): (Option<i64>, i64) = sqlx::query_as(
        "SELECT (SELECT track_max_seq FROM t_work WHERE id = ?),
                (SELECT COALESCE(MAX(seq), -1) FROM t_track WHERE work_id = ?)",
    )
    .bind(work_id)
    .bind(work_id)
    .fetch_one(&mut *tx)
    .await?;

    let mut max_seq = current_max.unwrap_or(-1).max(actual_max);
    for row in rows {
        max_seq = max_seq
            .checked_add(1)
            .ok_or_else(|| AppError::conflict("音轨序号已用尽"))?;
        sqlx::query(
            "INSERT INTO t_track (work_id, seq, rel_path, ext, file_type, size, mtime)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(work_id)
        .bind(max_seq)
        .bind(&row.rel_path)
        .bind(&row.ext)
        .bind(&row.file_type)
        .bind(row.size)
        .bind(row.mtime)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query("UPDATE t_work SET track_max_seq = ? WHERE id = ?")
        .bind(max_seq)
        .bind(work_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn update_track_file_meta(
    pool: &SqlitePool,
    id: i64,
    ext: &str,
    file_type: &str,
    size: i64,
    mtime: i64,
    content_changed: bool,
) -> AppResult<()> {
    if content_changed {
        sqlx::query(
            "UPDATE t_track
             SET ext = ?, file_type = ?, size = ?, mtime = ?,
                 duration = NULL, duration_probe_mtime = NULL,
                 lufs = NULL, lufs_updated_at = NULL,
                 waveform_path = NULL, waveform_format = NULL,
                 waveform_resolution = NULL, waveform_updated_at = NULL,
                 transcode = NULL,
                 updated_at = CURRENT_TIMESTAMP
             WHERE id = ?",
        )
        .bind(ext)
        .bind(file_type)
        .bind(size)
        .bind(mtime)
        .bind(id)
        .execute(pool)
        .await?;
    } else {
        sqlx::query(
            "UPDATE t_track
             SET ext = ?, file_type = ?, size = ?, mtime = ?, updated_at = CURRENT_TIMESTAMP
             WHERE id = ?",
        )
        .bind(ext)
        .bind(file_type)
        .bind(size)
        .bind(mtime)
        .bind(id)
        .execute(pool)
        .await?;
    }
    Ok(())
}

pub type TrackDurationUpdate = (
    i64,
    Option<f64>,
    Option<i64>,
    Option<i64>,
    Option<i64>,
    Option<i64>,
);

/// 单事务批量写回轨道时长探测结果，避免每个音轨独立事务提交造成高频 WAL 刷盘。
pub async fn batch_update_track_durations(
    pool: &SqlitePool,
    updates: &[TrackDurationUpdate],
) -> AppResult<()> {
    if updates.is_empty() {
        return Ok(());
    }
    let mut tx = crate::db::begin_write(pool).await?;
    for &update in updates {
        write_track_duration(&mut *tx, update).await?;
    }
    tx.commit().await?;
    Ok(())
}

pub async fn update_track_duration(
    pool: &SqlitePool,
    id: i64,
    duration: Option<f64>,
    probe_mtime: Option<i64>,
    sample_rate: Option<i64>,
    channels: Option<i64>,
    bit_rate: Option<i64>,
) -> AppResult<()> {
    write_track_duration(
        pool,
        (id, duration, probe_mtime, sample_rate, channels, bit_rate),
    )
    .await
}

async fn write_track_duration<'db>(
    executor: impl Executor<'db, Database = Sqlite>,
    update: TrackDurationUpdate,
) -> AppResult<()> {
    let (id, duration, probe_mtime, sample_rate, channels, bit_rate) = update;
    sqlx::query(
        "UPDATE t_track
         SET duration = ?, duration_probe_mtime = ?,
             sample_rate = COALESCE(?, sample_rate),
             channels = COALESCE(?, channels),
             bit_rate = COALESCE(?, bit_rate),
             updated_at = CURRENT_TIMESTAMP
         WHERE id = ? AND (? IS NULL OR mtime = ?)",
    )
    .bind(duration)
    .bind(probe_mtime)
    .bind(sample_rate)
    .bind(channels)
    .bind(bit_rate)
    .bind(id)
    .bind(probe_mtime)
    .bind(probe_mtime)
    .execute(executor)
    .await?;
    Ok(())
}

pub async fn update_track_lufs(
    pool: &SqlitePool,
    work_id: i64,
    seq: i64,
    lufs: f64,
) -> AppResult<()> {
    let now_ms = chrono::Utc::now().timestamp_millis();
    sqlx::query(
        "UPDATE t_track
         SET lufs = ?, lufs_updated_at = ?, updated_at = CURRENT_TIMESTAMP
         WHERE work_id = ? AND seq = ?",
    )
    .bind(lufs)
    .bind(now_ms)
    .bind(work_id)
    .bind(seq)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn update_track_waveform(
    pool: &SqlitePool,
    work_id: i64,
    seq: i64,
    waveform_path: &str,
    format: &str,
    resolution: f64,
) -> AppResult<()> {
    let now_ms = chrono::Utc::now().timestamp_millis();
    sqlx::query(
        "UPDATE t_track
         SET waveform_path = ?, waveform_format = ?, waveform_resolution = ?,
             waveform_updated_at = ?, updated_at = CURRENT_TIMESTAMP
         WHERE work_id = ? AND seq = ?",
    )
    .bind(waveform_path)
    .bind(format)
    .bind(resolution)
    .bind(now_ms)
    .bind(work_id)
    .bind(seq)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn delete_track_rows(pool: &SqlitePool, ids: &[i64]) -> AppResult<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let mut tx = crate::db::begin_write(pool).await?;
    for id in ids {
        sqlx::query("DELETE FROM t_track WHERE id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

fn matches_prefix(rel_path: &str, prefix: &str) -> bool {
    rel_path == prefix
        || rel_path
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn map_rel_path(rel_path: &str, sorted_mappings: &[RelPathMapping]) -> String {
    for m in sorted_mappings {
        if m.from.is_empty() || m.from == m.to {
            continue;
        }
        if matches_prefix(rel_path, &m.from) {
            return format!("{}{}", m.to, &rel_path[m.from.len()..]);
        }
    }
    rel_path.to_string()
}

/// 原地更新 t_track.rel_path 与 t_translate_task.audio_path，保留 seq 和派生缓存
pub async fn apply_work_rel_path_mappings(
    pool: &SqlitePool,
    work_id: i64,
    raw_mappings: &[RelPathMapping],
) -> AppResult<usize> {
    let mut mappings: Vec<RelPathMapping> = raw_mappings
        .iter()
        .filter(|m| !m.from.is_empty() && m.from != m.to)
        .cloned()
        .collect();
    if mappings.is_empty() {
        return Ok(0);
    }
    mappings.sort_by_key(|m| std::cmp::Reverse(m.from.len()));

    let mut tx = crate::db::begin_write(pool).await?;

    let track_rows: Vec<(i64, String)> =
        sqlx::query_as("SELECT id, rel_path FROM t_track WHERE work_id = ?")
            .bind(work_id)
            .fetch_all(&mut *tx)
            .await?;
    let mut changes = Vec::new();
    let mut targets = HashSet::with_capacity(track_rows.len());
    for (id, old_rel) in track_rows {
        let next_rel = map_rel_path(&old_rel, &mappings);
        if next_rel != old_rel {
            changes.push((id, next_rel.clone()));
        }
        if let Some(duplicate) = targets.replace(next_rel) {
            return Err(AppError::conflict(format!("音轨目标路径重复: {duplicate}")));
        }
    }

    for (id, _) in &changes {
        let temp_path = format!("__kikoeru_relmap_tmp__{id}__{}", uuid::Uuid::new_v4());
        sqlx::query("UPDATE t_track SET rel_path = ? WHERE id = ?")
            .bind(temp_path)
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    let mut changed = changes.len();
    for (id, next_rel) in changes {
        sqlx::query("UPDATE t_track SET rel_path = ?, updated_at = CURRENT_TIMESTAMP WHERE id = ?")
            .bind(next_rel)
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }

    let task_rows: Vec<(i64, String)> =
        sqlx::query_as("SELECT id, audio_path FROM t_translate_task WHERE work_id = ?")
            .bind(work_id)
            .fetch_all(&mut *tx)
            .await?;
    for (id, old_rel) in task_rows {
        let next_rel = map_rel_path(&old_rel, &mappings);
        if next_rel != old_rel {
            sqlx::query(
                "UPDATE t_translate_task SET audio_path = ?, updated_at = CURRENT_TIMESTAMP WHERE id = ?",
            )
            .bind(&next_rel)
            .bind(id)
            .execute(&mut *tx)
            .await?;
            changed += 1;
        }
    }

    tx.commit().await?;
    Ok(changed)
}

pub async fn delete_translate_tasks_under(
    pool: &SqlitePool,
    work_id: i64,
    prefixes: &[String],
) -> AppResult<usize> {
    let clean: Vec<String> = prefixes
        .iter()
        .map(|p| p.trim_end_matches('/').to_string())
        .filter(|p| !p.is_empty())
        .collect();
    if clean.is_empty() {
        return Ok(0);
    }
    let rows: Vec<(i64, String)> =
        sqlx::query_as("SELECT id, audio_path FROM t_translate_task WHERE work_id = ?")
            .bind(work_id)
            .fetch_all(pool)
            .await?;
    let mut removed = 0;
    for (id, rel) in rows {
        if clean.iter().any(|p| matches_prefix(&rel, p)) {
            sqlx::query("DELETE FROM t_translate_task WHERE id = ?")
                .bind(id)
                .execute(pool)
                .await?;
            removed += 1;
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::db::create_schema_and_migrate;
    use sqlx::sqlite::SqlitePoolOptions;

    async fn work_with_tracks() -> anyhow::Result<SqlitePool> {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await?;
        create_schema_and_migrate(&pool, &Config::default()).await?;
        sqlx::raw_sql(
            "INSERT INTO t_circle (id, name) VALUES (1, 'Circle');
             INSERT INTO t_work (id, root_folder, dir, title, circle_id, track_max_seq)
             VALUES (1, 'main', 'RJ000001', 'Work', 1, -1);
             INSERT INTO t_track (id, work_id, seq, rel_path, mtime)
             VALUES (1, 1, 0, 'a.mp3', 100), (2, 1, 1, 'b.mp3', 100);",
        )
        .execute(&pool)
        .await?;
        Ok(pool)
    }

    #[tokio::test]
    async fn migration_backfills_only_lagging_track_counters() -> anyhow::Result<()> {
        let pool = work_with_tracks().await?;
        sqlx::raw_sql(
            "INSERT INTO t_work (id, root_folder, dir, title, circle_id, track_max_seq)
             VALUES (2, 'main', 'RJ000002', 'Other', 1, 8);
             INSERT INTO t_track (work_id, seq, rel_path) VALUES (2, 3, 'c.mp3');",
        )
        .execute(&pool)
        .await?;

        create_schema_and_migrate(&pool, &Config::default()).await?;
        let counters: Vec<i64> = sqlx::query_scalar("SELECT track_max_seq FROM t_work ORDER BY id")
            .fetch_all(&pool)
            .await?;
        assert_eq!(counters, [1, 8]);
        Ok(())
    }

    #[tokio::test]
    async fn allocate_and_insert_uses_existing_sequences_when_counter_lags() -> anyhow::Result<()> {
        let pool = work_with_tracks().await?;
        let track = NewTrackRow {
            rel_path: "c.mp3".into(),
            ext: ".mp3".into(),
            file_type: "audio".into(),
            size: 1024,
            mtime: 100,
        };
        allocate_and_insert(&pool, 1, &[track]).await?;

        let result: (i64, i64) = sqlx::query_as(
            "SELECT seq, track_max_seq FROM t_track JOIN t_work ON t_work.id = t_track.work_id
             WHERE rel_path = 'c.mp3'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(result, (2, 2));
        Ok(())
    }

    fn mapping(from: &str, to: &str) -> RelPathMapping {
        RelPathMapping {
            from: from.into(),
            to: to.into(),
        }
    }

    #[tokio::test]
    async fn path_swap_preserves_sequences_and_moves_translation_task() -> anyhow::Result<()> {
        let pool = work_with_tracks().await?;
        sqlx::query("INSERT INTO t_translate_task (work_id, audio_path) VALUES (1, 'a.mp3')")
            .execute(&pool)
            .await?;
        let mappings = [mapping("a.mp3", "b.mp3"), mapping("b.mp3", "a.mp3")];
        let changed = apply_work_rel_path_mappings(&pool, 1, &mappings).await?;

        assert_eq!(changed, 3);
        let rows = get_track_rows(&pool, 1).await?;
        assert_eq!((rows[0].seq, rows[0].rel_path.as_str()), (0, "b.mp3"));
        assert_eq!((rows[1].seq, rows[1].rel_path.as_str()), (1, "a.mp3"));
        let audio_path: String = sqlx::query_scalar("SELECT audio_path FROM t_translate_task")
            .fetch_one(&pool)
            .await?;
        assert_eq!(audio_path, "b.mp3");
        Ok(())
    }

    #[tokio::test]
    async fn duplicate_targets_leave_mapped_and_untouched_tracks_unchanged() -> anyhow::Result<()> {
        let pool = work_with_tracks().await?;
        for mappings in [
            vec![mapping("a.mp3", "b.mp3")],
            vec![mapping("a.mp3", "c.mp3"), mapping("b.mp3", "c.mp3")],
        ] {
            let result = apply_work_rel_path_mappings(&pool, 1, &mappings).await;
            assert!(matches!(result, Err(AppError::Conflict(_))));
            let rows = get_track_rows(&pool, 1).await?;
            assert_eq!(rows[0].rel_path, "a.mp3");
            assert_eq!(rows[1].rel_path, "b.mp3");
        }
        Ok(())
    }

    #[tokio::test]
    async fn batch_update_ignores_stale_probes_but_keeps_current_results() -> anyhow::Result<()> {
        let pool = work_with_tracks().await?;
        update_track_file_meta(&pool, 1, ".mp3", "audio", 2048, 200, true).await?;
        batch_update_track_durations(
            &pool,
            &[
                (1, Some(5.0), Some(100), Some(44100), Some(2), Some(128000)),
                (2, Some(8.0), Some(100), Some(48000), None, None),
            ],
        )
        .await?;

        let rows = get_track_rows(&pool, 1).await?;
        assert_eq!(rows[0].duration, None);
        assert_eq!(rows[0].duration_probe_mtime, None);
        assert_eq!(rows[0].sample_rate, None);
        assert_eq!(rows[0].channels, None);
        assert_eq!(rows[0].bit_rate, None);
        assert_eq!(rows[1].duration, Some(8.0));
        assert_eq!(rows[1].duration_probe_mtime, Some(100));
        assert_eq!(rows[1].sample_rate, Some(48000));
        Ok(())
    }

    #[tokio::test]
    async fn single_update_keeps_unversioned_duration_on_stale_failure() -> anyhow::Result<()> {
        let pool = work_with_tracks().await?;
        update_track_duration(&pool, 1, Some(8.0), None, None, None, None).await?;
        update_track_duration(&pool, 1, None, Some(99), None, None, None).await?;

        let rows = get_track_rows(&pool, 1).await?;
        assert_eq!(rows[0].duration, Some(8.0));
        assert_eq!(rows[0].duration_probe_mtime, None);
        Ok(())
    }
}
