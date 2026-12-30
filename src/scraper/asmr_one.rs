use super::dlsite::{build_http_client, CoverUrls, DlsiteDynamicMeta};
use super::{id_name, retry_get, tags_from_json, voices_from_json};
use crate::config::Config;
use crate::db::works::WorkMetadataInput;
use crate::error::{AppError, AppResult};
use crate::id_converter::{get_id_digit_from_code, get_id_type_number, id_number_to_code};
use reqwest::{header::COOKIE, Client};
use serde_json::Value;
use std::time::Duration;
use tokio::sync::RwLock;
use tokio::time::Instant;

const MIRRORS: [&str; 4] = [
    "https://api.asmr.one",
    "https://api.asmr-200.com",
    "https://api.asmr-100.com",
    "https://api.asmr-300.com",
];
const CACHE_TTL: Duration = Duration::from_secs(20 * 60);
const LOCALE: &str = "zh-cn";

async fn select_mirror(client: &Client) -> &'static str {
    static CACHE: RwLock<Option<(&'static str, Instant)>> = RwLock::const_new(None);
    let fresh = |&(_, expires): &(&str, Instant)| Instant::now() < expires;
    if let Some((url, _)) = CACHE.read().await.filter(fresh) {
        return url;
    }
    let mut cached = CACHE.write().await;
    if let Some((url, _)) = cached.filter(fresh) {
        return url;
    }
    let mut selected = MIRRORS[0];
    for mirror in MIRRORS {
        let response = client
            .get(format!("{mirror}/api/workInfo/1"))
            .header(COOKIE, format!("locale={LOCALE}"))
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .and_then(reqwest::Response::error_for_status);
        if let Ok(response) = response {
            if response
                .json::<Value>()
                .await
                .is_ok_and(|data| data.is_object())
            {
                selected = mirror;
                break;
            }
        }
    }
    *cached = Some((selected, Instant::now() + CACHE_TTL));
    selected
}

async fn fetch_work_info(cfg: &Config, work_id: i64) -> AppResult<Value> {
    // ASMR ONE 仅索引 RJ 音声作品，非 RJ 番号使用纯数字查询会误匹配无关 RJ 作品
    if get_id_type_number(work_id) != 0 {
        return Err(AppError::BadGateway(format!(
            "[{}] ASMR ONE 仅支持 RJ 作品回退",
            id_number_to_code(work_id)
        )));
    }
    let client = build_http_client(cfg, 10_000)?;
    let mirror = select_mirror(&client).await;
    let code = id_number_to_code(work_id);
    let digits = get_id_digit_from_code(&code);
    let url = format!("{mirror}/api/workInfo/{digits}");
    let bytes = retry_get(cfg, &client, &url, Some(LOCALE)).await?;
    let data: Value = serde_json::from_slice(&bytes).map_err(|error| {
        AppError::BadGateway(format!("[{code}] ASMR ONE 数据格式错误: {error}"))
    })?;
    if let Some(resp_id) = data
        .get("id")
        .and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse().ok()))
    {
        if resp_id != work_id {
            return Err(AppError::BadGateway(format!(
                "[{code}] ASMR ONE 返回作品 ID 不匹配 (got {resp_id})"
            )));
        }
    }
    Ok(data)
}

fn extract_work(work_id: i64, data: &Value) -> AppResult<WorkMetadataInput> {
    let title = data["title"]
        .as_str()
        .ok_or_else(|| AppError::BadGateway("ASMR ONE 缺少作品标题".into()))?;
    let circle = id_name(&data["circle"])
        .ok_or_else(|| AppError::BadGateway("ASMR ONE 缺少社团信息".into()))?;
    let dynamic = DlsiteDynamicMeta::from_raw(work_id, data);
    Ok(WorkMetadataInput {
        id: work_id,
        root_folder_name: String::new(),
        dir: String::new(),
        title: title.to_owned(),
        circle,
        nsfw: data["nsfw"] == true || data["nsfw"] == 1,
        release: data["release"].as_str().unwrap_or_default().to_owned(),
        dl_count: dynamic.dl_count,
        price: dynamic.price,
        review_count: dynamic.review_count,
        rate_count: dynamic.rate_count,
        rate_average_2dp: dynamic.rate_average_2dp,
        rate_count_detail: dynamic.rate_count_detail,
        rank: dynamic.rank,
        lyric_status: String::new(),
        original_work_id: work_id,
        tags: tags_from_json(&data["tags"]),
        vas: voices_from_json(&data["vas"]),
        illustrators: Vec::new(),
        translation_lang: data["translation_lang"].as_str().map(str::to_owned),
    })
}

pub async fn scrape_asmr_one_work(cfg: &Config, work_id: i64) -> AppResult<WorkMetadataInput> {
    scrape_asmr_one_work_with_covers(cfg, work_id)
        .await
        .map(|(meta, _)| meta)
}

pub async fn scrape_asmr_one_work_with_covers(
    cfg: &Config,
    work_id: i64,
) -> AppResult<(WorkMetadataInput, Option<CoverUrls>)> {
    let data = fetch_work_info(cfg, work_id).await?;
    Ok((extract_work(work_id, &data)?, extract_cover_urls(&data)))
}

pub async fn get_asmr_one_cover_urls(cfg: &Config, work_id: i64) -> Option<CoverUrls> {
    let data = fetch_work_info(cfg, work_id).await.ok()?;
    extract_cover_urls(&data)
}

fn extract_cover_urls(data: &Value) -> Option<CoverUrls> {
    let url = |key: &str| {
        data[key]
            .as_str()
            .filter(|url| !url.is_empty())
            .map(str::to_owned)
    };
    let urls = CoverUrls {
        main: url("mainCoverUrl"),
        sam: url("samCoverUrl"),
        size_240: url("thumbnailCoverUrl"),
    };
    (!urls.is_empty()).then_some(urls)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::id_converter::name_to_uuid;
    use serde_json::json;

    #[test]
    fn extracts_only_nonempty_cover_urls_from_work_info() {
        let urls = extract_cover_urls(&json!({
            "mainCoverUrl": "https://example.org/main.jpg",
            "samCoverUrl": "",
            "thumbnailCoverUrl": "https://example.org/thumb.jpg"
        }))
        .unwrap();
        assert_eq!(urls.get("main"), Some("https://example.org/main.jpg"));
        assert_eq!(urls.get("sam"), None);
        assert_eq!(urls.get("240x240"), Some("https://example.org/thumb.jpg"));
        assert!(extract_cover_urls(&json!({})).is_none());
    }

    #[test]
    fn imports_work_info_with_local_ids() {
        let data = json!({
            "title": "Title", "circle": {"id": "13", "name": "Circle"},
            "vas": [{"id":"remote", "name":"声優"}], "dl_count":"42", "nsfw":true,
            "illustrators": [{"name":"ignored"}], "original_work_id": 99
        });
        let work = extract_work(8, &data).unwrap();
        assert_eq!(work.original_work_id, 8);
        assert_eq!(work.circle.id, 13);
        assert_eq!(work.dl_count, 42);
        assert_eq!(work.vas[0].id, name_to_uuid("声優"));
        assert!(work.illustrators.is_empty());
    }
}
