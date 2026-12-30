use crate::config::Config;
use crate::db::works::{hydrate_works, HydrateOptions, WorkOverlay};
use crate::error::AppResult;
use crate::id_converter::{code_to_id_number, ID_SPLITTER, ID_TYPE_LIST};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{QueryBuilder, Row, Sqlite, SqlitePool};
use std::collections::HashMap;
use std::sync::LazyLock;

pub mod cond_type {
    pub const UNKNOWN: i32 = 0;
    pub const FUZZY: i32 = 1;
    pub const VA: i32 = 2;
    pub const TAG: i32 = 3;
    pub const CIRCLE: i32 = 4;
    pub const CODE: i32 = 5;
    /// 新增：按画师 ID 精确搜索
    pub const ILLUSTRATOR: i32 = 6;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchCondition {
    pub t: i32,
    #[serde(deserialize_with = "deserialize_cond_data")]
    pub d: String,
}

fn deserialize_cond_data<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let val = Value::deserialize(deserializer)?;
    Ok(match val {
        Value::String(s) => s,
        Value::Number(n) => n.to_string(),
        Value::Null => String::new(),
        other => other.to_string(),
    })
}

pub fn is_code_like_fuzzy_search(value: &str) -> bool {
    static RE_CODE: LazyLock<Result<Regex, regex::Error>> =
        LazyLock::new(|| Regex::new(r"(?i)^(?:RJ|BJ|VJ|CC)?\d{6,8}$"));
    RE_CODE
        .as_ref()
        .is_ok_and(|regex| regex.is_match(value.trim()))
}

/// 兼容旧版普通搜索：裸关键字任意位置出现 6-8 位数字时按番号搜，否则按 fuzzy 搜
pub fn keyword_to_search_conditions(keyword: &str) -> Vec<SearchCondition> {
    static RE_LEGACY: LazyLock<Result<Regex, regex::Error>> =
        LazyLock::new(|| Regex::new(r"(?i)(?:RJ|BJ|VJ)?\d{6,8}"));
    let text = keyword.trim();
    if let Some(matched) = RE_LEGACY.as_ref().ok().and_then(|regex| regex.find(text)) {
        vec![SearchCondition {
            t: cond_type::CODE,
            d: matched.as_str().to_uppercase(),
        }]
    } else {
        vec![SearchCondition {
            t: cond_type::FUZZY,
            d: text.to_string(),
        }]
    }
}

#[derive(Debug, Clone)]
pub struct WorksQueryParams {
    pub username: String,
    pub page: usize,
    pub page_size: usize,
    pub order: String,
    pub sort: String,
    pub nsfw: i32,
    pub lyric: String,
    pub seed: i64,
    pub conditions: Option<Vec<SearchCondition>>,
}

fn push_code_match(qb: &mut QueryBuilder<Sqlite>, search_code: &str) {
    let code = search_code.trim();
    if let Some(exact_id) = code_to_id_number(code) {
        qb.push("SELECT id AS work_id FROM t_work WHERE id = ")
            .push_bind(exact_id);
        return;
    }
    if let Ok(digits) = code.parse::<i64>() {
        qb.push("SELECT id AS work_id FROM t_work WHERE id IN (");
        let mut sep = qb.separated(", ");
        for idx in 0..ID_TYPE_LIST.len() {
            sep.push_bind((idx as i64) * ID_SPLITTER + digits);
        }
        qb.push(")");
        return;
    }
    qb.push("SELECT id AS work_id FROM t_work WHERE 1 = 0");
}

fn push_condition_subquery(
    qb: &mut QueryBuilder<Sqlite>,
    cond: &SearchCondition,
    allow_fuzzy_code_fallback: bool,
) {
    match cond.t {
        cond_type::FUZZY => {
            let text = cond.d.trim();
            if allow_fuzzy_code_fallback && is_code_like_fuzzy_search(text) {
                push_code_match(qb, text);
                return;
            }
            let pattern = format!("%{text}%");
            qb.push("SELECT id AS work_id FROM t_work WHERE title LIKE ")
                .push_bind(pattern.clone())
                .push(" OR circle_id IN (SELECT id FROM t_circle WHERE name LIKE ")
                .push_bind(pattern.clone())
                .push(") UNION SELECT work_id FROM r_tag_work WHERE tag_id IN (SELECT id FROM t_tag WHERE name LIKE ")
                .push_bind(pattern.clone())
                .push(") UNION SELECT work_id FROM r_va_work WHERE va_id IN (SELECT id FROM t_va WHERE name LIKE ")
                .push_bind(pattern.clone())
                .push(") UNION SELECT work_id FROM r_illustrator_work WHERE illustrator_id IN (SELECT id FROM t_illustrator WHERE name LIKE ")
                .push_bind(pattern)
                .push(")");
        }
        cond_type::TAG => {
            let tag_id: i64 = cond.d.trim().parse().unwrap_or(i64::MIN);
            qb.push("SELECT work_id FROM r_tag_work WHERE tag_id = ")
                .push_bind(tag_id);
        }
        cond_type::VA => {
            qb.push("SELECT work_id FROM r_va_work WHERE va_id = ")
                .push_bind(cond.d.trim().to_string());
        }
        cond_type::CIRCLE => {
            let circle_id: i64 = cond.d.trim().parse().unwrap_or(i64::MIN);
            qb.push("SELECT id AS work_id FROM t_work WHERE circle_id = ")
                .push_bind(circle_id);
        }
        cond_type::CODE => {
            push_code_match(qb, &cond.d);
        }
        cond_type::ILLUSTRATOR => {
            qb.push("SELECT work_id FROM r_illustrator_work WHERE illustrator_id = ")
                .push_bind(cond.d.trim().to_string());
        }
        _ => {
            qb.push("SELECT id AS work_id FROM t_work");
        }
    }
}

fn push_common_where(qb: &mut QueryBuilder<Sqlite>, params: &WorksQueryParams) {
    qb.push(" WHERE 1 = 1");

    // 1. 高级搜索条件交集 + original_work_id 关联版本展开
    if let Some(conds) = &params.conditions {
        if !conds.is_empty() {
            let allow_fallback = conds.len() == 1;
            qb.push(" AND w.original_work_id IN (SELECT original_work_id FROM t_work WHERE 1 = 1");
            for cond in conds {
                qb.push(" AND id IN (");
                push_condition_subquery(qb, cond, allow_fallback);
                qb.push(")");
            }
            qb.push(")");
        }
    }

    // 2. NSFW 过滤 (0=全部, 1=仅全年龄, 2=仅R18)
    match params.nsfw {
        1 => {
            qb.push(" AND (w.nsfw = 0 OR w.nsfw IS NULL)");
        }
        2 => {
            qb.push(" AND w.nsfw = 1");
        }
        _ => {}
    }

    // 3. 歌词状态过滤 ("local", "ai", "no", 用 "_" 拼接表示 OR)
    let lyric_parts: Vec<&str> = params
        .lyric
        .trim()
        .split('_')
        .filter(|p| matches!(*p, "local" | "ai" | "no"))
        .collect();
    if !lyric_parts.is_empty() {
        qb.push(" AND (");
        for (idx, part) in lyric_parts.iter().enumerate() {
            if idx > 0 {
                qb.push(" OR ");
            }
            match *part {
                "no" => {
                    qb.push("w.lyric_status = ''");
                }
                "local" => {
                    qb.push("w.lyric_status LIKE '%local%'");
                }
                "ai" => {
                    qb.push("w.lyric_status LIKE '%ai%'");
                }
                _ => {}
            }
        }
        qb.push(")");
    }
}

pub async fn query_works_paginated(
    pool: &SqlitePool,
    cfg: &Config,
    params: &WorksQueryParams,
) -> AppResult<(Vec<Value>, i64)> {
    // 1. 总数
    let mut count_qb: QueryBuilder<Sqlite> = QueryBuilder::new("SELECT COUNT(*) FROM t_work w");
    push_common_where(&mut count_qb, params);
    let total_count: i64 = count_qb.build_query_scalar().fetch_one(pool).await?;

    // 2. 排序分页取 ID + userRating
    let mut qb: QueryBuilder<Sqlite> = QueryBuilder::new(
        "SELECT w.id, r.rating AS userRating
         FROM t_work w
         LEFT JOIN t_review r ON r.work_id = w.id AND r.user_name = ",
    );
    qb.push_bind(params.username.clone());
    push_common_where(&mut qb, params);

    let dir = if params.sort.eq_ignore_ascii_case("asc") {
        "ASC"
    } else {
        "DESC"
    };

    let offset = ((params.page.max(1) - 1) * params.page_size) as i64;
    let limit = params.page_size as i64;

    match params.order.as_str() {
        "random" => {
            let seed = if params.seed == 0 { 7 } else { params.seed };
            qb.push(" ORDER BY w.id % ")
                .push_bind(seed)
                .push(" LIMIT ")
                .push_bind(limit)
                .push(" OFFSET ")
                .push_bind(offset);
        }
        "betterRandom" => {
            qb.push(" ORDER BY RANDOM() LIMIT 1");
        }
        other => {
            let order_expr = match other {
                "rating" | "userRating" => "r.rating",
                "dl_count" => "w.dl_count",
                "price" => "w.price",
                "rate_average_2dp" => "w.rate_average_2dp",
                "review_count" => "w.review_count",
                "id" => "w.id",
                "created_at" => "w.created_at",
                "nsfw" => "w.nsfw",
                "total_duration" => {
                    "(SELECT COALESCE(SUM(t_track.duration), 0) FROM t_track WHERE t_track.work_id = w.id)"
                }
                _ => "w.release",
            };
            if order_expr == "w.release" {
                qb.push(format!(" ORDER BY w.release {dir}, w.id {dir}"));
            } else {
                qb.push(format!(
                    " ORDER BY {order_expr} {dir}, w.release DESC, w.id DESC"
                ));
            }
            qb.push(" LIMIT ")
                .push_bind(limit)
                .push(" OFFSET ")
                .push_bind(offset);
        }
    }

    let rows = qb.build().fetch_all(pool).await?;
    let mut work_ids = Vec::with_capacity(rows.len());
    let mut overlays = HashMap::new();
    for row in rows {
        let wid: i64 = row.get("id");
        let rating: Option<i64> = row.try_get("userRating").ok().flatten();
        work_ids.push(wid);
        overlays.insert(
            wid,
            WorkOverlay {
                user_rating: rating,
                ..Default::default()
            },
        );
    }

    let works = hydrate_works(pool, cfg, &work_ids, &overlays, HydrateOptions::default()).await?;
    Ok((works, total_count))
}
