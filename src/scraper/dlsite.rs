use super::{creator, hvdb, retry_get, work_number};
use crate::config::Config;
use crate::db::works::{IdName, UuidName, WorkMetadataInput};
use crate::error::{AppError, AppResult};
use crate::id_converter::{circle_code_to_id, get_id_type_string_from_id, id_number_to_code};
use aes::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};
use base64::{engine::general_purpose::STANDARD, Engine};
use bytes::Bytes;
use regex::Regex;
use reqwest::Client;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

#[derive(Debug, Clone, Default)]
pub struct CoverUrls {
    pub main: Option<String>,
    pub sam: Option<String>,
    pub size_240: Option<String>,
}

impl CoverUrls {
    pub fn get(&self, kind: &str) -> Option<&str> {
        match kind {
            "main" => self.main.as_deref(),
            "sam" => self.sam.as_deref(),
            "240x240" => self.size_240.as_deref(),
            _ => None,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.main.is_none() && self.sam.is_none() && self.size_240.is_none()
    }

    pub fn merge_fallback(self, fallback: Self) -> Self {
        Self {
            main: self.main.or(fallback.main),
            sam: self.sam.or(fallback.sam),
            size_240: self.size_240.or(fallback.size_240),
        }
    }
}

#[derive(Debug, Clone)]
pub struct DlsiteDynamicMeta {
    pub dl_count: i64,
    pub price: i64,
    pub review_count: i64,
    pub rate_count: i64,
    pub rate_average_2dp: f64,
    pub rate_count_detail: Value,
    pub rank: Option<Value>,
    pub translation_lang: Option<String>,
    pub original_work_id: i64,
}

pub fn default_nva() -> UuidName {
    creator("N/A")
}

type HttpClientCache = HashMap<(Option<String>, u64), Client>;

fn lock_http_client_cache() -> MutexGuard<'static, HttpClientCache> {
    static CACHE: OnceLock<Mutex<HttpClientCache>> = OnceLock::new();
    CACHE
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|error| error.into_inner())
}

pub fn clear_http_client_cache() {
    let mut cache = lock_http_client_cache();
    cache.clear();
    cache.shrink_to_fit();
}

pub fn build_http_client(cfg: &Config, timeout_ms: u64) -> AppResult<Client> {
    let key = (cfg.http_proxy_url(), timeout_ms);
    let mut cache = lock_http_client_cache();
    if let Some(client) = cache.get(&key) {
        return Ok(client.clone());
    }

    let mut builder = Client::builder()
        .user_agent(concat!("kikoeru-express/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_millis(timeout_ms))
        .pool_max_idle_per_host(8)
        .pool_idle_timeout(Duration::from_secs(30))
        .tcp_keepalive(Duration::from_secs(30));
    if let Some(url) = key.0.as_deref() {
        let proxy = reqwest::Proxy::all(url)
            .map_err(|error| AppError::internal(format!("代理配置无效: {error}")))?;
        builder = builder.proxy(proxy);
    }
    let client = builder
        .build()
        .map_err(|error| AppError::internal(format!("创建 HTTP 客户端失败: {error}")))?;
    if cache.len() >= 16 {
        cache.clear();
    }
    cache.insert(key, client.clone());
    Ok(client)
}

const ENCRYPTED_FIELD: &str = "cbhTTWyymp4juQYGI8YzMbtFs54HDEsCcYQ";

pub fn decrypt_kikoeru_meta_if_needed(val: Value, crypto_key_b64: &str) -> AppResult<Value> {
    let Some(encrypted) = val.get(ENCRYPTED_FIELD).and_then(Value::as_str) else {
        return Ok(val);
    };
    if encrypted.is_empty() || crypto_key_b64.is_empty() {
        return Ok(val);
    }
    let key_iv = STANDARD
        .decode(crypto_key_b64.trim())
        .map_err(|_| AppError::internal("metaCryptoKey 不是有效的 Base64"))?;
    if key_iv.len() != 48 {
        return Err(AppError::internal("metaCryptoKey 解码后长度不为 48 字节"));
    }
    let (key, iv) = key_iv.split_at(32);
    let mut ciphertext = hex::decode(encrypted)
        .map_err(|_| AppError::BadGateway("KikoeruMeta 密文格式无效".into()))?;
    let cipher = cbc::Decryptor::<aes::Aes256>::new_from_slices(key, iv)
        .map_err(|_| AppError::internal("metaCryptoKey 密钥格式无效"))?;
    let plaintext = cipher
        .decrypt_padded_mut::<Pkcs7>(&mut ciphertext)
        .map_err(|_| AppError::BadGateway("KikoeruMeta 解密失败".into()))?;
    serde_json::from_slice(plaintext)
        .map_err(|_| AppError::BadGateway("KikoeruMeta 解密结果不是 JSON".into()))
}

pub fn translation_lang_to_locale(trans_lang: Option<&str>, default_lang: &str) -> String {
    match trans_lang {
        Some("CHI_HANS") => "zh-cn",
        Some("CHI_HANT") => "zh-tw",
        _ => default_lang,
    }
    .to_owned()
}

#[derive(Clone, Copy)]
enum Api {
    Static,
    Dynamic,
}

impl Api {
    fn urls(self, cfg: &Config, code: &str, locale: &str) -> [String; 2] {
        let (official, endpoint) = match self {
            Self::Static => ("maniax/api/=/product.json?workno", "static"),
            Self::Dynamic => ("maniax-touch/product/info/ajax?product_id", "dynamic"),
        };
        let server = cfg.kikoeru_meta_server_url.trim_end_matches('/');
        let locale = urlencoding::encode(locale);
        [
            format!("https://www.dlsite.com/{official}={code}&locale={locale}"),
            format!("{server}/api/{endpoint}/{code}?locale={locale}"),
        ]
    }

    fn unpack(self, mut raw: Value, code: &str) -> AppResult<Value> {
        if raw.get(ENCRYPTED_FIELD).is_some() {
            return Err(AppError::BadGateway(
                "KikoeruMeta 需要有效的 metaCryptoKey".into(),
            ));
        }
        if let Some(data) = raw.get_mut("data") {
            raw = data.take();
        }
        match self {
            Self::Static => {
                let item = match raw {
                    Value::Array(items) => items.into_iter().next().unwrap_or_default(),
                    other => other,
                };
                if !item.as_object().is_some_and(|object| !object.is_empty()) {
                    return Err(AppError::BadGateway(format!("{code} 静态元数据为空")));
                }
                Ok(item)
            }
            Self::Dynamic => Ok(raw.get_mut(code).map(Value::take).unwrap_or_default()),
        }
    }
}

trait MetadataTransport {
    async fn get_metadata(&self, cfg: &Config, url: &str, locale: &str) -> AppResult<Bytes>;
}

impl MetadataTransport for Client {
    async fn get_metadata(&self, cfg: &Config, url: &str, locale: &str) -> AppResult<Bytes> {
        retry_get(cfg, self, url, Some(locale)).await
    }
}

struct StaticWork {
    source_id: i64,
    raw: Value,
}

struct Dlsite<'cfg, Transport = Client> {
    cfg: &'cfg Config,
    client: Transport,
}

impl<'cfg> Dlsite<'cfg> {
    fn new(cfg: &'cfg Config) -> AppResult<Self> {
        Ok(Self {
            cfg,
            client: build_http_client(cfg, cfg.dlsite_timeout)?,
        })
    }
}

impl<Transport: MetadataTransport> Dlsite<'_, Transport> {
    async fn fetch(&self, api: Api, code: &str, locale: &str) -> AppResult<Value> {
        let mut failures = Vec::new();
        for url in api.urls(self.cfg, code, locale) {
            let result = self
                .client
                .get_metadata(self.cfg, &url, locale)
                .await
                .and_then(|bytes| {
                    serde_json::from_slice(&bytes)
                        .map_err(|error| AppError::BadGateway(format!("元数据格式无效: {error}")))
                })
                .and_then(|raw| decrypt_kikoeru_meta_if_needed(raw, &self.cfg.meta_crypto_key))
                .and_then(|raw| api.unpack(raw, code));
            match result {
                Ok(data) => return Ok(data),
                Err(error) => failures.push(error.to_string()),
            }
        }
        Err(AppError::BadGateway(format!(
            "[{code}] 所有元数据源请求失败: {}",
            failures.join("; ")
        )))
    }

    async fn static_work(&self, work_id: i64, locale: &str) -> AppResult<StaticWork> {
        let code = id_number_to_code(work_id);
        let direct_error = match self.fetch(Api::Static, &code, locale).await {
            Ok(raw) => {
                return Ok(StaticWork {
                    source_id: work_id,
                    raw,
                })
            }
            Err(error) => error,
        };
        if let Some(parent_id) = work_id.checked_sub(1) {
            let parent_code = id_number_to_code(parent_id);
            if let Ok(parent) = self.fetch(Api::Static, &parent_code, locale).await {
                if child_codes(&parent).any(|child| child == code) {
                    return Ok(StaticWork {
                        source_id: parent_id,
                        raw: parent,
                    });
                }
            }
        }
        Err(direct_error)
    }

    async fn dynamic_record(&self, code: &str) -> Option<Value> {
        match self.fetch(Api::Dynamic, code, &self.cfg.tag_language).await {
            Ok(data) => data.is_object().then_some(data),
            Err(error) => {
                tracing::debug!(code, %error, "DLsite 动态元数据请求失败");
                None
            }
        }
    }

    async fn dynamic_work(
        &self,
        work_id: i64,
        initial: Option<&StaticWork>,
    ) -> AppResult<DlsiteDynamicMeta> {
        let code = id_number_to_code(work_id);
        let mut record = self.dynamic_record(&code).await;
        let fallback = if initial.is_none() && record.is_none() {
            Some(self.static_work(work_id, &self.cfg.tag_language).await?)
        } else {
            None
        };
        let static_work = initial.or(fallback.as_ref());
        if let Some(work) = static_work.filter(|_| record.is_none()) {
            for candidate in dynamic_candidates(&work.raw, &code) {
                record = self.dynamic_record(candidate).await;
                if record.is_some() {
                    break;
                }
            }
        }
        let data = record.unwrap_or_default();
        let translation = match static_work {
            Some(work) if work.source_id == work_id => &work.raw["translation_info"],
            Some(_) => &Value::Null,
            None => &data["translation_info"],
        };
        let mut meta = DlsiteDynamicMeta::from_raw(work_id, &data);
        if translation["is_original"] != true {
            if let Some(original_id) = translation["original_workno"]
                .as_str()
                .and_then(work_number)
            {
                meta.original_work_id = original_id;
                meta.translation_lang = translation["lang"].as_str().map(str::to_owned);
            }
        }
        if meta.rate_average_2dp == 0.0 {
            if let Some(parent) = data["translation_info"]["parent_workno"]
                .as_str()
                .filter(|&parent| parent != code && work_number(parent).is_some())
            {
                if let Some(parent_data) = self.dynamic_record(parent).await {
                    meta.rate_average_2dp = rating(&parent_data);
                }
            }
        }
        Ok(meta)
    }
}

fn child_codes(work: &Value) -> impl Iterator<Item = &str> {
    work["translation_info"]["child_worknos"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

fn dynamic_candidates<'a>(work: &'a Value, code: &str) -> Vec<&'a str> {
    let translation = &work["translation_info"];
    let mut seen = HashSet::new();
    [
        &work["workno"],
        &translation["original_workno"],
        &translation["parent_workno"],
    ]
    .into_iter()
    .filter_map(Value::as_str)
    .chain(child_codes(work))
    .filter(|&candidate| {
        candidate != code && work_number(candidate).is_some() && seen.insert(candidate)
    })
    .collect()
}

fn count(value: &Value) -> i64 {
    value
        .as_i64()
        .or_else(|| value.as_str()?.parse().ok())
        .unwrap_or(0)
}

fn rating(data: &Value) -> f64 {
    let value = &data["rate_average_2dp"];
    value
        .as_f64()
        .or_else(|| value.as_str()?.parse().ok())
        .filter(|rate| rate.is_finite())
        .unwrap_or(0.0)
}

impl DlsiteDynamicMeta {
    pub(super) fn from_raw(work_id: i64, data: &Value) -> Self {
        Self {
            dl_count: count(&data["dl_count"]),
            price: count(&data["price"]),
            review_count: count(&data["review_count"]),
            rate_count: count(&data["rate_count"]),
            rate_average_2dp: rating(data),
            rate_count_detail: Value::Array(
                data["rate_count_detail"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default(),
            ),
            rank: data["rank"]
                .as_array()
                .filter(|items| !items.is_empty())
                .cloned()
                .map(Value::Array),
            translation_lang: None,
            original_work_id: work_id,
        }
    }
}

fn circle(work: &Value) -> AppResult<IdName> {
    let id = work["maker_id"]
        .as_str()
        .filter(|code| code.len() <= 20)
        .and_then(circle_code_to_id)
        .ok_or_else(|| AppError::BadGateway("DLsite 社团编号无效".into()))?;
    Ok(IdName {
        id,
        name: work["maker_name"].as_str().unwrap_or_default().to_owned(),
    })
}

fn illustrator_names(field: &Value) -> Vec<UuidName> {
    let entries = field
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_else(|| std::slice::from_ref(field));
    let mut seen = HashSet::new();
    entries
        .iter()
        .filter_map(|entry| entry.as_str().or_else(|| entry["name"].as_str()))
        .map(str::trim)
        .filter(|&name| !name.is_empty() && seen.insert(name))
        .map(creator)
        .collect()
}

fn extract_work(
    work_id: i64,
    work: &Value,
    dynamic: DlsiteDynamicMeta,
) -> AppResult<WorkMetadataInput> {
    static DATE: LazyLock<Result<Regex, regex::Error>> =
        LazyLock::new(|| Regex::new(r"[0-9]{4}-[0-9]{2}-[0-9]{2}"));
    let date = work["regist_date"]
        .as_str()
        .filter(|date| !date.is_empty())
        .or_else(|| work["update_date"].as_str().filter(|date| !date.is_empty()))
        .unwrap_or("1970-01-01");
    let release = DATE
        .as_ref()
        .ok()
        .and_then(|pattern| pattern.find(date))
        .map_or("", |matched| matched.as_str());
    let title = work["product_name"].as_str().unwrap_or_default();
    let title = title
        .strip_suffix("] | DLsite")
        .and_then(|base| base.split_once(" ["))
        .filter(|(_, maker)| !maker.is_empty())
        .map_or(title, |(title, _)| title);
    let mut illustrators = illustrator_names(&work["creaters"]["illust_by"]);
    if illustrators.is_empty() {
        illustrators = illustrator_names(&work["original_illust"]);
    }
    Ok(WorkMetadataInput {
        id: work_id,
        root_folder_name: String::new(),
        dir: String::new(),
        title: title.to_owned(),
        circle: circle(work)?,
        nsfw: work["age_category"] == 3,
        release: release.to_owned(),
        dl_count: dynamic.dl_count,
        price: dynamic.price,
        review_count: dynamic.review_count,
        rate_count: dynamic.rate_count,
        rate_average_2dp: dynamic.rate_average_2dp,
        rate_count_detail: dynamic.rate_count_detail,
        rank: dynamic.rank,
        lyric_status: String::new(),
        original_work_id: dynamic.original_work_id,
        tags: super::tags_from_json(&work["genres"]),
        vas: super::voices_from_json(&work["creaters"]["voice_by"]),
        illustrators,
        translation_lang: dynamic.translation_lang,
    })
}

pub async fn scrape_dlsite_work(cfg: &Config, work_id: i64) -> AppResult<WorkMetadataInput> {
    scrape_dlsite_work_with_covers(cfg, work_id)
        .await
        .map(|(meta, _)| meta)
}

pub async fn scrape_dlsite_work_with_covers(
    cfg: &Config,
    work_id: i64,
) -> AppResult<(WorkMetadataInput, Option<CoverUrls>)> {
    scrape_work(&Dlsite::new(cfg)?, work_id).await
}

async fn scrape_work(
    dlsite: &Dlsite<'_, impl MetadataTransport>,
    work_id: i64,
) -> AppResult<(WorkMetadataInput, Option<CoverUrls>)> {
    let cfg = dlsite.cfg;
    let mut data = dlsite.static_work(work_id, &cfg.tag_language).await?;
    let dynamic = dlsite.dynamic_work(work_id, Some(&data)).await?;
    let locale = translation_lang_to_locale(dynamic.translation_lang.as_deref(), &cfg.tag_language);
    let mut cover_urls = extract_cover_urls(&data.raw);
    if locale != cfg.tag_language {
        data = dlsite.static_work(work_id, &locale).await?;
        cover_urls = match (extract_cover_urls(&data.raw), cover_urls) {
            (Some(localized), Some(initial)) => Some(localized.merge_fallback(initial)),
            (Some(localized), None) => Some(localized),
            (None, initial) => initial,
        };
    }
    let mut work = extract_work(work_id, &data.raw, dynamic)?;
    if work.vas.is_empty() && get_id_type_string_from_id(work_id) == "RJ" {
        match hvdb::scrape_hvdb_vas(cfg, work_id).await {
            Ok(voices) => work.vas = voices,
            Err(error) => tracing::debug!(work_id, %error, "HVDB 声优抓取失败"),
        }
    }
    if work.vas.is_empty() {
        work.vas.push(default_nva());
    }
    if work.original_work_id != work_id
        && work.original_work_id != 0
        && data.source_id != work.original_work_id
    {
        match dlsite
            .static_work(work.original_work_id, &locale)
            .await
            .and_then(|data| circle(&data.raw))
        {
            Ok(original) => work.circle = original,
            Err(error) => tracing::debug!(work_id, %error, "无法获取原作社团，保留译作社团"),
        }
    }
    Ok((work, cover_urls))
}

pub async fn scrape_dlsite_dynamic_only(
    cfg: &Config,
    work_id: i64,
) -> AppResult<DlsiteDynamicMeta> {
    Dlsite::new(cfg)?.dynamic_work(work_id, None).await
}

fn extract_cover_urls(work: &Value) -> Option<CoverUrls> {
    let url = |image: &Value| {
        let url = image["url"].as_str().filter(|url| !url.is_empty())?;
        Some(if url.starts_with("//") {
            format!("https:{url}")
        } else {
            url.to_owned()
        })
    };
    let urls = CoverUrls {
        main: url(&work["image_main"]),
        sam: url(&work["image_thum"]),
        size_240: work["image_main"]["resize_url"]
            .as_str()
            .filter(|url| !url.is_empty())
            .map(|url| {
                format!(
                    "https://img.dlsite.jp/{}_240x240.jpg",
                    url.trim_start_matches('/')
                )
            }),
    };
    (!urls.is_empty()).then_some(urls)
}

pub async fn get_dlsite_cover_urls(cfg: &Config, work_id: i64) -> Option<CoverUrls> {
    let work = Dlsite::new(cfg)
        .ok()?
        .static_work(work_id, &cfg.tag_language)
        .await
        .ok()?;
    extract_cover_urls(&work.raw)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::id_converter::name_to_uuid;
    use crate::scraper::{download_cover_images_with_prefetched, CoverDownloadResult};
    use reqwest::dns::{Name, Resolve, Resolving};
    use serde_json::json;
    use std::cell::RefCell;
    use std::sync::Arc;

    static CACHE_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    #[derive(Default)]
    struct RecordingResolver(Mutex<Vec<String>>);

    impl Resolve for RecordingResolver {
        fn resolve(&self, name: Name) -> Resolving {
            self.0.lock().unwrap().push(name.as_str().to_owned());
            Box::pin(async { Err("offline".into()) })
        }
    }

    fn install_recording_client(cfg: &Config) -> Arc<RecordingResolver> {
        let resolver = Arc::new(RecordingResolver::default());
        let client = Client::builder()
            .no_proxy()
            .dns_resolver(resolver.clone())
            .build()
            .unwrap();
        let key = (cfg.http_proxy_url(), cfg.dlsite_timeout);
        build_http_client(cfg, cfg.dlsite_timeout).unwrap();
        assert!(lock_http_client_cache().insert(key, client).is_some());
        resolver
    }

    #[test]
    fn http_client_cache_reuses_matching_clients_and_releases_them_on_clear() {
        let _guard = CACHE_TEST_LOCK.blocking_lock();
        let cfg = Config {
            http_proxy_host: "proxy.example".into(),
            http_proxy_port: 8080,
            ..Config::default()
        };
        let resolver = install_recording_client(&cfg);
        let shared = build_http_client(&cfg, cfg.dlsite_timeout).unwrap();
        let _different_timeout = build_http_client(&cfg, cfg.dlsite_timeout + 1).unwrap();
        let _no_proxy = build_http_client(&Config::default(), cfg.dlsite_timeout).unwrap();
        clear_http_client_cache();
        assert_eq!(lock_http_client_cache().capacity(), 0);
        assert!(Arc::strong_count(&resolver) > 1);
        drop(shared);
        assert_eq!(Arc::strong_count(&resolver), 1);
    }

    #[tokio::test]
    async fn prefetched_covers_skip_metadata_requests_and_retry_failed_images() {
        let _guard = CACHE_TEST_LOCK.lock().await;
        let root = tempfile::tempdir().unwrap();
        let cfg = Config {
            cover_folder_dir: root.path().to_string_lossy().into_owned(),
            retry: 0,
            ..Config::default()
        };
        let resolver = install_recording_client(&cfg);
        let covers = |host: &str| CoverUrls {
            main: Some(format!("https://{host}/main.jpg")),
            ..Default::default()
        };
        for primary in [Some(covers("primary.invalid")), None] {
            let result = download_cover_images_with_prefetched(
                &cfg,
                "RJ000001",
                &["main"],
                false,
                primary,
                Some(covers("fallback.invalid")),
            )
            .await;
            assert_eq!(result, CoverDownloadResult::Failed);
        }
        clear_http_client_cache();
        assert_eq!(
            *resolver.0.lock().unwrap(),
            ["primary.invalid", "fallback.invalid", "fallback.invalid"]
        );
    }

    #[test]
    fn decrypts_aes_cbc_fixture_and_rejects_invalid_inputs() {
        let key = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8gISIjJCUmJygpKissLS4v";
        let encrypted = json!({ (ENCRYPTED_FIELD): concat!(
            "8b08ea835ff29fd9a46f4f316c55b7b67ab0e74408875fba",
            "5a7577559a878176ff651381e62a43f60d906560b3c2d6f1"
        ) });
        let plain = json!({"data": [{"product_name": "作品"}]});
        assert_eq!(
            decrypt_kikoeru_meta_if_needed(encrypted.clone(), key).unwrap(),
            plain
        );
        assert_eq!(
            decrypt_kikoeru_meta_if_needed(plain.clone(), "").unwrap(),
            plain
        );
        assert_eq!(
            decrypt_kikoeru_meta_if_needed(encrypted.clone(), "").unwrap(),
            encrypted
        );
        assert!(decrypt_kikoeru_meta_if_needed(encrypted.clone(), "AQID").is_err());
        assert!(decrypt_kikoeru_meta_if_needed(encrypted, "not base64").is_err());
        for bad in ["zz", "00", "00000000000000000000000000000000"] {
            assert!(decrypt_kikoeru_meta_if_needed(json!({(ENCRYPTED_FIELD):bad}), key).is_err());
        }
    }

    #[test]
    fn distinguishes_empty_dynamic_from_failed_static_and_maps_locales() {
        for empty in [json!([]), json!({}), Value::Null] {
            assert!(Api::Static
                .unpack(json!({"data":empty}), "RJ000001")
                .is_err());
            assert!(Api::Dynamic.unpack(empty, "RJ000001").unwrap().is_null());
        }
        assert_eq!(
            translation_lang_to_locale(Some("CHI_HANS"), "ja-jp"),
            "zh-cn"
        );
        assert_eq!(
            translation_lang_to_locale(Some("CHI_HANT"), "ja-jp"),
            "zh-tw"
        );
        assert_eq!(translation_lang_to_locale(Some("ENG"), "ja-jp"), "ja-jp");
        assert_eq!(translation_lang_to_locale(None, "zh-cn"), "zh-cn");
    }

    #[test]
    fn extracts_illustrators_in_order_and_uses_original_only_as_fallback() {
        let mut data = json!({
            "product_name":"作品 [サークル] | DLsite", "maker_id":"BG00123", "maker_name":"社団",
            "age_category":3, "update_date":"2025-03-02 01:02:03", "genres":[{"id":1,"name":"学園"}],
            "creaters":{"voice_by":[{"name":"VA"}], "illust_by":[{"name":" 絵師 "},{"name":"絵師"},{"name":""},{"name":"画家"}]},
            "original_illust":[" 別名 ", {"name":"作者"}, null, {"name":"別名"}]
        });
        let extract = |data: &Value| {
            extract_work(1, data, DlsiteDynamicMeta::from_raw(1, &Value::Null)).unwrap()
        };
        let work = extract(&data);
        assert_eq!(work.title, "作品");
        assert_eq!(work.circle.id, 1_000_000_123);
        assert_eq!(work.release, "2025-03-02");
        assert!(work.nsfw);
        assert_eq!(work.tags[0].name, "学園");
        assert_eq!(work.vas[0].id, name_to_uuid("VA"));
        assert_eq!(work.illustrators.len(), 2);
        assert_eq!(work.illustrators[0].id, name_to_uuid("絵師"));
        assert_eq!(work.illustrators[1].name, "画家");
        data["creaters"]["illust_by"] = json!([]);
        let fallback = extract(&data);
        assert_eq!(fallback.illustrators.len(), 2);
        assert_eq!(fallback.illustrators[0].name, "別名");
        assert_eq!(fallback.illustrators[1].name, "作者");
        data["creaters"] = json!([]);
        data["original_illust"] = json!(" 絵師 ");
        assert_eq!(extract(&data).illustrators[0].name, "絵師");
        data["original_illust"] = Value::Null;
        assert!(extract(&data).illustrators.is_empty());
        assert_eq!(default_nva().id, name_to_uuid("N/A"));
    }

    #[test]
    fn preserves_candidate_order_and_excludes_self_and_duplicates() {
        let work = json!({"workno":"RJ000002", "translation_info":{
            "original_workno":"RJ000003", "parent_workno":"RJ000004",
            "child_worknos":["RJ000001", "RJ000002", "RJ000005", "RJ000006"]
        }});
        assert_eq!(
            dynamic_candidates(&work, "RJ000001"),
            ["RJ000002", "RJ000003", "RJ000004", "RJ000005", "RJ000006"]
        );
    }

    #[test]
    fn cover_urls_handle_protocol_relative_urls_and_missing_fields() {
        let urls = extract_cover_urls(&json!({
            "image_main":{"url":"//example.org/main.jpg","resize_url":"resize/main"},
            "image_thum":{"url":"https://example.org/sample.jpg"}
        }))
        .unwrap();
        assert_eq!(urls.get("main"), Some("https://example.org/main.jpg"));
        assert_eq!(urls.get("sam"), Some("https://example.org/sample.jpg"));
        assert_eq!(
            urls.get("240x240"),
            Some("https://img.dlsite.jp/resize/main_240x240.jpg")
        );
        assert_eq!(urls.get("other"), None);
        assert!(extract_cover_urls(&json!({})).is_none());
    }

    #[test]
    fn partial_localized_covers_keep_initial_sample_and_resized_urls() {
        let initial = extract_cover_urls(&json!({
            "image_main":{"url":"//example.org/main.jpg","resize_url":"resize/main"},
            "image_thum":{"url":"//example.org/sample.jpg"}
        }))
        .unwrap();
        let localized = extract_cover_urls(&json!({
            "image_main":{"url":"//example.org/localized.jpg"}
        }))
        .unwrap();

        let merged = localized.merge_fallback(initial);
        assert_eq!(
            merged.get("main"),
            Some("https://example.org/localized.jpg")
        );
        assert_eq!(merged.get("sam"), Some("https://example.org/sample.jpg"));
        assert_eq!(
            merged.get("240x240"),
            Some("https://img.dlsite.jp/resize/main_240x240.jpg")
        );
    }

    #[derive(Default)]
    struct MockMirror {
        requests: RefCell<Vec<String>>,
    }

    impl MetadataTransport for MockMirror {
        async fn get_metadata(&self, _: &Config, url: &str, locale: &str) -> AppResult<Bytes> {
            let uri = url::Url::parse(url).unwrap();
            if uri.domain() == Some("www.dlsite.com") {
                return Err(AppError::BadGateway("HTTP 403".into()));
            }
            assert_eq!(uri.domain(), Some("mirror.example"));
            let path = uri.path();
            let query = uri.query().unwrap_or_default();
            assert_eq!(query, format!("locale={locale}"));
            self.requests.borrow_mut().push(format!("{path}?{query}"));
            let data = match path {
                "/api/static/RJ000101" => json!([{
                    "workno":"RJ000100", "maker_id":"RG00001", "product_name":query,
                    "image_main":{"url": if locale == "ja-jp" { "//example.org/101.jpg" } else { "" }},
                    "image_thum":{"url": if locale == "ja-jp" { "" } else { "//example.org/101-sam.jpg" }},
                    "creaters":{"voice_by":[{"name":"VA"}]},
                    "translation_info":{"original_workno":"RJ000100", "lang":"CHI_HANT"}
                }]),
                "/api/static/RJ000100" => json!([{"maker_id":"RG00002", "maker_name":"Original"}]),
                "/api/dynamic/RJ000100" => json!({"RJ000100":{
                    "dl_count":"77", "translation_info":{"parent_workno":"RJ000099"}
                }}),
                "/api/dynamic/RJ000099" => json!({"RJ000099":{"rate_average_2dp":4.56}}),
                "/api/static/RJ000200" => json!([{
                    "workno":"RJ000200", "maker_id":"RG00003", "product_name":"Parent",
                    "creaters":{"voice_by":[{"name":"VA"}]},
                    "translation_info":{"child_worknos":["RJ000201"],"original_workno":"RJ000199","lang":"CHI_HANS"}
                }]),
                "/api/dynamic/RJ000200" => json!({"RJ000200":{"price":100}}),
                "/api/static/RJ000300" => {
                    json!([{"translation_info":{"child_worknos":["RJ000302"]}}])
                }
                _ => json!([]),
            };
            Ok(Bytes::from(json!({"data":data}).to_string()))
        }
    }

    #[tokio::test]
    async fn mirror_fallback_reuses_static_data_and_checks_parent_and_locale() {
        let cfg = Config {
            kikoeru_meta_server_url: "https://mirror.example/".into(),
            tag_language: "ja-jp".into(),
            ..Config::default()
        };
        let client = Dlsite {
            cfg: &cfg,
            client: MockMirror::default(),
        };
        let (translation, covers) = scrape_work(&client, 101).await.unwrap();
        assert_eq!(translation.title, "locale=zh-tw");
        let covers = covers.unwrap();
        assert_eq!(covers.get("main"), Some("https://example.org/101.jpg"));
        assert_eq!(covers.get("sam"), Some("https://example.org/101-sam.jpg"));
        assert_eq!(translation.circle.name, "Original");
        assert_eq!(translation.original_work_id, 100);
        assert_eq!(translation.dl_count, 77);
        assert_eq!(translation.rate_average_2dp, 4.56);
        let (child, covers) = scrape_work(&client, 201).await.unwrap();
        assert!(covers.is_none());
        assert_eq!(child.title, "Parent");
        assert_eq!(child.price, 100);
        assert_eq!(child.id, 201);
        assert_eq!(child.original_work_id, 201);
        assert_eq!(child.translation_lang, None);
        assert!(scrape_work(&client, 301).await.is_err());
        assert_eq!(
            client
                .dynamic_work(99, None)
                .await
                .unwrap()
                .rate_average_2dp,
            4.56
        );
        let requests = client.client.requests.into_inner();
        for path in [
            "RJ000101?locale=ja-jp",
            "RJ000101?locale=zh-tw",
            "RJ000100?locale=zh-tw",
            "RJ000201?locale=ja-jp",
            "RJ000200?locale=ja-jp",
        ] {
            let expected = format!("/api/static/{path}");
            assert_eq!(
                requests
                    .iter()
                    .filter(|&actual| *actual == expected)
                    .count(),
                1,
                "{path}"
            );
        }
        assert!(!requests
            .iter()
            .any(|path| path.starts_with("/api/static/RJ000099")));
    }
}
