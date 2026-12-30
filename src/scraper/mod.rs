pub mod asmr_one;
pub mod dlsite;
pub mod hvdb;
pub mod tags;

use crate::config::Config;
use crate::db::works::{IdName, UuidName, WorkMetadataInput};
use crate::error::{AppError, AppResult};
use crate::id_converter::{code_to_id_number, get_id_type_number, id_number_to_code, name_to_uuid};
use bytes::Bytes;
use futures::future::join_all;
use reqwest::{header::COOKIE, Client};
use serde_json::Value;
use std::path::Path;
use std::time::Duration;
use tokio::fs;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoverDownloadResult {
    Added,
    Skipped,
    Failed,
}

fn creator(name: &str) -> UuidName {
    UuidName {
        id: name_to_uuid(name),
        name: name.to_owned(),
    }
}

fn voices_from_json(voices: &Value) -> Vec<UuidName> {
    voices
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|voice| voice["name"].as_str())
        .filter(|name| !name.trim().is_empty())
        .map(creator)
        .collect()
}

fn id_name(value: &Value) -> Option<IdName> {
    Some(IdName {
        id: value["id"]
            .as_i64()
            .or_else(|| value["id"].as_str()?.parse().ok())?,
        name: value["name"].as_str()?.to_owned(),
    })
}

fn tags_from_json(tags: &Value) -> Vec<IdName> {
    tags.as_array()
        .into_iter()
        .flatten()
        .filter_map(id_name)
        .collect()
}

fn work_number(code: &str) -> Option<i64> {
    if !(3..=14).contains(&code.len())
        || !code.is_ascii()
        || !code[2..].bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    code_to_id_number(code)
}

async fn retry_get(
    cfg: &Config,
    client: &Client,
    url: &str,
    locale: Option<&str>,
) -> AppResult<Bytes> {
    let mut delay = Duration::from_millis(cfg.retry_delay);
    let mut retries = 0;
    loop {
        let mut request = client.get(url);
        if let Some(locale) = locale {
            request = request.header(COOKIE, format!("locale={locale}"));
        }
        let result = async { request.send().await?.error_for_status()?.bytes().await }.await;
        match result {
            Ok(bytes) => return Ok(bytes),
            Err(error) if retries < cfg.retry && !error.is_status() && !error.is_builder() => {
                retries += 1;
                tracing::debug!(retries, error = %error.without_url(), "重试抓取请求");
                tokio::time::sleep(delay).await;
                delay = delay.saturating_mul(2);
            }
            Err(error) => return Err(AppError::BadGateway(error.without_url().to_string())),
        }
    }
}

pub struct ScrapedWork {
    pub meta: WorkMetadataInput,
    /// true 表示回退到 ASMR ONE 等次级数据源（不含画师/完整原作关系，更新时应保留原库字段）
    pub from_fallback: bool,
    /// 抓取元数据时顺带解析出的封面地址，避免紧接着下载封面时重复请求元数据接口
    pub cover_urls: Option<dlsite::CoverUrls>,
}

pub async fn scrape_work_with_fallback(cfg: &Config, work_id: i64) -> AppResult<WorkMetadataInput> {
    scrape_work_with_fallback_cancel(cfg, work_id, None)
        .await
        .map(|res| res.meta)
}

pub async fn scrape_work_with_fallback_cancel(
    cfg: &Config,
    work_id: i64,
    token: Option<&CancellationToken>,
) -> AppResult<ScrapedWork> {
    if get_id_type_number(work_id) == 3 {
        return Err(AppError::bad_request(format!(
            "[{}] 自定义 CC 作品不支持自动抓取外部元数据",
            id_number_to_code(work_id)
        )));
    }
    let fut = async {
        match dlsite::scrape_dlsite_work_with_covers(cfg, work_id).await {
            Ok((meta, cover_urls)) => Ok(ScrapedWork {
                meta,
                from_fallback: false,
                cover_urls,
            }),
            Err(dlsite_error) => {
                if token.is_some_and(CancellationToken::is_cancelled) {
                    return Err(AppError::internal("扫描任务已取消"));
                }
                tracing::warn!(work_id, %dlsite_error, "DLsite 抓取失败，尝试 ASMR ONE");
                let (meta, cover_urls) = asmr_one::scrape_asmr_one_work_with_covers(cfg, work_id)
                    .await
                    .map_err(|error| {
                        AppError::BadGateway(format!("DLsite: {dlsite_error}; ASMR ONE: {error}"))
                    })?;
                Ok(ScrapedWork {
                    meta,
                    from_fallback: true,
                    cover_urls,
                })
            }
        }
    };

    if let Some(cancel) = token {
        tokio::select! {
            _ = cancel.cancelled() => Err(AppError::internal("扫描任务已取消")),
            res = fut => res,
        }
    } else {
        fut.await
    }
}

fn resolve_cover_result(types: &[&str], saved: &[&str], skip_failed: bool) -> CoverDownloadResult {
    let has_primary = |kinds: &[&str]| kinds.contains(&"main") || kinds.contains(&"240x240");
    if has_primary(saved) || (!has_primary(types) && !saved.is_empty()) {
        CoverDownloadResult::Added
    } else if skip_failed {
        CoverDownloadResult::Skipped
    } else {
        CoverDownloadResult::Failed
    }
}

async fn save_cover(
    cfg: &Config,
    client: &Client,
    url: &str,
    code: &str,
    kind: &str,
) -> AppResult<()> {
    let bytes = retry_get(cfg, client, url, None).await?;
    if bytes.is_empty() {
        return Err(AppError::BadGateway("封面内容为空".into()));
    }
    let path = Path::new(&cfg.cover_folder_dir).join(format!("{code}_img_{kind}.jpg"));
    fs::write(path, bytes).await?;
    Ok(())
}

async fn download_available<'a>(
    cfg: &Config,
    client: &Client,
    code: &str,
    kinds: &[&'a str],
    urls: Option<dlsite::CoverUrls>,
) -> Vec<&'a str> {
    let Some(urls) = urls else {
        return Vec::new();
    };
    let downloads = kinds.iter().filter_map(|&kind| {
        let url = urls.get(kind)?;
        Some(async move {
            match save_cover(cfg, client, url, code, kind).await {
                Ok(()) => Some(kind),
                Err(error) => {
                    tracing::warn!(code, kind, %error, "封面下载失败");
                    None
                }
            }
        })
    });
    join_all(downloads).await.into_iter().flatten().collect()
}

pub async fn download_cover_images(
    cfg: &Config,
    code: &str,
    types: &[&str],
    skip_failed: bool,
) -> CoverDownloadResult {
    download_cover_images_with_prefetched(cfg, code, types, skip_failed, None, None).await
}

pub async fn download_cover_images_with_prefetched(
    cfg: &Config,
    code: &str,
    types: &[&str],
    skip_failed: bool,
    prefetched_dlsite: Option<dlsite::CoverUrls>,
    prefetched_fallback: Option<dlsite::CoverUrls>,
) -> CoverDownloadResult {
    let failed = resolve_cover_result(types, &[], skip_failed);
    let Some(work_id) = work_number(code) else {
        return failed;
    };
    if get_id_type_number(work_id) == 3 {
        return if skip_failed {
            CoverDownloadResult::Skipped
        } else {
            CoverDownloadResult::Failed
        };
    }
    let mut missing: Vec<_> = ["main", "sam", "240x240"]
        .into_iter()
        .filter(|kind| types.contains(kind))
        .collect();
    if missing.is_empty() {
        return failed;
    }
    let Ok(client) = dlsite::build_http_client(cfg, cfg.dlsite_timeout) else {
        return failed;
    };
    if let Err(error) = fs::create_dir_all(&cfg.cover_folder_dir).await {
        tracing::warn!(code, %error, "无法创建封面目录");
        return failed;
    }
    let urls = if prefetched_dlsite.is_none() && prefetched_fallback.is_none() {
        dlsite::get_dlsite_cover_urls(cfg, work_id).await
    } else {
        prefetched_dlsite
    };
    let mut saved = download_available(cfg, &client, code, &missing, urls).await;
    missing.retain(|kind| !saved.contains(kind));
    if !missing.is_empty() {
        let fallback = match prefetched_fallback {
            Some(urls) => Some(urls),
            None => asmr_one::get_asmr_one_cover_urls(cfg, work_id).await,
        };
        saved.extend(download_available(cfg, &client, code, &missing, fallback).await);
    }
    resolve_cover_result(types, &saved, skip_failed)
}

#[cfg(test)]
mod tests {
    use super::CoverDownloadResult::*;
    use super::*;

    #[test]
    fn cover_success_depends_on_requested_primary_images() {
        let all = ["main", "sam", "240x240"];
        assert_eq!(resolve_cover_result(&all, &["sam"], false), Failed);
        assert_eq!(resolve_cover_result(&all, &["sam"], true), Skipped);
        assert_eq!(resolve_cover_result(&all, &["main"], true), Added);
        assert_eq!(resolve_cover_result(&all, &["240x240"], false), Added);
        assert_eq!(resolve_cover_result(&["sam"], &["sam"], false), Added);
        assert_eq!(resolve_cover_result(&[], &[], false), Failed);
    }
}
