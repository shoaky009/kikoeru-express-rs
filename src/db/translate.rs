use crate::error::{AppError, AppResult};
use crate::id_converter::id_number_to_code;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, QueryBuilder, Sqlite, SqlitePool};

pub const AI_LYRIC_STATUS_PENDING: i64 = 1;
pub const AI_LYRIC_STATUS_TRANSCRIPTING: i64 = 2;
pub const AI_LYRIC_STATUS_SUCCESS: i64 = 3;
pub const AI_LYRIC_STATUS_ERROR: i64 = 4;

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct TranslateTaskRow {
    pub id: i64,
    pub work_id: i64,
    pub audio_path: String,
    pub status: i64,
    pub worker_name: String,
    pub worker_status: String,
    pub title: Option<String>,
}

pub async fn create_translate_task(
    pool: &SqlitePool,
    work_id: i64,
    audio_path: &str,
) -> AppResult<i64> {
    let exists: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM t_translate_task WHERE work_id = ? AND audio_path = ?",
    )
    .bind(work_id)
    .bind(audio_path)
    .fetch_one(pool)
    .await?;
    if exists > 0 {
        let code = id_number_to_code(work_id);
        return Err(AppError::internal(format!(
            "{code} already contain translation task[{audio_path}] in the database."
        )));
    }
    let res = sqlx::query(
        "INSERT INTO t_translate_task (work_id, audio_path, status, worker_name, worker_status, secret)
         VALUES (?, ?, ?, '', '', '')",
    )
    .bind(work_id)
    .bind(audio_path)
    .bind(AI_LYRIC_STATUS_PENDING)
    .execute(pool)
    .await?;
    Ok(res.last_insert_rowid())
}

pub async fn list_translate_tasks(
    pool: &SqlitePool,
    work_id: i64,
    file_name: Option<&str>,
    statuses: &[i64],
    limit: Option<i64>,
    offset: i64,
) -> AppResult<(Vec<TranslateTaskRow>, i64)> {
    let mut count_qb: QueryBuilder<Sqlite> = QueryBuilder::new(
        "SELECT COUNT(*) FROM t_translate_task t LEFT JOIN t_work w ON t.work_id = w.id WHERE 1=1",
    );
    apply_task_filters(&mut count_qb, work_id, file_name, statuses);
    let total: i64 = count_qb.build_query_scalar().fetch_one(pool).await?;

    let mut qb: QueryBuilder<Sqlite> = QueryBuilder::new(
        "SELECT t.id, t.work_id, t.audio_path, t.status, t.worker_name, t.worker_status, w.title
         FROM t_translate_task t
         LEFT JOIN t_work w ON t.work_id = w.id
         WHERE 1=1",
    );
    apply_task_filters(&mut qb, work_id, file_name, statuses);
    qb.push(" ORDER BY t.status ASC, t.updated_at DESC");
    if let Some(lim) = limit {
        qb.push(" LIMIT ")
            .push_bind(lim)
            .push(" OFFSET ")
            .push_bind(offset);
    }

    let rows = qb
        .build_query_as::<TranslateTaskRow>()
        .fetch_all(pool)
        .await?;
    Ok((rows, total))
}

fn apply_task_filters(
    qb: &mut QueryBuilder<Sqlite>,
    work_id: i64,
    file_name: Option<&str>,
    statuses: &[i64],
) {
    if work_id > 0 {
        qb.push(" AND t.work_id = ").push_bind(work_id);
    }
    if let Some(name) = file_name.filter(|s| !s.is_empty()) {
        qb.push(" AND t.audio_path LIKE ")
            .push_bind(format!("%{name}%"));
    }
    if !statuses.is_empty() {
        qb.push(" AND t.status IN (");
        let mut sep = qb.separated(", ");
        for st in statuses {
            sep.push_bind(*st);
        }
        qb.push(")");
    }
}

pub async fn acquire_pending_task(
    pool: &SqlitePool,
    worker_name: &str,
) -> AppResult<Option<(i64, String, String)>> {
    let mut secret_bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut secret_bytes);
    let secret = hex::encode(secret_bytes);

    let mut tx = crate::db::begin_write(pool).await?;
    let next: Option<(i64, String)> = sqlx::query_as(
        "SELECT id, audio_path FROM t_translate_task
         WHERE status = ?
         ORDER BY updated_at ASC
         LIMIT 1",
    )
    .bind(AI_LYRIC_STATUS_PENDING)
    .fetch_optional(&mut *tx)
    .await?;

    let Some((id, audio_path)) = next else {
        tx.commit().await?;
        return Ok(None);
    };

    sqlx::query(
        "UPDATE t_translate_task
         SET status = ?, worker_name = ?, worker_status = 'task acquired', secret = ?, updated_at = CURRENT_TIMESTAMP
         WHERE id = ? AND status = ?",
    )
    .bind(AI_LYRIC_STATUS_TRANSCRIPTING)
    .bind(worker_name)
    .bind(&secret)
    .bind(id)
    .bind(AI_LYRIC_STATUS_PENDING)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    Ok(Some((id, secret, audio_path)))
}

pub async fn update_task_status(
    pool: &SqlitePool,
    id: i64,
    secret: &str,
    worker_status: &str,
) -> AppResult<bool> {
    let res = sqlx::query(
        "UPDATE t_translate_task
         SET worker_status = ?, updated_at = CURRENT_TIMESTAMP
         WHERE id = ? AND secret = ? AND status = ?",
    )
    .bind(worker_status)
    .bind(id)
    .bind(secret)
    .bind(AI_LYRIC_STATUS_TRANSCRIPTING)
    .execute(pool)
    .await?;
    Ok(res.rows_affected() == 1)
}

pub async fn redo_tasks(pool: &SqlitePool, ids: &[i64]) -> AppResult<u64> {
    let mut total = 0u64;
    for id in ids {
        let res = sqlx::query(
            "UPDATE t_translate_task
             SET status = ?, worker_name = '', worker_status = '', secret = '', updated_at = CURRENT_TIMESTAMP
             WHERE id = ?",
        )
        .bind(AI_LYRIC_STATUS_PENDING)
        .bind(id)
        .execute(pool)
        .await?;
        total += res.rows_affected();
    }
    Ok(total)
}
