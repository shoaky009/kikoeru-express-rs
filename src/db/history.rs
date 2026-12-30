use crate::config::Config;
use crate::db::works::{hydrate_works, HydrateOptions, WorkOverlay};
use crate::error::AppResult;
use serde_json::Value;
use sqlx::{Row, SqlitePool};
use std::collections::HashMap;

pub async fn get_play_history(
    pool: &SqlitePool,
    cfg: &Config,
    username: &str,
    sort_option: &str,
    limit: i64,
    offset: i64,
) -> AppResult<(Vec<Value>, i64)> {
    let total_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM t_play_histroy h JOIN t_work w ON w.id = h.work_id
         WHERE h.user_name = ?",
    )
    .bind(username)
    .fetch_one(pool)
    .await?;

    let sql = if sort_option.eq_ignore_ascii_case("asc") {
        "SELECT h.work_id, CAST(h.state AS TEXT) AS state, CAST(h.updated_at AS TEXT) AS play_updated_at
         FROM t_play_histroy h
         JOIN t_work w ON w.id = h.work_id
         WHERE h.user_name = ?
         ORDER BY h.updated_at ASC
         LIMIT ? OFFSET ?"
    } else {
        "SELECT h.work_id, CAST(h.state AS TEXT) AS state, CAST(h.updated_at AS TEXT) AS play_updated_at
         FROM t_play_histroy h
         JOIN t_work w ON w.id = h.work_id
         WHERE h.user_name = ?
         ORDER BY h.updated_at DESC
         LIMIT ? OFFSET ?"
    };

    let rows = sqlx::query(sql)
        .bind(username)
        .bind(limit)
        .bind(offset)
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
                ..Default::default()
            },
        );
    }

    let works = hydrate_works(
        pool,
        cfg,
        &work_ids,
        &overlays,
        HydrateOptions { date_only: true },
    )
    .await?;

    Ok((works, total_count))
}

pub async fn update_play_history(
    pool: &SqlitePool,
    username: &str,
    work_id: i64,
    state_json: &str,
) -> AppResult<()> {
    let mut tx = crate::db::begin_write(pool).await?;
    sqlx::query(
        "INSERT OR IGNORE INTO t_play_histroy (user_name, work_id, state) VALUES (?, ?, ?)",
    )
    .bind(username)
    .bind(work_id)
    .bind(state_json)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE t_play_histroy SET state = ?, updated_at = CURRENT_TIMESTAMP
         WHERE user_name = ? AND work_id = ?",
    )
    .bind(state_json)
    .bind(username)
    .bind(work_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn delete_play_history(pool: &SqlitePool, username: &str, work_id: i64) -> AppResult<()> {
    sqlx::query("DELETE FROM t_play_histroy WHERE user_name = ? AND work_id = ?")
        .bind(username)
        .bind(work_id)
        .execute(pool)
        .await?;
    Ok(())
}
