use crate::config::Config;
use crate::db::works::{hydrate_works, HydrateOptions, WorkOverlay};
use crate::error::{AppError, AppResult};
use serde_json::{json, Value};
use sqlx::{Row, SqlitePool};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use unicode_normalization::UnicodeNormalization;

pub const MAX_ADD_WORKS_PER_REQUEST: usize = 100;

#[derive(Debug, Clone)]
pub struct PlaylistRecord {
    pub id: i64,
    pub user_name: String,
    pub name: String,
    pub description: String,
    pub cover_file: Option<String>,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
    pub work_count: i64,
    pub cover_work_id: Option<i64>,
    pub contains_work: Option<bool>,
}

impl PlaylistRecord {
    pub fn to_json(&self) -> Value {
        let cover_type = if self.cover_file.is_some() {
            "custom"
        } else if self.cover_work_id.is_some() {
            "work"
        } else {
            "none"
        };
        let cover_version = self
            .cover_file
            .as_deref()
            .and_then(|p| Path::new(p).file_name())
            .and_then(|n| n.to_str())
            .map(String::from);

        let mut obj = serde_json::Map::new();
        obj.insert("id".into(), json!(self.id));
        obj.insert("name".into(), json!(self.name));
        obj.insert("description".into(), json!(self.description));
        obj.insert("workCount".into(), json!(self.work_count));
        obj.insert("coverWorkId".into(), json!(self.cover_work_id));
        obj.insert("coverType".into(), json!(cover_type));
        obj.insert("coverVersion".into(), json!(cover_version));
        obj.insert("createdAt".into(), json!(self.created_at));
        obj.insert("updatedAt".into(), json!(self.updated_at));
        if let Some(contains) = self.contains_work {
            obj.insert("containsWork".into(), json!(contains));
        }
        Value::Object(obj)
    }
}

pub fn normalize_playlist_name(raw: &str) -> AppResult<(String, String)> {
    let name: String = raw.trim().nfc().collect();
    let char_len = name.chars().count();
    if char_len == 0 || char_len > 64 {
        return Err(AppError::bad_request("播放列表名称不能为空或过长"));
    }
    let name_key = name.to_lowercase();
    if name_key.is_empty() || name_key.chars().count() > 128 {
        return Err(AppError::bad_request("播放列表名称不能为空或过长"));
    }
    Ok((name, name_key))
}

pub fn normalize_playlist_description(raw: Option<&str>) -> AppResult<String> {
    let Some(text) = raw else {
        return Ok(String::new());
    };
    let desc: String = text.trim().nfc().collect();
    if desc.chars().count() > 500 {
        return Err(AppError::bad_request("播放列表描述过长"));
    }
    Ok(desc)
}

fn row_to_playlist(row: &sqlx::sqlite::SqliteRow, with_contains: bool) -> PlaylistRecord {
    PlaylistRecord {
        id: row.get("id"),
        user_name: row.get("user_name"),
        name: row.get("name"),
        description: row
            .try_get::<Option<String>, _>("description")
            .ok()
            .flatten()
            .unwrap_or_default(),
        cover_file: row
            .try_get::<Option<String>, _>("cover_file")
            .ok()
            .flatten(),
        created_at: row
            .try_get::<Option<String>, _>("created_at")
            .ok()
            .flatten(),
        updated_at: row
            .try_get::<Option<String>, _>("updated_at")
            .ok()
            .flatten(),
        work_count: row.try_get::<i64, _>("workCount").unwrap_or(0),
        cover_work_id: row.try_get::<Option<i64>, _>("coverWorkId").ok().flatten(),
        contains_work: if with_contains {
            Some(row.try_get::<i64, _>("containsWork").unwrap_or(0) != 0)
        } else {
            None
        },
    }
}

pub async fn list_playlists(
    pool: &SqlitePool,
    username: &str,
    work_id: Option<i64>,
) -> AppResult<Vec<PlaylistRecord>> {
    if let Some(wid) = work_id {
        let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM t_work WHERE id = ?")
            .bind(wid)
            .fetch_one(pool)
            .await?;
        if exists == 0 {
            return Err(AppError::not_found("作品不存在"));
        }
    }

    let rows = if let Some(wid) = work_id {
        sqlx::query(
            "SELECT p.id, p.user_name, p.name, p.description, p.cover_file,
                    CAST(p.created_at AS TEXT) AS created_at,
                    CAST(p.updated_at AS TEXT) AS updated_at,
                    COALESCE(pc.workCount, 0) AS workCount,
                    (SELECT pw2.work_id FROM r_playlist_work pw2
                     WHERE pw2.playlist_id = p.id
                     ORDER BY pw2.position ASC, pw2.added_at ASC, pw2.work_id ASC LIMIT 1) AS coverWorkId,
                    EXISTS (SELECT 1 FROM r_playlist_work pwm WHERE pwm.playlist_id = p.id AND pwm.work_id = ?) AS containsWork
             FROM t_playlist p
             LEFT JOIN (SELECT playlist_id, COUNT(work_id) AS workCount FROM r_playlist_work GROUP BY playlist_id) pc
               ON pc.playlist_id = p.id
             WHERE p.user_name = ?
             ORDER BY p.updated_at DESC, p.id DESC",
        )
        .bind(wid)
        .bind(username)
        .fetch_all(pool)
        .await?
    } else {
        sqlx::query(
            "SELECT p.id, p.user_name, p.name, p.description, p.cover_file,
                    CAST(p.created_at AS TEXT) AS created_at,
                    CAST(p.updated_at AS TEXT) AS updated_at,
                    COALESCE(pc.workCount, 0) AS workCount,
                    (SELECT pw2.work_id FROM r_playlist_work pw2
                     WHERE pw2.playlist_id = p.id
                     ORDER BY pw2.position ASC, pw2.added_at ASC, pw2.work_id ASC LIMIT 1) AS coverWorkId
             FROM t_playlist p
             LEFT JOIN (SELECT playlist_id, COUNT(work_id) AS workCount FROM r_playlist_work GROUP BY playlist_id) pc
               ON pc.playlist_id = p.id
             WHERE p.user_name = ?
             ORDER BY p.updated_at DESC, p.id DESC",
        )
        .bind(username)
        .fetch_all(pool)
        .await?
    };

    Ok(rows
        .iter()
        .map(|r| row_to_playlist(r, work_id.is_some()))
        .collect())
}

pub async fn get_playlist(
    pool: &SqlitePool,
    username: &str,
    playlist_id: i64,
) -> AppResult<Option<PlaylistRecord>> {
    let row = sqlx::query(
        "SELECT p.id, p.user_name, p.name, p.description, p.cover_file,
                CAST(p.created_at AS TEXT) AS created_at,
                CAST(p.updated_at AS TEXT) AS updated_at,
                COALESCE(pc.workCount, 0) AS workCount,
                (SELECT pw2.work_id FROM r_playlist_work pw2
                 WHERE pw2.playlist_id = p.id
                 ORDER BY pw2.position ASC, pw2.added_at ASC, pw2.work_id ASC LIMIT 1) AS coverWorkId
         FROM t_playlist p
         LEFT JOIN (SELECT playlist_id, COUNT(work_id) AS workCount FROM r_playlist_work GROUP BY playlist_id) pc
           ON pc.playlist_id = p.id
         WHERE p.user_name = ? AND p.id = ?",
    )
    .bind(username)
    .bind(playlist_id)
    .fetch_optional(pool)
    .await?;

    Ok(row.as_ref().map(|r| row_to_playlist(r, false)))
}

pub async fn get_playlist_works(
    pool: &SqlitePool,
    cfg: &Config,
    username: &str,
    playlist_id: i64,
) -> AppResult<Vec<Value>> {
    let exists: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM t_playlist WHERE id = ? AND user_name = ?")
            .bind(playlist_id)
            .bind(username)
            .fetch_one(pool)
            .await?;
    if exists == 0 {
        return Err(AppError::not_found("播放列表不存在"));
    }

    let rows = sqlx::query(
        "SELECT pw.work_id, pw.position AS playlistPosition, CAST(pw.added_at AS TEXT) AS addedAt,
                CAST(h.state AS TEXT) AS state, CAST(h.updated_at AS TEXT) AS play_updated_at
         FROM r_playlist_work pw
         JOIN t_work w ON w.id = pw.work_id
         LEFT JOIN t_play_histroy h ON h.work_id = pw.work_id AND h.user_name = ?
         WHERE pw.playlist_id = ?
         ORDER BY pw.position ASC, pw.added_at ASC, pw.work_id ASC",
    )
    .bind(username)
    .bind(playlist_id)
    .fetch_all(pool)
    .await?;

    let mut work_ids = Vec::with_capacity(rows.len());
    let mut overlays = HashMap::new();
    for row in rows {
        let wid: i64 = row.get("work_id");
        work_ids.push(wid);
        overlays.insert(
            wid,
            WorkOverlay {
                state_json: row.try_get("state").ok().flatten(),
                play_updated_at: row.try_get("play_updated_at").ok().flatten(),
                include_state_fields: true,
                playlist_position: row.try_get("playlistPosition").ok(),
                added_at: row.try_get("addedAt").ok().flatten(),
                ..Default::default()
            },
        );
    }

    hydrate_works(
        pool,
        cfg,
        &work_ids,
        &overlays,
        HydrateOptions { date_only: true },
    )
    .await
}

pub async fn create_playlist(
    pool: &SqlitePool,
    username: &str,
    raw_name: &str,
    raw_desc: Option<&str>,
) -> AppResult<PlaylistRecord> {
    let (name, name_key) = normalize_playlist_name(raw_name)?;
    let description = normalize_playlist_description(raw_desc)?;

    let dup: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM t_playlist WHERE user_name = ? AND name_key = ?")
            .bind(username)
            .bind(&name_key)
            .fetch_one(pool)
            .await?;
    if dup > 0 {
        return Err(AppError::conflict("已有同名播放列表"));
    }

    let res = sqlx::query(
        "INSERT INTO t_playlist (user_name, name, name_key, description, cover_file)
         VALUES (?, ?, ?, ?, NULL)",
    )
    .bind(username)
    .bind(&name)
    .bind(&name_key)
    .bind(&description)
    .execute(pool)
    .await
    .map_err(|e| {
        if e.to_string().contains("UNIQUE") {
            AppError::conflict("已有同名播放列表")
        } else {
            AppError::Database(e)
        }
    })?;

    get_playlist(pool, username, res.last_insert_rowid())
        .await?
        .ok_or_else(|| AppError::internal("创建播放列表失败"))
}

pub async fn update_playlist(
    pool: &SqlitePool,
    username: &str,
    playlist_id: i64,
    raw_name: Option<&str>,
    raw_desc: Option<&str>,
) -> AppResult<PlaylistRecord> {
    let existing = get_playlist(pool, username, playlist_id)
        .await?
        .ok_or_else(|| AppError::not_found("播放列表不存在"))?;

    if raw_name.is_none() && raw_desc.is_none() {
        return Err(AppError::bad_request("没有需要更新的字段"));
    }

    let (next_name, next_key) = if let Some(rn) = raw_name {
        let (n, k) = normalize_playlist_name(rn)?;
        let conflict: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM t_playlist WHERE user_name = ? AND name_key = ? AND id != ?",
        )
        .bind(username)
        .bind(&k)
        .bind(playlist_id)
        .fetch_one(pool)
        .await?;
        if conflict > 0 {
            return Err(AppError::conflict("已有同名播放列表"));
        }
        (n, k)
    } else {
        let k = existing
            .name
            .trim()
            .nfc()
            .collect::<String>()
            .to_lowercase();
        (existing.name.clone(), k)
    };

    let next_desc = if let Some(rd) = raw_desc {
        normalize_playlist_description(Some(rd))?
    } else {
        existing.description
    };

    sqlx::query(
        "UPDATE t_playlist
         SET name = ?, name_key = ?, description = ?, updated_at = CURRENT_TIMESTAMP
         WHERE id = ? AND user_name = ?",
    )
    .bind(&next_name)
    .bind(&next_key)
    .bind(&next_desc)
    .bind(playlist_id)
    .bind(username)
    .execute(pool)
    .await
    .map_err(|e| {
        if e.to_string().contains("UNIQUE") {
            AppError::conflict("已有同名播放列表")
        } else {
            AppError::Database(e)
        }
    })?;

    get_playlist(pool, username, playlist_id)
        .await?
        .ok_or_else(|| AppError::not_found("播放列表不存在"))
}

pub async fn delete_playlist(
    pool: &SqlitePool,
    username: &str,
    playlist_id: i64,
) -> AppResult<Option<String>> {
    let existing = get_playlist(pool, username, playlist_id)
        .await?
        .ok_or_else(|| AppError::not_found("播放列表不存在"))?;
    sqlx::query("DELETE FROM t_playlist WHERE id = ? AND user_name = ?")
        .bind(playlist_id)
        .bind(username)
        .execute(pool)
        .await?;
    Ok(existing.cover_file)
}

pub async fn add_works_to_playlist(
    pool: &SqlitePool,
    username: &str,
    playlist_id: i64,
    raw_work_ids: &[i64],
) -> AppResult<(Vec<i64>, Vec<i64>)> {
    let mut work_ids = Vec::new();
    let mut seen = HashSet::new();
    for &id in raw_work_ids {
        if seen.insert(id) {
            work_ids.push(id);
        }
    }
    if work_ids.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }

    let mut tx = crate::db::begin_write(pool).await?;
    let exists: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM t_playlist WHERE id = ? AND user_name = ?")
            .bind(playlist_id)
            .bind(username)
            .fetch_one(&mut *tx)
            .await?;
    if exists == 0 {
        return Err(AppError::not_found("播放列表不存在"));
    }

    let mut invalid = Vec::new();
    for &wid in &work_ids {
        let found: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM t_work WHERE id = ?")
            .bind(wid)
            .fetch_one(&mut *tx)
            .await?;
        if found == 0 {
            invalid.push(wid);
        }
    }
    if !invalid.is_empty() {
        return Err(AppError::BadRequestExtra(
            "作品不存在".to_string(),
            json!({ "invalidWorkIds": invalid }),
        ));
    }

    let existing_rows: Vec<i64> =
        sqlx::query_scalar("SELECT work_id FROM r_playlist_work WHERE playlist_id = ?")
            .bind(playlist_id)
            .fetch_all(&mut *tx)
            .await?;
    let existing_set: HashSet<i64> = existing_rows.into_iter().collect();

    let mut added = Vec::new();
    let mut skipped = Vec::new();
    for wid in work_ids {
        if existing_set.contains(&wid) {
            skipped.push(wid);
        } else {
            added.push(wid);
        }
    }

    if !added.is_empty() {
        let max_pos: Option<i64> =
            sqlx::query_scalar("SELECT MAX(position) FROM r_playlist_work WHERE playlist_id = ?")
                .bind(playlist_id)
                .fetch_one(&mut *tx)
                .await?;
        let start_pos = max_pos.unwrap_or(-1) + 1;
        for (next_pos, &wid) in (start_pos..).zip(added.iter()) {
            sqlx::query(
                "INSERT INTO r_playlist_work (playlist_id, work_id, position) VALUES (?, ?, ?)",
            )
            .bind(playlist_id)
            .bind(wid)
            .bind(next_pos)
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query(
            "UPDATE t_playlist SET updated_at = CURRENT_TIMESTAMP WHERE id = ? AND user_name = ?",
        )
        .bind(playlist_id)
        .bind(username)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok((added, skipped))
}

pub async fn remove_work_from_playlist(
    pool: &SqlitePool,
    username: &str,
    playlist_id: i64,
    work_id: i64,
) -> AppResult<bool> {
    let mut tx = crate::db::begin_write(pool).await?;
    let exists: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM t_playlist WHERE id = ? AND user_name = ?")
            .bind(playlist_id)
            .bind(username)
            .fetch_one(&mut *tx)
            .await?;
    if exists == 0 {
        return Err(AppError::not_found("播放列表不存在"));
    }
    let res = sqlx::query("DELETE FROM r_playlist_work WHERE playlist_id = ? AND work_id = ?")
        .bind(playlist_id)
        .bind(work_id)
        .execute(&mut *tx)
        .await?;
    if res.rows_affected() > 0 {
        sqlx::query(
            "UPDATE t_playlist SET updated_at = CURRENT_TIMESTAMP WHERE id = ? AND user_name = ?",
        )
        .bind(playlist_id)
        .bind(username)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(res.rows_affected() > 0)
}

pub async fn reorder_playlist_works(
    pool: &SqlitePool,
    username: &str,
    playlist_id: i64,
    ordered_ids: &[i64],
) -> AppResult<()> {
    let unique: HashSet<i64> = ordered_ids.iter().copied().collect();
    if unique.len() != ordered_ids.len() {
        return Err(AppError::conflict("排序列表与当前作品不一致"));
    }

    let mut tx = crate::db::begin_write(pool).await?;
    let exists: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM t_playlist WHERE id = ? AND user_name = ?")
            .bind(playlist_id)
            .bind(username)
            .fetch_one(&mut *tx)
            .await?;
    if exists == 0 {
        return Err(AppError::not_found("播放列表不存在"));
    }

    let current: Vec<i64> =
        sqlx::query_scalar("SELECT work_id FROM r_playlist_work WHERE playlist_id = ?")
            .bind(playlist_id)
            .fetch_all(&mut *tx)
            .await?;
    let current_set: HashSet<i64> = current.into_iter().collect();
    if current_set != unique {
        return Err(AppError::conflict("排序列表与当前作品不一致"));
    }

    for (idx, &wid) in ordered_ids.iter().enumerate() {
        sqlx::query(
            "UPDATE r_playlist_work SET position = ? WHERE playlist_id = ? AND work_id = ?",
        )
        .bind(idx as i64)
        .bind(playlist_id)
        .bind(wid)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query(
        "UPDATE t_playlist SET updated_at = CURRENT_TIMESTAMP WHERE id = ? AND user_name = ?",
    )
    .bind(playlist_id)
    .bind(username)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(())
}

pub async fn set_playlist_cover(
    pool: &SqlitePool,
    username: &str,
    playlist_id: i64,
    cover_file: Option<&str>,
) -> AppResult<(PlaylistRecord, Option<String>)> {
    let existing = get_playlist(pool, username, playlist_id)
        .await?
        .ok_or_else(|| AppError::not_found("播放列表不存在"))?;

    sqlx::query(
        "UPDATE t_playlist SET cover_file = ?, updated_at = CURRENT_TIMESTAMP
         WHERE id = ? AND user_name = ?",
    )
    .bind(cover_file)
    .bind(playlist_id)
    .bind(username)
    .execute(pool)
    .await?;

    let updated = get_playlist(pool, username, playlist_id)
        .await?
        .ok_or_else(|| AppError::not_found("播放列表不存在"))?;
    Ok((updated, existing.cover_file))
}

pub async fn get_playlist_cover(
    pool: &SqlitePool,
    username: &str,
    playlist_id: i64,
) -> AppResult<Option<String>> {
    let existing = get_playlist(pool, username, playlist_id)
        .await?
        .ok_or_else(|| AppError::not_found("播放列表不存在"))?;
    Ok(existing.cover_file)
}
