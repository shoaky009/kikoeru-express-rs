use crate::config::Config;
use crate::db::works::{hydrate_works, HydrateOptions, WorkOverlay};
use crate::error::AppResult;
use serde_json::Value;
use sqlx::{Row, SqlitePool};
use std::collections::HashMap;

#[allow(clippy::too_many_arguments)]
pub async fn update_user_review(
    pool: &SqlitePool,
    username: &str,
    work_id: i64,
    rating: Option<i64>,
    review_text: Option<&str>,
    progress: Option<&str>,
    star_only: bool,
    progress_only: bool,
) -> AppResult<()> {
    let mut tx = crate::db::begin_write(pool).await?;
    if star_only {
        let updated = sqlx::query(
            "UPDATE t_review SET rating = ?, updated_at = CURRENT_TIMESTAMP
             WHERE user_name = ? AND work_id = ?",
        )
        .bind(rating)
        .bind(username)
        .bind(work_id)
        .execute(&mut *tx)
        .await?;
        if updated.rows_affected() == 0 {
            sqlx::query(
                "INSERT OR IGNORE INTO t_review (user_name, work_id, rating) VALUES (?, ?, ?)",
            )
            .bind(username)
            .bind(work_id)
            .bind(rating)
            .execute(&mut *tx)
            .await?;
        }
    } else if progress_only {
        let updated = sqlx::query(
            "UPDATE t_review SET progress = ?, updated_at = CURRENT_TIMESTAMP
             WHERE user_name = ? AND work_id = ?",
        )
        .bind(progress)
        .bind(username)
        .bind(work_id)
        .execute(&mut *tx)
        .await?;
        if updated.rows_affected() == 0 {
            sqlx::query(
                "INSERT OR IGNORE INTO t_review (user_name, work_id, progress) VALUES (?, ?, ?)",
            )
            .bind(username)
            .bind(work_id)
            .bind(progress)
            .execute(&mut *tx)
            .await?;
        }
    } else {
        let updated = sqlx::query(
            "UPDATE t_review SET rating = ?, review_text = ?, progress = ?, updated_at = CURRENT_TIMESTAMP
             WHERE user_name = ? AND work_id = ?",
        )
        .bind(rating)
        .bind(review_text)
        .bind(progress)
        .bind(username)
        .bind(work_id)
        .execute(&mut *tx)
        .await?;
        if updated.rows_affected() == 0 {
            sqlx::query(
                "INSERT OR IGNORE INTO t_review (user_name, work_id, rating, review_text, progress)
                 VALUES (?, ?, ?, ?, ?)",
            )
            .bind(username)
            .bind(work_id)
            .bind(rating)
            .bind(review_text)
            .bind(progress)
            .execute(&mut *tx)
            .await?;
        }
    }
    tx.commit().await?;
    Ok(())
}

pub async fn delete_user_review(pool: &SqlitePool, username: &str, work_id: i64) -> AppResult<()> {
    sqlx::query("DELETE FROM t_review WHERE user_name = ? AND work_id = ?")
        .bind(username)
        .bind(work_id)
        .execute(pool)
        .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn get_works_with_reviews(
    pool: &SqlitePool,
    cfg: &Config,
    username: &str,
    limit: i64,
    offset: i64,
    order_by: &str,
    sort_option: &str,
    filter: Option<&str>,
) -> AppResult<(Vec<Value>, i64)> {
    let dir = if sort_option.eq_ignore_ascii_case("asc") {
        "ASC"
    } else {
        "DESC"
    };

    let order_expr = match order_by {
        "updated_at" | "review_updated_at" => "r.updated_at",
        "rating" | "userRating" => "r.rating",
        "release" => "w.release",
        "dl_count" => "w.dl_count",
        "price" => "w.price",
        "rate_average_2dp" => "w.rate_average_2dp",
        "review_count" => "w.review_count",
        "id" => "w.id",
        "created_at" => "w.created_at",
        "nsfw" => "w.nsfw",
        "total_duration" => {
            "(SELECT COALESCE(SUM(duration), 0) FROM t_track WHERE t_track.work_id = w.id)"
        }
        _ => "w.release",
    };

    let total_count: i64 = if let Some(prog) = filter {
        sqlx::query_scalar(
            "SELECT COUNT(*) FROM t_review r JOIN t_work w ON w.id = r.work_id
             WHERE r.user_name = ? AND r.progress = ?",
        )
        .bind(username)
        .bind(prog)
        .fetch_one(pool)
        .await?
    } else {
        sqlx::query_scalar(
            "SELECT COUNT(*) FROM t_review r JOIN t_work w ON w.id = r.work_id
             WHERE r.user_name = ?",
        )
        .bind(username)
        .fetch_one(pool)
        .await?
    };

    let sql = if filter.is_some() {
        format!(
            "SELECT w.id AS work_id, r.rating, r.review_text, r.progress,
                    CAST(r.updated_at AS TEXT) AS review_updated_at, r.user_name,
                    CAST(h.state AS TEXT) AS state,
                    CAST(h.updated_at AS TEXT) AS play_updated_at
             FROM t_review r
             JOIN t_work w ON w.id = r.work_id
             LEFT JOIN t_play_histroy h ON h.work_id = w.id AND h.user_name = r.user_name
             WHERE r.user_name = ? AND r.progress = ?
             ORDER BY {order_expr} {dir}, w.release DESC, w.id DESC
             LIMIT ? OFFSET ?"
        )
    } else {
        format!(
            "SELECT w.id AS work_id, r.rating, r.review_text, r.progress,
                    CAST(r.updated_at AS TEXT) AS review_updated_at, r.user_name,
                    CAST(h.state AS TEXT) AS state,
                    CAST(h.updated_at AS TEXT) AS play_updated_at
             FROM t_review r
             JOIN t_work w ON w.id = r.work_id
             LEFT JOIN t_play_histroy h ON h.work_id = w.id AND h.user_name = r.user_name
             WHERE r.user_name = ?
             ORDER BY {order_expr} {dir}, w.release DESC, w.id DESC
             LIMIT ? OFFSET ?"
        )
    };

    let rows = if let Some(prog) = filter {
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(username)
            .bind(prog)
            .bind(limit)
            .bind(offset)
            .fetch_all(pool)
            .await?
    } else {
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(username)
            .bind(limit)
            .bind(offset)
            .fetch_all(pool)
            .await?
    };

    let mut work_ids = Vec::with_capacity(rows.len());
    let mut overlays = HashMap::new();
    for row in rows {
        let wid: i64 = row.get("work_id");
        work_ids.push(wid);
        overlays.insert(
            wid,
            WorkOverlay {
                user_rating: row.try_get("rating").ok().flatten(),
                review_text: row.try_get("review_text").ok().flatten(),
                progress: row.try_get("progress").ok().flatten(),
                review_updated_at: row.try_get("review_updated_at").ok().flatten(),
                user_name: row.try_get("user_name").ok().flatten(),
                state_json: row.try_get("state").ok().flatten(),
                play_updated_at: row.try_get("play_updated_at").ok().flatten(),
                include_state_fields: true,
                playlist_position: None,
                added_at: None,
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
