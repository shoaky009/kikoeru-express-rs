use crate::config::Config;
use crate::error::{AppError, AppResult};
use crate::id_converter::{is_valid_work_id, max_custom_number, min_custom_number, name_to_uuid};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::{FromRow, QueryBuilder, Row, Sqlite, SqlitePool};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IdName {
    pub id: i64,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UuidName {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RateCountDetail {
    pub review_point: i64,
    pub count: i64,
    pub ratio: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RankItem {
    pub term: String,
    pub category: String,
    pub rank: i64,
    pub rank_date: String,
}

/// 作品入库/更新统一结构（供 scraper、scanner、custom work 共用）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkMetadataInput {
    pub id: i64,
    #[serde(default)]
    pub root_folder_name: String,
    #[serde(default)]
    pub dir: String,
    pub title: String,
    pub circle: IdName,
    pub nsfw: bool,
    pub release: String,
    pub dl_count: i64,
    pub price: i64,
    pub review_count: i64,
    pub rate_count: i64,
    pub rate_average_2dp: f64,
    pub rate_count_detail: Value,
    pub rank: Option<Value>,
    #[serde(default)]
    pub lyric_status: String,
    pub original_work_id: i64,
    #[serde(default)]
    pub tags: Vec<IdName>,
    #[serde(default)]
    pub vas: Vec<UuidName>,
    /// 新增：画师列表（UUID v5 id + name）
    #[serde(default)]
    pub illustrators: Vec<UuidName>,
    #[serde(default)]
    pub translation_lang: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct UpdateWorkOptions {
    pub include_va: bool,
    pub include_illustrators: bool,
    pub include_tags: bool,
    pub purge_tags: bool,
    pub refresh_all: bool,
    pub include_nsfw: bool,
    /// 当备用抓取源缺少 original_work_id 字段时，保留数据库中的原值
    pub preserve_original_work_id: bool,
}

#[derive(Debug, Clone, Default)]
pub struct WorkOverlay {
    pub user_rating: Option<i64>,
    pub review_text: Option<String>,
    pub progress: Option<String>,
    pub review_updated_at: Option<String>,
    pub user_name: Option<String>,
    pub state_json: Option<String>,
    pub play_updated_at: Option<String>,
    pub include_state_fields: bool,
    pub playlist_position: Option<i64>,
    pub added_at: Option<String>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct HydrateOptions {
    pub date_only: bool,
}

#[derive(Debug, FromRow)]
struct WorkBaseRow {
    id: i64,
    created_at: Option<String>,
    updated_at: Option<String>,
    title: String,
    circle_id: i64,
    circle_name: Option<String>,
    nsfw: Option<bool>,
    release: Option<String>,
    dl_count: Option<i64>,
    price: Option<i64>,
    review_count: Option<i64>,
    rate_count: Option<i64>,
    rate_average_2dp: Option<f64>,
    rate_count_detail: Option<String>,
    rank: Option<String>,
    lyric_status: String,
    original_work_id: i64,
    root_folder: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct LabelCountRow {
    pub id: Value,
    pub name: String,
    pub count: i64,
}

fn date_only_str(ts: &str) -> String {
    ts.get(..10).unwrap_or(ts).to_string()
}

/// 批量水合作品数据：替代全表聚合的 staticMetadata 视图，先分页取 ID 再批量查关联表，
/// 输出字段与 kikoeru-express `normalize()` 100% 兼容，并新增 `illustrators` 数组。
pub async fn hydrate_works(
    pool: &SqlitePool,
    cfg: &Config,
    work_ids: &[i64],
    overlays: &HashMap<i64, WorkOverlay>,
    options: HydrateOptions,
) -> AppResult<Vec<Value>> {
    if work_ids.is_empty() {
        return Ok(Vec::new());
    }

    // 1. 查作品主行 + 社团名
    let mut qb: QueryBuilder<Sqlite> = QueryBuilder::new(
        "SELECT w.id, CAST(w.created_at AS TEXT) AS created_at, CAST(w.updated_at AS TEXT) AS updated_at,
                w.title, w.circle_id, c.name AS circle_name, w.nsfw, w.release,
                w.dl_count, w.price, w.review_count, w.rate_count, w.rate_average_2dp,
                w.rate_count_detail, w.rank, w.lyric_status, w.original_work_id, w.root_folder
         FROM t_work w
         LEFT JOIN t_circle c ON c.id = w.circle_id
         WHERE w.id IN (",
    );
    let mut sep = qb.separated(", ");
    for id in work_ids {
        sep.push_bind(*id);
    }
    qb.push(")");
    let base_rows = qb.build_query_as::<WorkBaseRow>().fetch_all(pool).await?;
    let base_map: HashMap<i64, WorkBaseRow> = base_rows.into_iter().map(|r| (r.id, r)).collect();

    // 2. 批量查总时长
    let mut dur_qb: QueryBuilder<Sqlite> = QueryBuilder::new(
        "SELECT work_id, COALESCE(SUM(duration), 0.0) AS total_duration
         FROM t_track WHERE work_id IN (",
    );
    let mut sep = dur_qb.separated(", ");
    for id in work_ids {
        sep.push_bind(*id);
    }
    dur_qb.push(") GROUP BY work_id");
    let dur_rows: Vec<(i64, f64)> = dur_qb.build_query_as().fetch_all(pool).await?;
    let dur_map: HashMap<i64, f64> = dur_rows.into_iter().collect();

    // 3. 批量查 VAs
    let mut va_qb: QueryBuilder<Sqlite> = QueryBuilder::new(
        "SELECT r.work_id, v.id, v.name
         FROM r_va_work r JOIN t_va v ON v.id = r.va_id
         WHERE r.work_id IN (",
    );
    let mut sep = va_qb.separated(", ");
    for id in work_ids {
        sep.push_bind(*id);
    }
    va_qb.push(")");
    let va_rows: Vec<(i64, String, String)> = va_qb.build_query_as().fetch_all(pool).await?;
    let mut va_map: HashMap<i64, Vec<Value>> = HashMap::new();
    for (wid, vid, vname) in va_rows {
        va_map
            .entry(wid)
            .or_default()
            .push(json!({ "id": vid, "name": vname }));
    }

    // 4. 批量查 Illustrators（新增）
    let mut ill_qb: QueryBuilder<Sqlite> = QueryBuilder::new(
        "SELECT r.work_id, i.id, i.name
         FROM r_illustrator_work r JOIN t_illustrator i ON i.id = r.illustrator_id
         WHERE r.work_id IN (",
    );
    let mut sep = ill_qb.separated(", ");
    for id in work_ids {
        sep.push_bind(*id);
    }
    ill_qb.push(")");
    let ill_rows: Vec<(i64, String, String)> = ill_qb.build_query_as().fetch_all(pool).await?;
    let mut ill_map: HashMap<i64, Vec<Value>> = HashMap::new();
    for (wid, iid, iname) in ill_rows {
        ill_map
            .entry(wid)
            .or_default()
            .push(json!({ "id": iid, "name": iname }));
    }

    // 5. 批量查 Tags
    let mut tag_qb: QueryBuilder<Sqlite> = QueryBuilder::new(
        "SELECT r.work_id, t.id, t.name
         FROM r_tag_work r JOIN t_tag t ON t.id = r.tag_id
         WHERE r.work_id IN (",
    );
    let mut sep = tag_qb.separated(", ");
    for id in work_ids {
        sep.push_bind(*id);
    }
    tag_qb.push(")");
    let tag_rows: Vec<(i64, i64, String)> = tag_qb.build_query_as().fetch_all(pool).await?;
    let mut tag_map: HashMap<i64, Vec<Value>> = HashMap::new();
    for (wid, tid, tname) in tag_rows {
        tag_map
            .entry(wid)
            .or_default()
            .push(json!({ "id": tid, "name": tname }));
    }

    // 6. 批量查关联作品（同 original_work_id）
    let orig_ids: Vec<i64> = base_map
        .values()
        .map(|r| r.original_work_id)
        .collect::<std::collections::HashSet<_>>()
        .into_iter()
        .collect();
    let mut related_map: HashMap<i64, Vec<Value>> = HashMap::new();
    if !orig_ids.is_empty() {
        let mut rel_qb: QueryBuilder<Sqlite> = QueryBuilder::new(
            "SELECT original_work_id, id, title FROM t_work WHERE original_work_id IN (",
        );
        let mut sep = rel_qb.separated(", ");
        for oid in &orig_ids {
            sep.push_bind(*oid);
        }
        rel_qb.push(")");
        let rel_rows: Vec<(i64, i64, String)> = rel_qb.build_query_as().fetch_all(pool).await?;
        for (oid, rid, rtitle) in rel_rows {
            related_map
                .entry(oid)
                .or_default()
                .push(json!({ "id": rid, "name": rtitle }));
        }
    }

    // 7. 按传入 work_ids 顺序零拷贝组装归一化 JSON
    let mut base_map = base_map;
    let mut out = Vec::with_capacity(work_ids.len());
    for wid in work_ids {
        let Some(row) = base_map.remove(wid) else {
            continue;
        };
        let circle_name = row.circle_name.unwrap_or_default();
        let rate_count_detail: Value = row
            .rate_count_detail
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_else(|| json!([]));
        let rank: Value = row
            .rank
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or(Value::Null);
        let total_duration = dur_map.get(wid).copied().unwrap_or(0.0);
        let updated_at = row.updated_at.as_deref().map(|ts| {
            if options.date_only {
                date_only_str(ts)
            } else {
                ts.to_string()
            }
        });

        let mut obj = Map::with_capacity(32);
        obj.insert("id".to_string(), json!(row.id));
        obj.insert("created_at".to_string(), json!(row.created_at));
        obj.insert("updated_at".to_string(), json!(updated_at));
        obj.insert("title".to_string(), json!(row.title));
        obj.insert("circle_id".to_string(), json!(row.circle_id));
        obj.insert("name".to_string(), json!(&circle_name));
        obj.insert("nsfw".to_string(), json!(row.nsfw.unwrap_or(false)));
        obj.insert(
            "release".to_string(),
            json!(row.release.as_deref().unwrap_or("")),
        );
        obj.insert("dl_count".to_string(), json!(row.dl_count.unwrap_or(0)));
        obj.insert("price".to_string(), json!(row.price.unwrap_or(0)));
        obj.insert(
            "review_count".to_string(),
            json!(row.review_count.unwrap_or(0)),
        );
        obj.insert("rate_count".to_string(), json!(row.rate_count.unwrap_or(0)));
        obj.insert(
            "rate_average_2dp".to_string(),
            json!(row.rate_average_2dp.unwrap_or(0.0)),
        );
        obj.insert("rate_count_detail".to_string(), rate_count_detail);
        obj.insert("rank".to_string(), rank);
        obj.insert("lyric_status".to_string(), json!(row.lyric_status));
        obj.insert("original_work_id".to_string(), json!(row.original_work_id));
        obj.insert(
            "remote".to_string(),
            json!(cfg.is_remote_root_folder(&row.root_folder)),
        );
        obj.insert("root_folder".to_string(), json!(row.root_folder));
        obj.insert(
            "circle".to_string(),
            json!({ "id": row.circle_id, "name": circle_name }),
        );
        obj.insert(
            "vas".to_string(),
            Value::Array(va_map.remove(wid).unwrap_or_default()),
        );
        obj.insert(
            "illustrators".to_string(),
            Value::Array(ill_map.remove(wid).unwrap_or_default()),
        );
        obj.insert(
            "tags".to_string(),
            Value::Array(tag_map.remove(wid).unwrap_or_default()),
        );
        obj.insert(
            "relatedWorks".to_string(),
            Value::Array(
                related_map
                    .get(&row.original_work_id)
                    .cloned()
                    .unwrap_or_default(),
            ),
        );
        obj.insert(
            "memo".to_string(),
            json!({ "totalDuration": total_duration }),
        );

        if let Some(ov) = overlays.get(wid) {
            obj.insert("userRating".to_string(), json!(ov.user_rating));
            if ov.review_text.is_some()
                || ov.progress.is_some()
                || ov.review_updated_at.is_some()
                || ov.user_name.is_some()
            {
                obj.insert("review_text".to_string(), json!(ov.review_text));
                obj.insert("progress".to_string(), json!(ov.progress));
                obj.insert("review_updated_at".to_string(), json!(ov.review_updated_at));
                obj.insert("user_name".to_string(), json!(ov.user_name));
            }
            if ov.include_state_fields {
                let parsed_state = ov
                    .state_json
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                    .unwrap_or(Value::Null);
                obj.insert("state".to_string(), parsed_state);
                let play_date = ov.play_updated_at.as_deref().map(date_only_str);
                obj.insert("play_updated_at".to_string(), json!(play_date));
            }
            if let Some(pos) = ov.playlist_position {
                obj.insert("playlistPosition".to_string(), json!(pos));
            }
            if let Some(ref added) = ov.added_at {
                obj.insert("addedAt".to_string(), json!(added));
            }
        }

        out.push(Value::Object(obj));
    }

    Ok(out)
}

pub async fn get_work_metadata(
    pool: &SqlitePool,
    cfg: &Config,
    id: i64,
    username: &str,
) -> AppResult<Value> {
    let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM t_work WHERE id = ?")
        .bind(id)
        .fetch_one(pool)
        .await?;
    if exists == 0 {
        return Err(AppError::not_found(format!(
            "There is no work with id {id} in the database."
        )));
    }

    let review_row = sqlx::query(
        "SELECT rating, review_text, progress, CAST(updated_at AS TEXT) AS updated_at, user_name
         FROM t_review WHERE user_name = ? AND work_id = ?",
    )
    .bind(username)
    .bind(id)
    .fetch_optional(pool)
    .await?;

    let history_row = sqlx::query(
        "SELECT CAST(state AS TEXT) AS state, CAST(updated_at AS TEXT) AS play_updated_at
         FROM t_play_histroy WHERE user_name = ? AND work_id = ?",
    )
    .bind(username)
    .bind(id)
    .fetch_optional(pool)
    .await?;

    let mut ov = WorkOverlay {
        include_state_fields: true,
        ..Default::default()
    };
    if let Some(r) = review_row {
        ov.user_rating = r.try_get("rating").ok().flatten();
        ov.review_text = r.try_get("review_text").ok().flatten();
        ov.progress = r.try_get("progress").ok().flatten();
        ov.review_updated_at = r.try_get("updated_at").ok().flatten();
        ov.user_name = r.try_get("user_name").ok().flatten();
    }
    if let Some(h) = history_row {
        ov.state_json = h.try_get("state").ok().flatten();
        ov.play_updated_at = h.try_get("play_updated_at").ok().flatten();
    }

    let mut overlays = HashMap::new();
    overlays.insert(id, ov);
    let mut list = hydrate_works(pool, cfg, &[id], &overlays, HydrateOptions::default()).await?;
    list.pop().ok_or_else(|| {
        AppError::not_found(format!("There is no work with id {id} in the database."))
    })
}

pub async fn insert_work_metadata(pool: &SqlitePool, work: &WorkMetadataInput) -> AppResult<()> {
    let mut tx = crate::db::begin_write(pool).await?;

    sqlx::query("INSERT OR IGNORE INTO t_circle (id, name) VALUES (?, ?)")
        .bind(work.circle.id)
        .bind(&work.circle.name)
        .execute(&mut *tx)
        .await?;

    let rate_detail_str =
        serde_json::to_string(&work.rate_count_detail).unwrap_or_else(|_| "[]".into());
    let rank_str = work.rank.as_ref().and_then(|v| {
        if v.is_null() {
            None
        } else {
            serde_json::to_string(v).ok()
        }
    });

    let is_custom_meta: i64 = if work.id >= min_custom_number() - 1 {
        1
    } else {
        0
    };
    let original_work_id = if work.original_work_id == 0 {
        work.id
    } else {
        work.original_work_id
    };

    sqlx::query(
        "INSERT INTO t_work (
            id, root_folder, dir, title, circle_id, nsfw, release,
            dl_count, price, review_count, rate_count, rate_average_2dp,
            rate_count_detail, rank, lyric_status, original_work_id, is_custom_meta
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(work.id)
    .bind(&work.root_folder_name)
    .bind(&work.dir)
    .bind(&work.title)
    .bind(work.circle.id)
    .bind(work.nsfw)
    .bind(&work.release)
    .bind(work.dl_count)
    .bind(work.price)
    .bind(work.review_count)
    .bind(work.rate_count)
    .bind(work.rate_average_2dp)
    .bind(&rate_detail_str)
    .bind(&rank_str)
    .bind(&work.lyric_status)
    .bind(original_work_id)
    .bind(is_custom_meta)
    .execute(&mut *tx)
    .await?;

    for tag in &work.tags {
        sqlx::query("INSERT OR IGNORE INTO t_tag (id, name) VALUES (?, ?)")
            .bind(tag.id)
            .bind(&tag.name)
            .execute(&mut *tx)
            .await?;
        sqlx::query("INSERT OR IGNORE INTO r_tag_work (tag_id, work_id) VALUES (?, ?)")
            .bind(tag.id)
            .bind(work.id)
            .execute(&mut *tx)
            .await?;
    }

    for va in &work.vas {
        sqlx::query("INSERT OR IGNORE INTO t_va (id, name) VALUES (?, ?)")
            .bind(&va.id)
            .bind(&va.name)
            .execute(&mut *tx)
            .await?;
        sqlx::query("INSERT OR IGNORE INTO r_va_work (va_id, work_id) VALUES (?, ?)")
            .bind(&va.id)
            .bind(work.id)
            .execute(&mut *tx)
            .await?;
    }

    for ill in &work.illustrators {
        sqlx::query("INSERT OR IGNORE INTO t_illustrator (id, name) VALUES (?, ?)")
            .bind(&ill.id)
            .bind(&ill.name)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT OR IGNORE INTO r_illustrator_work (illustrator_id, work_id) VALUES (?, ?)",
        )
        .bind(&ill.id)
        .bind(work.id)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(())
}

pub async fn update_work_metadata(
    pool: &SqlitePool,
    work: &WorkMetadataInput,
    options: &UpdateWorkOptions,
) -> AppResult<()> {
    let mut tx = crate::db::begin_write(pool).await?;
    let rate_detail_str =
        serde_json::to_string(&work.rate_count_detail).unwrap_or_else(|_| "[]".into());
    let rank_str = work.rank.as_ref().and_then(|v| {
        if v.is_null() {
            None
        } else {
            serde_json::to_string(v).ok()
        }
    });

    if options.preserve_original_work_id {
        sqlx::query(
            "UPDATE t_work
             SET dl_count = ?, price = ?, review_count = ?, rate_count = ?,
                 rate_average_2dp = ?, rate_count_detail = ?, rank = ?,
                 updated_at = CURRENT_TIMESTAMP
             WHERE id = ?",
        )
        .bind(work.dl_count)
        .bind(work.price)
        .bind(work.review_count)
        .bind(work.rate_count)
        .bind(work.rate_average_2dp)
        .bind(&rate_detail_str)
        .bind(&rank_str)
        .bind(work.id)
        .execute(&mut *tx)
        .await?;
    } else {
        sqlx::query(
            "UPDATE t_work
             SET dl_count = ?, price = ?, review_count = ?, rate_count = ?,
                 rate_average_2dp = ?, rate_count_detail = ?, rank = ?,
                 original_work_id = ?, updated_at = CURRENT_TIMESTAMP
             WHERE id = ?",
        )
        .bind(work.dl_count)
        .bind(work.price)
        .bind(work.review_count)
        .bind(work.rate_count)
        .bind(work.rate_average_2dp)
        .bind(&rate_detail_str)
        .bind(&rank_str)
        .bind(work.original_work_id)
        .bind(work.id)
        .execute(&mut *tx)
        .await?;
    }

    if options.include_va || options.refresh_all {
        sqlx::query("DELETE FROM r_va_work WHERE work_id = ?")
            .bind(work.id)
            .execute(&mut *tx)
            .await?;
        for va in &work.vas {
            sqlx::query("INSERT OR IGNORE INTO t_va (id, name) VALUES (?, ?)")
                .bind(&va.id)
                .bind(&va.name)
                .execute(&mut *tx)
                .await?;
            sqlx::query("INSERT OR IGNORE INTO r_va_work (va_id, work_id) VALUES (?, ?)")
                .bind(&va.id)
                .bind(work.id)
                .execute(&mut *tx)
                .await?;
        }
    }

    // 仅在显式允许刷新画师时覆盖，避免备用源缺少画师字段时清空已有画师
    if options.include_illustrators {
        sqlx::query("DELETE FROM r_illustrator_work WHERE work_id = ?")
            .bind(work.id)
            .execute(&mut *tx)
            .await?;
        for ill in &work.illustrators {
            sqlx::query("INSERT OR IGNORE INTO t_illustrator (id, name) VALUES (?, ?)")
                .bind(&ill.id)
                .bind(&ill.name)
                .execute(&mut *tx)
                .await?;
            sqlx::query(
                "INSERT OR IGNORE INTO r_illustrator_work (illustrator_id, work_id) VALUES (?, ?)",
            )
            .bind(&ill.id)
            .bind(work.id)
            .execute(&mut *tx)
            .await?;
        }
    }

    if options.include_tags || options.refresh_all {
        if options.purge_tags || options.refresh_all {
            sqlx::query("DELETE FROM r_tag_work WHERE work_id = ?")
                .bind(work.id)
                .execute(&mut *tx)
                .await?;
        }
        for tag in &work.tags {
            sqlx::query("INSERT OR IGNORE INTO t_tag (id, name) VALUES (?, ?)")
                .bind(tag.id)
                .bind(&tag.name)
                .execute(&mut *tx)
                .await?;
            sqlx::query("INSERT OR IGNORE INTO r_tag_work (tag_id, work_id) VALUES (?, ?)")
                .bind(tag.id)
                .bind(work.id)
                .execute(&mut *tx)
                .await?;
        }
    }

    if options.include_nsfw {
        sqlx::query("UPDATE t_work SET nsfw = ? WHERE id = ?")
            .bind(work.nsfw)
            .bind(work.id)
            .execute(&mut *tx)
            .await?;
    }

    if options.refresh_all {
        sqlx::query("INSERT OR IGNORE INTO t_circle (id, name) VALUES (?, ?)")
            .bind(work.circle.id)
            .bind(&work.circle.name)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "UPDATE t_work SET nsfw = ?, title = ?, release = ?, circle_id = ?, updated_at = CURRENT_TIMESTAMP
             WHERE id = ?",
        )
        .bind(work.nsfw)
        .bind(&work.title)
        .bind(&work.release)
        .bind(work.circle.id)
        .bind(work.id)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(())
}

/// 人工编辑作品元数据（支持 static/dynamic/circle/tags/vas/illustrators 一次性保存）
pub async fn custom_work_metadata(
    pool: &SqlitePool,
    work_id: i64,
    payload: &Value,
) -> AppResult<()> {
    let Some(obj) = payload.as_object() else {
        return Err(AppError::bad_request("无效的元数据请求体"));
    };

    let mut tx = crate::db::begin_write(pool).await?;
    let mut has_edit = false;

    if let Some(title) = obj
        .get("title")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        sqlx::query("UPDATE t_work SET title = ? WHERE id = ?")
            .bind(title)
            .bind(work_id)
            .execute(&mut *tx)
            .await?;
        has_edit = true;
    }
    if let Some(release) = obj.get("release").and_then(Value::as_str) {
        sqlx::query("UPDATE t_work SET release = ? WHERE id = ?")
            .bind(release)
            .bind(work_id)
            .execute(&mut *tx)
            .await?;
        has_edit = true;
    }
    if let Some(nsfw) = obj.get("nsfw").and_then(Value::as_bool) {
        sqlx::query("UPDATE t_work SET nsfw = ? WHERE id = ?")
            .bind(nsfw)
            .bind(work_id)
            .execute(&mut *tx)
            .await?;
        has_edit = true;
    }

    for (field, sql) in [
        ("dl_count", "UPDATE t_work SET dl_count = ? WHERE id = ?"),
        ("price", "UPDATE t_work SET price = ? WHERE id = ?"),
        (
            "review_count",
            "UPDATE t_work SET review_count = ? WHERE id = ?",
        ),
        (
            "rate_count",
            "UPDATE t_work SET rate_count = ? WHERE id = ?",
        ),
    ] {
        if let Some(val) = obj.get(field) {
            if !val.is_null() && val.as_str() != Some("") {
                let num = val
                    .as_i64()
                    .or_else(|| val.as_f64().map(|f| f as i64))
                    .or_else(|| {
                        val.as_str()
                            .and_then(|s| s.parse::<f64>().ok())
                            .map(|f| f as i64)
                    })
                    .ok_or_else(|| AppError::bad_request(format!("{field} 不是有效数字")))?;
                sqlx::query(sql)
                    .bind(num)
                    .bind(work_id)
                    .execute(&mut *tx)
                    .await?;
                has_edit = true;
            }
        }
    }

    if let Some(val) = obj.get("rate_average_2dp") {
        if !val.is_null() && val.as_str() != Some("") {
            let num = val
                .as_f64()
                .or_else(|| val.as_str().and_then(|s| s.parse::<f64>().ok()))
                .ok_or_else(|| AppError::bad_request("rate_average_2dp 不是有效数字"))?;
            sqlx::query("UPDATE t_work SET rate_average_2dp = ? WHERE id = ?")
                .bind(num)
                .bind(work_id)
                .execute(&mut *tx)
                .await?;
            has_edit = true;
        }
    }

    if let Some(detail) = obj.get("rate_count_detail") {
        let s = serde_json::to_string(detail).unwrap_or_else(|_| "[]".into());
        sqlx::query("UPDATE t_work SET rate_count_detail = ? WHERE id = ?")
            .bind(s)
            .bind(work_id)
            .execute(&mut *tx)
            .await?;
        has_edit = true;
    }

    if let Some(rank) = obj.get("rank") {
        let s = if rank.is_null() {
            None
        } else {
            serde_json::to_string(rank).ok()
        };
        sqlx::query("UPDATE t_work SET rank = ? WHERE id = ?")
            .bind(s)
            .bind(work_id)
            .execute(&mut *tx)
            .await?;
        has_edit = true;
    }

    if let Some(orig) = obj.get("original_work_id").and_then(Value::as_i64) {
        sqlx::query("UPDATE t_work SET original_work_id = ? WHERE id = ?")
            .bind(orig)
            .bind(work_id)
            .execute(&mut *tx)
            .await?;
        has_edit = true;
    }

    // Tags
    if let Some(tags) = obj.get("tags").and_then(Value::as_array) {
        has_edit = true;
        sqlx::query("DELETE FROM r_tag_work WHERE work_id = ?")
            .bind(work_id)
            .execute(&mut *tx)
            .await?;
        for t in tags {
            let Some(name) = t
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            else {
                continue;
            };
            let mut tag_id = t.get("id").and_then(Value::as_i64).unwrap_or(0);
            if tag_id == 0 {
                // 检查同名标签是否已存在，否则分配负自增 ID
                if let Some(existing) =
                    sqlx::query_scalar::<_, i64>("SELECT id FROM t_tag WHERE name = ? LIMIT 1")
                        .bind(name)
                        .fetch_optional(&mut *tx)
                        .await?
                {
                    tag_id = existing;
                } else {
                    let min_id: Option<i64> = sqlx::query_scalar("SELECT MIN(id) FROM t_tag")
                        .fetch_one(&mut *tx)
                        .await?;
                    tag_id = match min_id {
                        Some(m) if m <= 0 => m - 1,
                        _ => -1,
                    };
                    sqlx::query("INSERT OR IGNORE INTO t_tag (id, name) VALUES (?, ?)")
                        .bind(tag_id)
                        .bind(name)
                        .execute(&mut *tx)
                        .await?;
                }
            } else {
                sqlx::query("INSERT OR IGNORE INTO t_tag (id, name) VALUES (?, ?)")
                    .bind(tag_id)
                    .bind(name)
                    .execute(&mut *tx)
                    .await?;
            }
            sqlx::query("INSERT OR IGNORE INTO r_tag_work (tag_id, work_id) VALUES (?, ?)")
                .bind(tag_id)
                .bind(work_id)
                .execute(&mut *tx)
                .await?;
        }
    }

    // VAs
    if let Some(vas) = obj.get("vas").and_then(Value::as_array) {
        has_edit = true;
        sqlx::query("DELETE FROM r_va_work WHERE work_id = ?")
            .bind(work_id)
            .execute(&mut *tx)
            .await?;
        for v in vas {
            let Some(name) = v
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            else {
                continue;
            };
            let raw_id = v.get("id");
            let va_id = match raw_id {
                Some(Value::String(s)) if !s.is_empty() && s != "0" => s.clone(),
                _ => name_to_uuid(name),
            };
            sqlx::query("INSERT OR IGNORE INTO t_va (id, name) VALUES (?, ?)")
                .bind(&va_id)
                .bind(name)
                .execute(&mut *tx)
                .await?;
            sqlx::query("INSERT OR IGNORE INTO r_va_work (va_id, work_id) VALUES (?, ?)")
                .bind(&va_id)
                .bind(work_id)
                .execute(&mut *tx)
                .await?;
        }
    }

    // Illustrators（新增）
    if let Some(ills) = obj.get("illustrators").and_then(Value::as_array) {
        has_edit = true;
        sqlx::query("DELETE FROM r_illustrator_work WHERE work_id = ?")
            .bind(work_id)
            .execute(&mut *tx)
            .await?;
        for item in ills {
            let Some(name) = item
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            else {
                continue;
            };
            let raw_id = item.get("id");
            let ill_id = match raw_id {
                Some(Value::String(s)) if !s.is_empty() && s != "0" => s.clone(),
                _ => name_to_uuid(name),
            };
            sqlx::query("INSERT OR IGNORE INTO t_illustrator (id, name) VALUES (?, ?)")
                .bind(&ill_id)
                .bind(name)
                .execute(&mut *tx)
                .await?;
            sqlx::query(
                "INSERT OR IGNORE INTO r_illustrator_work (illustrator_id, work_id) VALUES (?, ?)",
            )
            .bind(&ill_id)
            .bind(work_id)
            .execute(&mut *tx)
            .await?;
        }
    }

    // Circle
    if let Some(circle) = obj.get("circle").and_then(Value::as_object) {
        has_edit = true;
        let name = circle
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| AppError::bad_request("社团名称不能为空"))?;
        let mut circle_id = circle.get("id").and_then(Value::as_i64).unwrap_or(0);
        if circle_id == 0 {
            if let Some(existing) =
                sqlx::query_scalar::<_, i64>("SELECT id FROM t_circle WHERE name = ? LIMIT 1")
                    .bind(name)
                    .fetch_optional(&mut *tx)
                    .await?
            {
                circle_id = existing;
            } else {
                let min_id: Option<i64> = sqlx::query_scalar("SELECT MIN(id) FROM t_circle")
                    .fetch_one(&mut *tx)
                    .await?;
                circle_id = match min_id {
                    Some(m) if m <= 0 => m - 1,
                    _ => -1,
                };
                sqlx::query("INSERT OR IGNORE INTO t_circle (id, name) VALUES (?, ?)")
                    .bind(circle_id)
                    .bind(name)
                    .execute(&mut *tx)
                    .await?;
            }
        } else {
            sqlx::query("INSERT OR IGNORE INTO t_circle (id, name) VALUES (?, ?)")
                .bind(circle_id)
                .bind(name)
                .execute(&mut *tx)
                .await?;
        }
        sqlx::query("UPDATE t_work SET circle_id = ? WHERE id = ?")
            .bind(circle_id)
            .bind(work_id)
            .execute(&mut *tx)
            .await?;
    }

    if has_edit {
        sqlx::query(
            "UPDATE t_work SET is_custom_meta = 1, updated_at = CURRENT_TIMESTAMP WHERE id = ?",
        )
        .bind(work_id)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(())
}

/// 为新的自定义 CC 作品分配社团 ID（负数）和作品 ID（CC 区间自增）
pub async fn fill_new_custom_meta_info(
    pool: &SqlitePool,
    work: &mut WorkMetadataInput,
) -> AppResult<()> {
    let mut tx = crate::db::begin_write(pool).await?;
    if let Some(existing_id) =
        sqlx::query_scalar::<_, i64>("SELECT id FROM t_circle WHERE name = ? LIMIT 1")
            .bind(&work.circle.name)
            .fetch_optional(&mut *tx)
            .await?
    {
        work.circle.id = existing_id;
    } else {
        let min_id: Option<i64> = sqlx::query_scalar("SELECT MIN(id) FROM t_circle")
            .fetch_one(&mut *tx)
            .await?;
        let next_id = match min_id {
            Some(m) if m <= 0 => m - 1,
            _ => -1,
        };
        work.circle.id = next_id;
        sqlx::query("INSERT OR IGNORE INTO t_circle (id, name) VALUES (?, ?)")
            .bind(next_id)
            .bind(&work.circle.name)
            .execute(&mut *tx)
            .await?;
    }

    if !is_valid_work_id(work.id) {
        let max_cc: Option<i64> = sqlx::query_scalar(
            "SELECT id FROM t_work WHERE id BETWEEN ? AND ? ORDER BY id DESC LIMIT 1",
        )
        .bind(min_custom_number())
        .bind(max_custom_number())
        .fetch_optional(&mut *tx)
        .await?;
        work.id = max_cc.map(|id| id + 1).unwrap_or_else(min_custom_number);
    }
    work.original_work_id = work.id;
    tx.commit().await?;
    Ok(())
}

pub async fn remove_work(pool: &SqlitePool, lyric_folder_dir: &str, work_id: i64) -> AppResult<()> {
    let mut tx = crate::db::begin_write(pool).await?;
    let circle_id: Option<i64> = sqlx::query_scalar("SELECT circle_id FROM t_work WHERE id = ?")
        .bind(work_id)
        .fetch_optional(&mut *tx)
        .await?;
    let Some(circle_id) = circle_id else {
        tx.commit().await?;
        return Ok(());
    };

    let tag_ids: Vec<i64> = sqlx::query_scalar("SELECT tag_id FROM r_tag_work WHERE work_id = ?")
        .bind(work_id)
        .fetch_all(&mut *tx)
        .await?;
    let va_ids: Vec<String> = sqlx::query_scalar("SELECT va_id FROM r_va_work WHERE work_id = ?")
        .bind(work_id)
        .fetch_all(&mut *tx)
        .await?;
    let ill_ids: Vec<String> =
        sqlx::query_scalar("SELECT illustrator_id FROM r_illustrator_work WHERE work_id = ?")
            .bind(work_id)
            .fetch_all(&mut *tx)
            .await?;

    // 清理 AI 翻译任务及歌词文件
    let task_ids: Vec<i64> =
        sqlx::query_scalar("SELECT id FROM t_translate_task WHERE work_id = ?")
            .bind(work_id)
            .fetch_all(&mut *tx)
            .await?;
    let lrc_paths: Vec<PathBuf> = task_ids
        .into_iter()
        .map(|id| Path::new(lyric_folder_dir).join(format!("{id}.lrc")))
        .collect();
    sqlx::query("DELETE FROM t_translate_task WHERE work_id = ?")
        .bind(work_id)
        .execute(&mut *tx)
        .await?;

    sqlx::query("DELETE FROM t_play_histroy WHERE work_id = ?")
        .bind(work_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM r_tag_work WHERE work_id = ?")
        .bind(work_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM r_va_work WHERE work_id = ?")
        .bind(work_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM r_illustrator_work WHERE work_id = ?")
        .bind(work_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM t_review WHERE work_id = ?")
        .bind(work_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM t_work WHERE id = ?")
        .bind(work_id)
        .execute(&mut *tx)
        .await?;

    // 清理孤儿社团/标签/声优/画师
    let circle_ref: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM t_work WHERE circle_id = ?")
        .bind(circle_id)
        .fetch_one(&mut *tx)
        .await?;
    if circle_ref == 0 {
        sqlx::query("DELETE FROM t_circle WHERE id = ?")
            .bind(circle_id)
            .execute(&mut *tx)
            .await?;
    }
    for tid in tag_ids {
        let cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM r_tag_work WHERE tag_id = ?")
            .bind(tid)
            .fetch_one(&mut *tx)
            .await?;
        if cnt == 0 {
            sqlx::query("DELETE FROM t_tag WHERE id = ?")
                .bind(tid)
                .execute(&mut *tx)
                .await?;
        }
    }
    for vid in va_ids {
        let cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM r_va_work WHERE va_id = ?")
            .bind(&vid)
            .fetch_one(&mut *tx)
            .await?;
        if cnt == 0 {
            sqlx::query("DELETE FROM t_va WHERE id = ?")
                .bind(&vid)
                .execute(&mut *tx)
                .await?;
        }
    }
    for iid in ill_ids {
        let cnt: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM r_illustrator_work WHERE illustrator_id = ?")
                .bind(&iid)
                .fetch_one(&mut *tx)
                .await?;
        if cnt == 0 {
            sqlx::query("DELETE FROM t_illustrator WHERE id = ?")
                .bind(&iid)
                .execute(&mut *tx)
                .await?;
        }
    }

    tx.commit().await?;
    for lrc_path in lrc_paths {
        let _ = tokio::fs::remove_file(lrc_path).await;
    }
    Ok(())
}

pub async fn update_work_local_lyric_status(
    pool: &SqlitePool,
    has_local: bool,
    current_status: &str,
    work_id: i64,
) -> AppResult<bool> {
    let next = if has_local && !current_status.contains("local") {
        if current_status.contains("ai") {
            "ai_local"
        } else {
            "local"
        }
    } else if !has_local && current_status.contains("local") {
        if current_status.contains("ai") {
            "ai"
        } else {
            ""
        }
    } else {
        current_status
    };

    if next != current_status {
        sqlx::query("UPDATE t_work SET lyric_status = ? WHERE id = ?")
            .bind(next)
            .bind(work_id)
            .execute(pool)
            .await?;
        return Ok(true);
    }
    Ok(false)
}

pub async fn update_work_ai_lyric_status(
    pool: &SqlitePool,
    has_ai: bool,
    work_id: i64,
) -> AppResult<bool> {
    let current: Option<String> =
        sqlx::query_scalar("SELECT lyric_status FROM t_work WHERE id = ?")
            .bind(work_id)
            .fetch_optional(pool)
            .await?;
    let current = current.unwrap_or_default();
    let next = if has_ai && !current.contains("ai") {
        if current.contains("local") {
            "ai_local"
        } else {
            "ai"
        }
    } else if !has_ai && current.contains("ai") {
        if current.contains("local") {
            "local"
        } else {
            ""
        }
    } else {
        current.as_str()
    };

    if next != current {
        sqlx::query("UPDATE t_work SET lyric_status = ? WHERE id = ?")
            .bind(next)
            .bind(work_id)
            .execute(pool)
            .await?;
        return Ok(true);
    }
    Ok(false)
}

pub async fn set_work_memo(pool: &SqlitePool, work_id: i64, memo: &Value) -> AppResult<()> {
    let text = serde_json::to_string(memo).unwrap_or_else(|_| "{}".into());
    sqlx::query("UPDATE t_work SET memo = ? WHERE id = ?")
        .bind(text)
        .bind(work_id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn get_taxonomy_list(pool: &SqlitePool, field: &str) -> AppResult<Vec<Value>> {
    let rows = match field {
        "circle" => {
            sqlx::query(
                "SELECT t_circle.id, t_circle.name, COUNT(t_work.circle_id) AS count
                 FROM t_work
                 JOIN t_circle ON t_work.circle_id = t_circle.id
                 GROUP BY t_work.circle_id
                 ORDER BY t_circle.name ASC",
            )
            .fetch_all(pool)
            .await?
        }
        "tag" => {
            sqlx::query(
                "SELECT t_tag.id, t_tag.name, COUNT(r_tag_work.tag_id) AS count
                 FROM r_tag_work
                 JOIN t_tag ON r_tag_work.tag_id = t_tag.id
                 GROUP BY r_tag_work.tag_id
                 ORDER BY t_tag.name ASC",
            )
            .fetch_all(pool)
            .await?
        }
        "va" => {
            sqlx::query(
                "SELECT t_va.id, t_va.name, COUNT(r_va_work.va_id) AS count
                 FROM r_va_work
                 JOIN t_va ON r_va_work.va_id = t_va.id
                 GROUP BY r_va_work.va_id
                 ORDER BY t_va.name ASC",
            )
            .fetch_all(pool)
            .await?
        }
        "illustrator" => {
            sqlx::query(
                "SELECT t_illustrator.id, t_illustrator.name, COUNT(r_illustrator_work.illustrator_id) AS count
                 FROM r_illustrator_work
                 JOIN t_illustrator ON r_illustrator_work.illustrator_id = t_illustrator.id
                 GROUP BY r_illustrator_work.illustrator_id
                 ORDER BY t_illustrator.name ASC",
            )
            .fetch_all(pool)
            .await?
        }
        _ => return Err(AppError::bad_request("无效的查询域")),
    };

    let mut list = Vec::with_capacity(rows.len());
    for row in rows {
        let name: String = row.get("name");
        let count: i64 = row.get("count");
        let id_val = if field == "circle" || field == "tag" {
            let id: i64 = row.get("id");
            json!(id)
        } else {
            let id: String = row.get("id");
            json!(id)
        };
        list.push(json!({ "id": id_val, "name": name, "count": count }));
    }
    Ok(list)
}

pub async fn get_taxonomy_item(
    pool: &SqlitePool,
    field: &str,
    id: &str,
) -> AppResult<Option<Value>> {
    match field {
        "circle" => {
            let parsed_id: i64 = id
                .parse()
                .map_err(|_| AppError::not_found(format!("社团{id}不存在")))?;
            let row = sqlx::query("SELECT id, name FROM t_circle WHERE id = ?")
                .bind(parsed_id)
                .fetch_optional(pool)
                .await?;
            Ok(row.map(
                |r| json!({ "id": r.get::<i64, _>("id"), "name": r.get::<String, _>("name") }),
            ))
        }
        "tag" => {
            let parsed_id: i64 = id
                .parse()
                .map_err(|_| AppError::not_found(format!("标签{id}不存在")))?;
            let row = sqlx::query("SELECT id, name FROM t_tag WHERE id = ?")
                .bind(parsed_id)
                .fetch_optional(pool)
                .await?;
            Ok(row.map(
                |r| json!({ "id": r.get::<i64, _>("id"), "name": r.get::<String, _>("name") }),
            ))
        }
        "va" => {
            let row = sqlx::query("SELECT id, name FROM t_va WHERE id = ?")
                .bind(id)
                .fetch_optional(pool)
                .await?;
            Ok(row.map(
                |r| json!({ "id": r.get::<String, _>("id"), "name": r.get::<String, _>("name") }),
            ))
        }
        "illustrator" => {
            let row = sqlx::query("SELECT id, name FROM t_illustrator WHERE id = ?")
                .bind(id)
                .fetch_optional(pool)
                .await?;
            Ok(row.map(
                |r| json!({ "id": r.get::<String, _>("id"), "name": r.get::<String, _>("name") }),
            ))
        }
        _ => Err(AppError::bad_request("无效的查询域")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn remove_work_deletes_lyrics_only_after_commit() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let mut cfg = Config::default();
        cfg.normalize_paths(root.path());
        let pool = crate::db::init_test_db(&cfg).await?;
        sqlx::raw_sql(
            "INSERT INTO t_circle (id, name) VALUES (1, 'Circle');
             INSERT INTO t_work (id, root_folder, dir, title, circle_id)
             VALUES (1, 'main', 'RJ000001', 'Work', 1);
             INSERT INTO t_translate_task (id, work_id) VALUES (42, 1);
             CREATE TABLE keep_work (work_id BIGINT REFERENCES t_work(id) DEFERRABLE INITIALLY DEFERRED);
             INSERT INTO keep_work VALUES (1);",
        )
        .execute(&pool)
        .await?;
        let path = Path::new(&cfg.lyric_folder_dir).join("42.lrc");
        tokio::fs::write(&path, "[00:01.00]lyrics").await?;

        let result = remove_work(&pool, &cfg.lyric_folder_dir, 1).await;
        assert!(matches!(result, Err(AppError::Database(_))));
        assert!(tokio::fs::try_exists(&path).await?);

        sqlx::query("DELETE FROM keep_work").execute(&pool).await?;
        remove_work(&pool, &cfg.lyric_folder_dir, 1).await?;
        assert!(!tokio::fs::try_exists(&path).await?);
        Ok(())
    }
}
