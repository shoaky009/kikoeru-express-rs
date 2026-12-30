use crate::error::{AppError, AppResult};
use crate::fs::local::{build_glob_set, normalize_nfc};
use crate::fs::provider::{
    join_posix, FileSystemProvider, FsEntry, FsStat, MediaMode, MediaTarget, RootFolderKind,
};
use crate::fs::source_ua::get_source_user_agent;
use async_trait::async_trait;
use chrono::DateTime;
use globset::GlobSet;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{RwLock, Semaphore};

const DEFAULT_TIMEOUT_MS: u64 = 15_000;
const DEFAULT_RAW_URL_TTL_MS: u64 = 60 * 60 * 1000;
const EXTERNAL_URL_TTL_MS: u64 = 5 * 60 * 1000;
const NAME_MAP_TTL: Duration = Duration::from_secs(5 * 60);
const NAME_MAP_CACHE_MAX: usize = 512;
const URL_CACHE_MAX: usize = 512;
const MAX_CONCURRENCY: usize = 8;
const PAGE_SIZE: usize = 200;

#[derive(Debug, Deserialize)]
struct ApiResponse<T> {
    code: i64,
    #[serde(default)]
    message: String,
    data: Option<T>,
}

#[derive(Debug, Deserialize)]
struct RawEntry {
    name: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    is_dir: bool,
    #[serde(default)]
    modified: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ListData {
    #[serde(default)]
    content: Option<Vec<RawEntry>>,
}

struct CachedNameMap {
    map: HashMap<String, String>,
    at: Instant,
}

struct CachedUrl {
    url: String,
    expires_at: Instant,
}

fn parse_iso_ms(val: Option<&str>) -> i64 {
    val.and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.timestamp_millis())
        .unwrap_or(0)
}

pub struct OpenListProvider {
    name: String,
    base_url: String,
    base_path: String,
    username: String,
    password: String,
    raw_url_ttl: Duration,
    exclude_globs: GlobSet,
    client: reqwest::Client,
    semaphore: Arc<Semaphore>,
    token: RwLock<Option<String>>,
    name_maps: RwLock<HashMap<String, CachedNameMap>>,
    url_cache: RwLock<HashMap<String, CachedUrl>>,
}

impl OpenListProvider {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        name: String,
        url: String,
        base_path: String,
        username: String,
        password: String,
        request_timeout_ms: Option<u64>,
        raw_url_cache_ttl_ms: Option<u64>,
        exclude_patterns: Vec<String>,
    ) -> Self {
        let base_url = url.trim_end_matches('/').to_string();
        let trimmed = base_path.trim().trim_end_matches('/');
        let base_path = if trimmed.is_empty() || trimmed == "/" {
            "/".to_string()
        } else if trimmed.starts_with('/') {
            trimmed.to_string()
        } else {
            format!("/{trimmed}")
        };
        let timeout_ms = request_timeout_ms
            .filter(|&v| v > 0)
            .unwrap_or(DEFAULT_TIMEOUT_MS);
        let raw_url_ttl = Duration::from_millis(
            raw_url_cache_ttl_ms
                .filter(|&v| v > 0)
                .unwrap_or(DEFAULT_RAW_URL_TTL_MS),
        );
        let client = reqwest::Client::builder()
            .timeout(Duration::from_millis(timeout_ms))
            .pool_max_idle_per_host(4)
            .pool_idle_timeout(Duration::from_secs(30))
            .tcp_keepalive(Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        Self {
            name,
            base_url,
            base_path,
            username,
            password,
            raw_url_ttl,
            exclude_globs: build_glob_set(&exclude_patterns),
            client,
            semaphore: Arc::new(Semaphore::new(MAX_CONCURRENCY)),
            token: RwLock::new(None),
            name_maps: RwLock::new(HashMap::new()),
            url_cache: RwLock::new(HashMap::new()),
        }
    }

    async fn login(&self) -> AppResult<String> {
        let url = format!("{}/api/auth/login", self.base_url);
        let res = self
            .client
            .post(&url)
            .json(&json!({ "username": self.username, "password": self.password }))
            .send()
            .await
            .map_err(|e| {
                AppError::internal(format!("OpenList ({}) 登录请求失败: {e}", self.name))
            })?;

        let body: Value = res.json().await.map_err(|e| {
            AppError::internal(format!("OpenList ({}) 登录响应解析失败: {e}", self.name))
        })?;
        let token = body
            .get("data")
            .and_then(|d| d.get("token"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                let msg = body
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("登录未返回 token");
                AppError::internal(format!("OpenList ({}) 鉴权失败：{msg}", self.name))
            })?
            .to_string();

        *self.token.write().await = Some(token.clone());
        Ok(token)
    }

    async fn get_token(&self) -> AppResult<String> {
        if let Some(t) = self.token.read().await.clone() {
            return Ok(t);
        }
        self.login().await
    }

    async fn request_json<T: for<'de> Deserialize<'de>>(
        &self,
        api_path: &str,
        payload: Value,
        allow_not_found: bool,
    ) -> AppResult<Option<T>> {
        for attempt in 0..2 {
            let token = self.get_token().await?;
            let _permit = self
                .semaphore
                .acquire()
                .await
                .map_err(|e| AppError::internal(e.to_string()))?;

            let url = format!("{}{}", self.base_url, api_path);
            let res = self
                .client
                .post(&url)
                .header("Authorization", &token)
                .json(&payload)
                .send()
                .await
                .map_err(|e| AppError::internal(format!("OpenList 请求失败 ({api_path}): {e}")))?;

            let body: ApiResponse<T> = res.json().await.map_err(|e| {
                AppError::internal(format!("OpenList 返回非预期格式 ({api_path}): {e}"))
            })?;

            if body.code == 200 {
                return Ok(body.data);
            }
            if body.code == 401 && attempt == 0 {
                *self.token.write().await = None;
                continue;
            }
            if allow_not_found {
                let lower = body.message.to_lowercase();
                if body.code == 404
                    || lower.contains("not found")
                    || lower.contains("object not found")
                {
                    return Ok(None);
                }
            }
            return Err(AppError::internal(format!(
                "OpenList 接口错误 ({api_path}, code={}): {}",
                body.code, body.message
            )));
        }
        Err(AppError::internal(format!(
            "OpenList ({}) 鉴权失败：token 失效且重登失败",
            self.name
        )))
    }

    async fn api_list(&self, raw_dir: &str) -> AppResult<Vec<RawEntry>> {
        let mut collected = Vec::new();
        for page in 1..=1000 {
            let data: Option<ListData> = self
                .request_json(
                    "/api/fs/list",
                    json!({ "path": raw_dir, "page": page, "per_page": PAGE_SIZE, "refresh": false }),
                    false,
                )
                .await?;
            let content = data.and_then(|d| d.content).unwrap_or_default();
            let count = content.len();
            collected.extend(content);
            if count < PAGE_SIZE {
                break;
            }
        }
        Ok(collected)
    }

    async fn api_get(&self, raw_path: &str, allow_not_found: bool) -> AppResult<Option<Value>> {
        self.request_json("/api/fs/get", json!({ "path": raw_path }), allow_not_found)
            .await
    }

    async fn cache_name_map(&self, raw_dir: &str, content: &[RawEntry]) -> HashMap<String, String> {
        let mut map = HashMap::with_capacity(content.len());
        for item in content {
            map.insert(normalize_nfc(&item.name), item.name.clone());
        }
        let mut cache = self.name_maps.write().await;
        if cache.len() >= NAME_MAP_CACHE_MAX {
            cache.retain(|_, v| v.at.elapsed() < NAME_MAP_TTL);
            if cache.len() >= NAME_MAP_CACHE_MAX {
                cache.clear();
            }
        }
        cache.insert(
            raw_dir.to_string(),
            CachedNameMap {
                map: map.clone(),
                at: Instant::now(),
            },
        );
        map
    }

    async fn get_name_map(&self, raw_dir: &str) -> AppResult<HashMap<String, String>> {
        if let Some(cached) = self.name_maps.read().await.get(raw_dir) {
            if cached.at.elapsed() < NAME_MAP_TTL {
                return Ok(cached.map.clone());
            }
        }
        let content = self.api_list(raw_dir).await?;
        Ok(self.cache_name_map(raw_dir, &content).await)
    }

    async fn to_raw_path(&self, rel_path: &str) -> AppResult<String> {
        let segments: Vec<&str> = rel_path.split('/').filter(|s| !s.is_empty()).collect();
        if segments.is_empty() {
            return Ok(self.base_path.clone());
        }
        let mut raw = self.base_path.clone();
        for seg in segments {
            let seg_nfc = normalize_nfc(seg);
            let map = self.get_name_map(&raw).await?;
            let raw_name = map.get(&seg_nfc).cloned().unwrap_or(seg_nfc);
            if raw == "/" {
                raw = format!("/{raw_name}");
            } else {
                raw = format!("{raw}/{raw_name}");
            }
        }
        Ok(raw)
    }

    fn ttl_for_url(&self, raw_url: &str) -> Duration {
        let same_host = url::Url::parse(raw_url)
            .ok()
            .zip(url::Url::parse(&self.base_url).ok())
            .is_some_and(|(a, b)| {
                a.host_str() == b.host_str()
                    && a.port_or_known_default() == b.port_or_known_default()
            });
        if same_host {
            self.raw_url_ttl
        } else {
            self.raw_url_ttl
                .min(Duration::from_millis(EXTERNAL_URL_TTL_MS))
        }
    }
}

#[async_trait]
impl FileSystemProvider for OpenListProvider {
    fn kind(&self) -> RootFolderKind {
        RootFolderKind::Openlist
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn writable(&self) -> bool {
        false
    }

    async fn init(&self) -> AppResult<()> {
        *self.token.write().await = None;
        self.name_maps.write().await.clear();
        self.url_cache.write().await.clear();
        self.login().await?;
        let info = self.api_get(&self.base_path, true).await?;
        if info.is_none() {
            return Err(AppError::not_found(format!(
                "OpenList 中不存在路径: {} (媒体库 {})",
                self.base_path, self.name
            )));
        }
        Ok(())
    }

    async fn stat(&self, rel_path: &str) -> AppResult<Option<FsStat>> {
        let raw = self.to_raw_path(rel_path).await?;
        let Some(info) = self.api_get(&raw, true).await? else {
            return Ok(None);
        };
        Ok(Some(FsStat {
            is_dir: info.get("is_dir").and_then(Value::as_bool).unwrap_or(false),
            size: info.get("size").and_then(Value::as_u64).unwrap_or(0),
            mtime_ms: parse_iso_ms(info.get("modified").and_then(Value::as_str)),
        }))
    }

    async fn list(&self, rel_path: &str) -> AppResult<Vec<FsEntry>> {
        let raw_dir = self.to_raw_path(rel_path).await?;
        let content = self.api_list(&raw_dir).await?;
        self.cache_name_map(&raw_dir, &content).await;

        let rel_base = normalize_nfc(rel_path.trim_matches('/'));
        let mut entries: Vec<FsEntry> = content
            .into_iter()
            .filter_map(|item| {
                let name = normalize_nfc(&item.name);
                let rel = join_posix(&rel_base, &name);
                if !self.exclude_globs.is_empty() && self.exclude_globs.is_match(&rel) {
                    return None;
                }
                Some(FsEntry {
                    name,
                    rel_path: rel,
                    is_dir: item.is_dir,
                    size: item.size,
                    mtime_ms: parse_iso_ms(item.modified.as_deref()),
                })
            })
            .collect();

        entries.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| crate::fs::tracks::natural_cmp_strings(&a.name, &b.name))
        });
        Ok(entries)
    }

    async fn list_recursive(&self, rel_path: &str) -> AppResult<Vec<FsEntry>> {
        let mut out = Vec::new();
        let mut stack = vec![rel_path.to_string()];
        while let Some(dir) = stack.pop() {
            let entries = self.list(&dir).await?;
            for entry in entries {
                if entry.is_dir {
                    stack.push(entry.rel_path);
                } else {
                    out.push(entry);
                }
            }
        }
        Ok(out)
    }

    async fn read_file(&self, rel_path: &str) -> AppResult<Vec<u8>> {
        let url = self.resolve_source(rel_path).await?;
        let _permit = self
            .semaphore
            .acquire()
            .await
            .map_err(|e| AppError::internal(e.to_string()))?;
        let mut req = self.client.get(&url);
        if let Some(ua) = get_source_user_agent(&url) {
            req = req.header("User-Agent", ua);
        }
        let res = req
            .send()
            .await
            .map_err(|e| AppError::internal(format!("读取远程文件失败: {e}")))?;
        let bytes = res
            .bytes()
            .await
            .map_err(|e| AppError::internal(format!("读取远程文件内容失败: {e}")))?;
        Ok(bytes.to_vec())
    }

    async fn resolve_media(&self, rel_path: &str, _mode: MediaMode) -> AppResult<MediaTarget> {
        Ok(MediaTarget::Redirect(self.resolve_source(rel_path).await?))
    }

    async fn resolve_source(&self, rel_path: &str) -> AppResult<String> {
        if let Some(cached) = self.url_cache.read().await.get(rel_path) {
            if Instant::now() < cached.expires_at {
                return Ok(cached.url.clone());
            }
        }

        let raw = self.to_raw_path(rel_path).await?;
        let info = self.api_get(&raw, false).await?;
        let url = info
            .as_ref()
            .and_then(|v| v.get("raw_url"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| AppError::internal(format!("OpenList 未返回直链: {rel_path}")))?
            .to_string();

        let ttl = self.ttl_for_url(&url);
        let now = Instant::now();
        let mut cache = self.url_cache.write().await;
        if cache.len() >= URL_CACHE_MAX {
            cache.retain(|_, v| now < v.expires_at);
            if cache.len() >= URL_CACHE_MAX {
                cache.clear();
            }
        }
        cache.insert(
            rel_path.to_string(),
            CachedUrl {
                url: url.clone(),
                expires_at: now + ttl,
            },
        );
        Ok(url)
    }

    async fn rename(&self, old_rel: &str, new_rel: &str) -> AppResult<()> {
        let raw_old = self.to_raw_path(old_rel).await?;
        let new_name = new_rel
            .rsplit('/')
            .next()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| AppError::bad_request(format!("非法的目标名称: {new_rel}")))?;

        let _: Option<Value> = self
            .request_json(
                "/api/fs/rename",
                json!({ "path": raw_old, "name": new_name }),
                false,
            )
            .await?;

        self.name_maps.write().await.clear();
        self.url_cache.write().await.clear();
        Ok(())
    }

    fn get_local_path(&self, _rel_path: &str) -> Option<PathBuf> {
        None
    }

    async fn clear_caches(&self) {
        {
            let mut maps = self.name_maps.write().await;
            maps.clear();
            maps.shrink_to_fit();
        }
        {
            let mut urls = self.url_cache.write().await;
            urls.clear();
            urls.shrink_to_fit();
        }
    }
}
