pub mod history;
pub mod playlists;
pub mod reviews;
pub mod search;
pub mod tracks;
pub mod translate;
pub mod users;
pub mod works;

use crate::auth::hash_password;
use crate::config::Config;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{Row, SqlitePool};
use std::fs;
use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

const STATIC_METADATA_VIEW_SQL: &str = r#"
CREATE VIEW staticMetadata AS
WITH
workWithVa AS (
  SELECT
    r_va_work.work_id AS va_work_id,
    json_group_array(t_va.name) AS vaNames,
    json_group_array(t_va.id) AS vaIds
  FROM r_va_work
  JOIN t_va ON r_va_work.va_id = t_va.id
  GROUP BY r_va_work.work_id
),
workWithIllustrator AS (
  SELECT
    r_illustrator_work.work_id AS illustrator_work_id,
    json_group_array(t_illustrator.name) AS illustratorNames,
    json_group_array(t_illustrator.id) AS illustratorIds
  FROM r_illustrator_work
  JOIN t_illustrator ON r_illustrator_work.illustrator_id = t_illustrator.id
  GROUP BY r_illustrator_work.work_id
),
workWithTag AS (
  SELECT
    r_tag_work.work_id AS tag_work_id,
    json_group_array(t_tag.name) AS tagNames,
    json_group_array(t_tag.id) AS tagIds
  FROM r_tag_work
  JOIN t_tag ON r_tag_work.tag_id = t_tag.id
  GROUP BY r_tag_work.work_id
),
relatedWorks AS (
  SELECT
    stw.original_work_id AS source_original_work_id,
    json_group_array(stw.id) AS related_work_ids,
    json_group_array(stw.title) AS related_work_titles
  FROM t_work AS stw
  WHERE stw.original_work_id IS NOT NULL
  GROUP BY stw.original_work_id
)
SELECT
  t_work.id,
  t_work.created_at,
  t_work.updated_at,
  t_work.title,
  t_work.circle_id,
  t_circle.name,
  t_work.nsfw,
  t_work.release,
  json_object('id', t_work.circle_id, 'name', t_circle.name) AS circleObj,
  t_work.dl_count,
  t_work.price,
  t_work.review_count,
  t_work.rate_count,
  t_work.rate_average_2dp,
  t_work.rate_count_detail,
  t_work.rank,
  t_work.lyric_status,
  t_work.original_work_id,
  t_work.memo,
  t_work.root_folder,
  (SELECT COALESCE(SUM(t_track.duration), 0) FROM t_track WHERE t_track.work_id = t_work.id) AS total_duration,
  relatedWorks.related_work_ids,
  relatedWorks.related_work_titles,
  workWithVa.vaNames,
  workWithVa.vaIds,
  workWithIllustrator.illustratorNames,
  workWithIllustrator.illustratorIds,
  workWithTag.tagNames,
  workWithTag.tagIds
FROM t_work
LEFT JOIN workWithVa ON workWithVa.va_work_id = t_work.id
LEFT JOIN workWithIllustrator ON workWithIllustrator.illustrator_work_id = t_work.id
LEFT JOIN workWithTag ON workWithTag.tag_work_id = t_work.id
LEFT JOIN t_circle ON t_circle.id = t_work.circle_id
LEFT JOIN relatedWorks ON relatedWorks.source_original_work_id = t_work.original_work_id;
"#;

pub async fn init_database(cfg: &Config) -> anyhow::Result<SqlitePool> {
    let db_dir = Path::new(&cfg.database_folder_dir);
    fs::create_dir_all(db_dir)?;
    fs::create_dir_all(&cfg.audio_cache_folder_dir)?;
    fs::create_dir_all(&cfg.lyric_folder_dir)?;
    fs::create_dir_all(&cfg.cover_folder_dir)?;

    let sqlite_path = db_dir.join("db.sqlite3");
    let db_url = format!("sqlite://{}?mode=rwc", sqlite_path.to_string_lossy());

    let connect_options = SqliteConnectOptions::from_str(&db_url)?
        .create_if_missing(true)
        .foreign_keys(true)
        .synchronous(SqliteSynchronous::Normal)
        .busy_timeout(Duration::from_millis(cfg.db_busy_timeout.max(5000)))
        .statement_cache_capacity(32)
        .pragma("cache_size", "-2000")
        .pragma("temp_store", "FILE")
        .pragma("mmap_size", "0")
        .pragma("wal_autocheckpoint", "1000");

    let pool = SqlitePoolOptions::new()
        .max_connections(6)
        .min_connections(1)
        .idle_timeout(Duration::from_secs(60))
        .max_lifetime(Duration::from_secs(600))
        .connect_with(connect_options)
        .await?;

    // WAL 模式是持久化在库头部的全局属性，仅在启动初始化时设置一次，
    // 避免连接池后续懒建新连接时并发执行 `PRAGMA journal_mode = WAL` 触发 SQLITE_BUSY。
    sqlx::query("PRAGMA journal_mode = WAL")
        .execute(&pool)
        .await?;

    create_schema_and_migrate(&pool, cfg).await?;
    repair_legacy_data(&pool).await?;

    Ok(pool)
}

/// 开启 SQLite 写事务（`BEGIN IMMEDIATE`）。
///
/// 在 SQLite WAL 模式下，默认的 `BEGIN`（`DEFERRED`）若先 `SELECT` 再写入，
/// 期间有并发连接提交写入时会直接报 `SQLITE_BUSY_SNAPSHOT`（code 5）而不等待 `busy_timeout`。
/// `BEGIN IMMEDIATE` 在事务伊始即按 `busy_timeout` 排队获取写锁，彻底消除读写升级冲突。
pub async fn begin_write(pool: &SqlitePool) -> sqlx::Result<sqlx::Transaction<'_, sqlx::Sqlite>> {
    pool.begin_with("BEGIN IMMEDIATE").await
}

/// 在扫描或批量任务结束后截断 WAL 并收缩空闲连接的 SQLite 页缓存，降低常驻内存。
pub async fn reclaim_db_memory(pool: &SqlitePool) {
    if let Err(err) = sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
        .execute(pool)
        .await
    {
        tracing::debug!(%err, "SQLite wal_checkpoint(TRUNCATE) 跳过");
    }

    let idle_count = pool.num_idle().max(1);
    let mut held = Vec::with_capacity(idle_count);
    for _ in 0..idle_count {
        let Some(mut conn) = pool.try_acquire() else {
            break;
        };
        let _ = sqlx::query("PRAGMA shrink_memory")
            .execute(&mut *conn)
            .await;
        held.push(conn);
    }
    drop(held);
}

async fn create_schema_and_migrate(pool: &SqlitePool, cfg: &Config) -> anyhow::Result<()> {
    // 1. 先建表（不在此处建涉及迁移补列的索引，避免老版本库缺少列时建索引失败）
    let table_statements = [
        r#"CREATE TABLE IF NOT EXISTS t_circle (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name VARCHAR(255) NOT NULL
        )"#,
        r#"CREATE TABLE IF NOT EXISTS t_work (
            id BIGINT PRIMARY KEY,
            created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
            updated_at DATETIME DEFAULT CURRENT_TIMESTAMP,
            root_folder VARCHAR(255) NOT NULL,
            dir VARCHAR(255) NOT NULL,
            title VARCHAR(255) NOT NULL,
            circle_id INTEGER NOT NULL,
            nsfw BOOLEAN,
            release VARCHAR(255),
            dl_count INTEGER,
            price INTEGER,
            review_count INTEGER,
            rate_count INTEGER,
            rate_average_2dp FLOAT,
            rate_count_detail TEXT,
            rank TEXT,
            lyric_status VARCHAR(255) NOT NULL DEFAULT '',
            original_work_id BIGINT NOT NULL DEFAULT 0,
            memo JSON,
            is_custom_meta INTEGER DEFAULT 0,
            track_max_seq INTEGER NOT NULL DEFAULT -1,
            FOREIGN KEY (circle_id) REFERENCES t_circle(id)
        )"#,
        r#"CREATE TABLE IF NOT EXISTS t_track (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
            updated_at DATETIME DEFAULT CURRENT_TIMESTAMP,
            work_id BIGINT NOT NULL DEFAULT 0,
            seq INTEGER NOT NULL DEFAULT 0,
            rel_path VARCHAR(255) NOT NULL DEFAULT '',
            ext VARCHAR(255) NOT NULL DEFAULT '',
            file_type VARCHAR(255) NOT NULL DEFAULT 'unknown',
            size BIGINT NOT NULL DEFAULT 0,
            mtime BIGINT NOT NULL DEFAULT 0,
            duration FLOAT,
            duration_probe_mtime BIGINT,
            sample_rate INTEGER,
            channels INTEGER,
            bit_rate INTEGER,
            lufs FLOAT,
            lufs_updated_at BIGINT,
            waveform_path VARCHAR(255),
            waveform_format VARCHAR(255),
            waveform_resolution FLOAT,
            waveform_updated_at BIGINT,
            transcode JSON,
            UNIQUE (work_id, seq),
            UNIQUE (work_id, rel_path),
            FOREIGN KEY (work_id) REFERENCES t_work(id) ON DELETE CASCADE
        )"#,
        r#"CREATE TABLE IF NOT EXISTS t_tag (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name VARCHAR(255) NOT NULL
        )"#,
        r#"CREATE TABLE IF NOT EXISTS t_va (
            id VARCHAR(255) PRIMARY KEY,
            name VARCHAR(255) NOT NULL
        )"#,
        r#"CREATE TABLE IF NOT EXISTS t_illustrator (
            id VARCHAR(255) PRIMARY KEY,
            name VARCHAR(255) NOT NULL
        )"#,
        r#"CREATE TABLE IF NOT EXISTS r_tag_work (
            tag_id INTEGER,
            work_id BIGINT,
            PRIMARY KEY (tag_id, work_id),
            FOREIGN KEY (tag_id) REFERENCES t_tag(id),
            FOREIGN KEY (work_id) REFERENCES t_work(id)
        )"#,
        r#"CREATE TABLE IF NOT EXISTS r_va_work (
            va_id VARCHAR(255),
            work_id BIGINT,
            PRIMARY KEY (va_id, work_id),
            FOREIGN KEY (va_id) REFERENCES t_va(id) ON UPDATE CASCADE ON DELETE CASCADE,
            FOREIGN KEY (work_id) REFERENCES t_work(id) ON UPDATE CASCADE ON DELETE CASCADE
        )"#,
        r#"CREATE TABLE IF NOT EXISTS r_illustrator_work (
            illustrator_id VARCHAR(255) NOT NULL,
            work_id BIGINT NOT NULL,
            PRIMARY KEY (illustrator_id, work_id),
            FOREIGN KEY (illustrator_id) REFERENCES t_illustrator(id) ON UPDATE CASCADE ON DELETE CASCADE,
            FOREIGN KEY (work_id) REFERENCES t_work(id) ON UPDATE CASCADE ON DELETE CASCADE
        )"#,
        r#"CREATE TABLE IF NOT EXISTS t_user (
            name VARCHAR(255) PRIMARY KEY,
            password VARCHAR(255) NOT NULL,
            "group" VARCHAR(255) NOT NULL
        )"#,
        r#"CREATE TABLE IF NOT EXISTS t_playlist (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            user_name VARCHAR(255) NOT NULL,
            name VARCHAR(64) NOT NULL,
            name_key VARCHAR(128) NOT NULL,
            description TEXT,
            cover_file VARCHAR(255),
            created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
            updated_at DATETIME DEFAULT CURRENT_TIMESTAMP,
            FOREIGN KEY (user_name) REFERENCES t_user(name) ON DELETE CASCADE,
            UNIQUE (user_name, name_key)
        )"#,
        r#"CREATE TABLE IF NOT EXISTS r_playlist_work (
            playlist_id INTEGER NOT NULL,
            work_id BIGINT NOT NULL,
            position INTEGER NOT NULL DEFAULT 0,
            added_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
            PRIMARY KEY (playlist_id, work_id),
            FOREIGN KEY (playlist_id) REFERENCES t_playlist(id) ON DELETE CASCADE,
            FOREIGN KEY (work_id) REFERENCES t_work(id) ON DELETE CASCADE
        )"#,
        r#"CREATE TABLE IF NOT EXISTS t_review (
            user_name VARCHAR(255) NOT NULL,
            work_id BIGINT NOT NULL,
            rating INTEGER,
            review_text VARCHAR(255),
            created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
            updated_at DATETIME DEFAULT CURRENT_TIMESTAMP,
            progress VARCHAR(255),
            PRIMARY KEY (user_name, work_id),
            FOREIGN KEY (user_name) REFERENCES t_user(name) ON DELETE CASCADE,
            FOREIGN KEY (work_id) REFERENCES t_work(id) ON DELETE CASCADE
        )"#,
        r#"CREATE TABLE IF NOT EXISTS t_play_histroy (
            user_name VARCHAR(255) NOT NULL,
            work_id BIGINT NOT NULL,
            created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
            updated_at DATETIME DEFAULT CURRENT_TIMESTAMP,
            state JSON NOT NULL,
            PRIMARY KEY (user_name, work_id),
            FOREIGN KEY (user_name) REFERENCES t_user(name) ON DELETE CASCADE,
            FOREIGN KEY (work_id) REFERENCES t_work(id) ON DELETE CASCADE
        )"#,
        r#"CREATE TABLE IF NOT EXISTS t_translate_task (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
            updated_at DATETIME DEFAULT CURRENT_TIMESTAMP,
            work_id BIGINT NOT NULL DEFAULT 0,
            audio_path VARCHAR(255) NOT NULL DEFAULT '',
            status INTEGER NOT NULL DEFAULT 0,
            worker_name VARCHAR(255) NOT NULL DEFAULT '',
            worker_status VARCHAR(255) NOT NULL DEFAULT '',
            secret VARCHAR(255) NOT NULL DEFAULT '',
            FOREIGN KEY (work_id) REFERENCES t_work(id)
        )"#,
    ];

    for sql in table_statements {
        sqlx::query(sql).execute(pool).await?;
    }

    // 2. 幂等补列：兼容挂载较老版本的 db.sqlite3（必须在建索引与视图之前完成）
    ensure_column(
        pool,
        "t_work",
        "lyric_status",
        "VARCHAR(255) NOT NULL DEFAULT ''",
    )
    .await?;
    ensure_column(
        pool,
        "t_work",
        "original_work_id",
        "BIGINT NOT NULL DEFAULT 0",
    )
    .await?;
    ensure_column(pool, "t_work", "memo", "JSON").await?;
    ensure_column(pool, "t_work", "is_custom_meta", "INTEGER DEFAULT 0").await?;
    ensure_column(
        pool,
        "t_work",
        "track_max_seq",
        "INTEGER NOT NULL DEFAULT -1",
    )
    .await?;
    ensure_column(pool, "t_track", "created_at", "DATETIME").await?;
    ensure_column(pool, "t_track", "updated_at", "DATETIME").await?;
    ensure_column(pool, "t_track", "duration_probe_mtime", "BIGINT").await?;
    ensure_column(pool, "t_review", "progress", "VARCHAR(255)").await?;
    ensure_column(pool, "t_playlist", "cover_file", "VARCHAR(255)").await?;

    // 3. 历史数据回填（原版 migration 20240404152007 & 20261017120000）+ REAL mtime 规范化
    {
        let mut tx = begin_write(pool).await?;
        let backfilled = sqlx::query(
            "UPDATE t_work SET original_work_id = id WHERE original_work_id IS NULL OR original_work_id = 0",
        )
        .execute(&mut *tx)
        .await?;
        if backfilled.rows_affected() > 0 {
            tracing::info!(
                "已为 {} 条旧库作品回填 original_work_id = id",
                backfilled.rows_affected()
            );
        }
        sqlx::query(
            "UPDATE t_work
             SET track_max_seq = MAX(
                 COALESCE(track_max_seq, -1),
                 COALESCE((SELECT MAX(seq) FROM t_track WHERE t_track.work_id = t_work.id), -1)
             )
             WHERE EXISTS (SELECT 1 FROM t_track WHERE t_track.work_id = t_work.id)",
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE t_track SET mtime = CAST(ROUND(mtime) AS INTEGER) WHERE typeof(mtime) = 'real'",
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE t_track SET duration_probe_mtime = CAST(ROUND(duration_probe_mtime) AS INTEGER)
             WHERE duration_probe_mtime IS NOT NULL AND typeof(duration_probe_mtime) = 'real'",
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
    }

    // 4. 在补列与回填完成后创建全部索引
    let index_statements = [
        r#"CREATE INDEX IF NOT EXISTS t_work_index
            ON t_work (circle_id, release, dl_count, review_count, price, rate_average_2dp)"#,
        r#"CREATE INDEX IF NOT EXISTS t_work_release_id_idx
            ON t_work (release DESC, id DESC)"#,
        r#"CREATE INDEX IF NOT EXISTS t_work_original_work_id_idx
            ON t_work (original_work_id)"#,
        r#"CREATE INDEX IF NOT EXISTS t_work_root_folder_idx
            ON t_work (root_folder)"#,
        r#"CREATE INDEX IF NOT EXISTS t_track_work_type ON t_track (work_id, file_type)"#,
        r#"CREATE INDEX IF NOT EXISTS t_track_work_duration_idx ON t_track (work_id, duration)"#,
        r#"CREATE INDEX IF NOT EXISTS r_tag_work_work_id_idx ON r_tag_work (work_id)"#,
        r#"CREATE INDEX IF NOT EXISTS r_va_work_work_id_idx ON r_va_work (work_id)"#,
        r#"CREATE INDEX IF NOT EXISTS r_illustrator_work_work_id_idx ON r_illustrator_work (work_id)"#,
        r#"CREATE INDEX IF NOT EXISTS t_playlist_user_updated ON t_playlist (user_name, updated_at)"#,
        r#"CREATE INDEX IF NOT EXISTS r_playlist_work_pos ON r_playlist_work (playlist_id, position)"#,
        r#"CREATE INDEX IF NOT EXISTS r_playlist_work_work ON r_playlist_work (work_id)"#,
    ];
    for sql in index_statements {
        sqlx::query(sql).execute(pool).await?;
    }

    // 5. 重建 staticMetadata 视图以包含画师和 total_duration
    sqlx::query("DROP VIEW IF EXISTS staticMetadata")
        .execute(pool)
        .await?;
    sqlx::query(STATIC_METADATA_VIEW_SQL).execute(pool).await?;

    // 6. 确保内置管理员账号存在
    let admin_exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM t_user WHERE name = 'admin'")
        .fetch_one(pool)
        .await?;
    if admin_exists == 0 {
        let admin_pw = hash_password("admin", &cfg.md5secret);
        sqlx::query("INSERT OR IGNORE INTO t_user (name, password, \"group\") VALUES ('admin', ?, 'administrator')")
            .bind(admin_pw)
            .execute(pool)
            .await?;
    }

    Ok(())
}

async fn ensure_column(
    pool: &SqlitePool,
    table: &str,
    column: &str,
    definition: &str,
) -> anyhow::Result<()> {
    let pragma = format!("PRAGMA table_info({table})");
    let rows = sqlx::query(sqlx::AssertSqlSafe(pragma))
        .fetch_all(pool)
        .await?;
    let exists = rows
        .iter()
        .any(|r| r.try_get::<String, _>("name").ok().as_deref() == Some(column));
    if !exists {
        let alter = format!("ALTER TABLE {table} ADD COLUMN {column} {definition}");
        sqlx::query(sqlx::AssertSqlSafe(alter))
            .execute(pool)
            .await?;
        tracing::info!("已为旧库补齐列 {table}.{column}");
    }
    Ok(())
}

fn parse_timestamp_ms(val: Option<&str>) -> i64 {
    let Some(s) = val.map(str::trim).filter(|s| !s.is_empty()) else {
        return 0;
    };
    if let Ok(num) = s.parse::<i64>() {
        return num;
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s) {
        return dt.timestamp_millis();
    }
    for fmt in [
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d",
    ] {
        if let Ok(ndt) = chrono::NaiveDateTime::parse_from_str(s, fmt) {
            return ndt.and_utc().timestamp_millis();
        }
    }
    if let Ok(nd) = chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        if let Some(ndt) = nd.and_hms_opt(0, 0, 0) {
            return ndt.and_utc().timestamp_millis();
        }
    }
    0
}

async fn repair_legacy_data(pool: &SqlitePool) -> anyhow::Result<()> {
    // 1. 修复自定义社团 circle id=0 历史 bug
    if let Some(row) = sqlx::query("SELECT id, name FROM t_circle WHERE id = 0")
        .fetch_optional(pool)
        .await?
    {
        let name: String = row.get("name");
        if let Some(same) =
            sqlx::query("SELECT id FROM t_circle WHERE name = ? AND id != 0 LIMIT 1")
                .bind(&name)
                .fetch_optional(pool)
                .await?
        {
            let same_id: i64 = same.get("id");
            let mut tx = begin_write(pool).await?;
            sqlx::query("UPDATE t_work SET circle_id = ? WHERE circle_id = 0")
                .bind(same_id)
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM t_circle WHERE id = 0")
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            tracing::info!("已修复 circle id=0 历史数据");
        }
    }

    // 2. 修复旧库 t_review.work_id 为 "12345.0" 的重复行（与原版一致按 updated_at 逐字段合并，绝不丢数据）
    let bad_rows = sqlx::query(
        "SELECT user_name, CAST(work_id AS TEXT) AS raw_work_id, rating, review_text, progress,
                CAST(created_at AS TEXT) AS created_at, CAST(updated_at AS TEXT) AS updated_at
         FROM t_review WHERE CAST(work_id AS TEXT) LIKE '%.0'",
    )
    .fetch_all(pool)
    .await?;

    let mut fixed = 0usize;
    for row in bad_rows {
        let user_name: String = row.get("user_name");
        let raw_work_id: String = row.get("raw_work_id");
        let canonical = raw_work_id.trim_end_matches(".0").to_string();
        if canonical == raw_work_id || canonical.is_empty() {
            continue;
        }
        let bad_rating: Option<i64> = row.try_get("rating").ok().flatten();
        let bad_text: Option<String> = row.try_get("review_text").ok().flatten();
        let bad_progress: Option<String> = row.try_get("progress").ok().flatten();
        let bad_created: Option<String> = row.try_get("created_at").ok().flatten();
        let bad_updated: Option<String> = row.try_get("updated_at").ok().flatten();

        let mut tx = begin_write(pool).await?;
        let existing = sqlx::query(
            "SELECT rating, review_text, progress,
                    CAST(created_at AS TEXT) AS created_at, CAST(updated_at AS TEXT) AS updated_at
             FROM t_review
             WHERE user_name = ? AND CAST(work_id AS TEXT) = ?
             LIMIT 1",
        )
        .bind(&user_name)
        .bind(&canonical)
        .fetch_optional(&mut *tx)
        .await?;

        match existing {
            None => {
                sqlx::query(
                    "UPDATE t_review SET work_id = ?
                     WHERE user_name = ? AND CAST(work_id AS TEXT) = ?",
                )
                .bind(&canonical)
                .bind(&user_name)
                .bind(&raw_work_id)
                .execute(&mut *tx)
                .await?;
            }
            Some(ex) => {
                let ex_rating: Option<i64> = ex.try_get("rating").ok().flatten();
                let ex_text: Option<String> = ex.try_get("review_text").ok().flatten();
                let ex_progress: Option<String> = ex.try_get("progress").ok().flatten();
                let ex_created: Option<String> = ex.try_get("created_at").ok().flatten();
                let ex_updated: Option<String> = ex.try_get("updated_at").ok().flatten();

                let bad_newer = parse_timestamp_ms(bad_updated.as_deref())
                    >= parse_timestamp_ms(ex_updated.as_deref());
                let (merged_rating, merged_text, merged_progress, merged_created, merged_updated) =
                    if bad_newer {
                        (
                            bad_rating.or(ex_rating),
                            bad_text.or(ex_text),
                            bad_progress.or(ex_progress),
                            ex_created.or(bad_created),
                            bad_updated.or(ex_updated),
                        )
                    } else {
                        (
                            ex_rating.or(bad_rating),
                            ex_text.or(bad_text),
                            ex_progress.or(bad_progress),
                            bad_created.or(ex_created),
                            ex_updated.or(bad_updated),
                        )
                    };

                sqlx::query(
                    "DELETE FROM t_review
                     WHERE user_name = ? AND CAST(work_id AS TEXT) IN (?, ?)",
                )
                .bind(&user_name)
                .bind(&raw_work_id)
                .bind(&canonical)
                .execute(&mut *tx)
                .await?;

                sqlx::query(
                    "INSERT INTO t_review (user_name, work_id, rating, review_text, progress, created_at, updated_at)
                     VALUES (?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(&user_name)
                .bind(&canonical)
                .bind(merged_rating)
                .bind(merged_text)
                .bind(merged_progress)
                .bind(merged_created)
                .bind(merged_updated)
                .execute(&mut *tx)
                .await?;
            }
        }
        tx.commit().await?;
        fixed += 1;
    }

    if fixed > 0 {
        tracing::info!("已安全合并修复 t_review 旧版 work_id 重复行: {fixed} 条");
    }

    Ok(())
}

/// 测试用内存/临时库初始化
#[cfg(test)]
pub async fn init_test_db(cfg: &Config) -> anyhow::Result<SqlitePool> {
    init_database(cfg).await
}
