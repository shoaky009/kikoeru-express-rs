use crate::config::{Config, RootFolderConfig};
use crate::error::{AppError, AppResult};
use crate::fs::local::LocalProvider;
use crate::fs::openlist::OpenListProvider;
use async_trait::async_trait;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::RwLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootFolderKind {
    Local,
    Openlist,
}

impl RootFolderKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Openlist => "openlist",
        }
    }
}

#[derive(Debug, Clone)]
pub struct FsEntry {
    /// NFC 规范化后的文件名（不含路径）
    pub name: String,
    /// NFC 规范化后相对媒体库根的 POSIX 路径（无前导斜杠）
    pub rel_path: String,
    pub is_dir: bool,
    pub size: u64,
    pub mtime_ms: i64,
}

#[derive(Debug, Clone)]
pub struct FsStat {
    pub is_dir: bool,
    pub size: u64,
    pub mtime_ms: i64,
}

#[derive(Debug, Clone)]
pub enum MediaTarget {
    Local(PathBuf),
    Redirect(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaMode {
    Stream,
    Download,
}

#[async_trait]
pub trait FileSystemProvider: Send + Sync {
    fn kind(&self) -> RootFolderKind;
    fn name(&self) -> &str;
    fn writable(&self) -> bool;

    async fn init(&self) -> AppResult<()>;
    async fn stat(&self, rel_path: &str) -> AppResult<Option<FsStat>>;
    async fn exists(&self, rel_path: &str) -> AppResult<bool> {
        Ok(self.stat(rel_path).await?.is_some())
    }
    async fn list(&self, rel_path: &str) -> AppResult<Vec<FsEntry>>;
    async fn list_recursive(&self, rel_path: &str) -> AppResult<Vec<FsEntry>>;
    async fn read_file(&self, rel_path: &str) -> AppResult<Vec<u8>>;
    async fn resolve_media(&self, rel_path: &str, mode: MediaMode) -> AppResult<MediaTarget>;
    async fn resolve_source(&self, rel_path: &str) -> AppResult<String>;
    async fn rename(&self, old_rel: &str, new_rel: &str) -> AppResult<()>;
    fn get_local_path(&self, rel_path: &str) -> Option<PathBuf>;
    async fn clear_caches(&self) {}
}

#[derive(Clone)]
pub struct WorkLocation {
    pub provider: Arc<dyn FileSystemProvider>,
    pub root_folder_name: String,
    /// 作品相对媒体库根的 POSIX 路径（无前导/尾随斜杠）
    pub work_rel_path: String,
    pub writable: bool,
}

impl WorkLocation {
    /// 把相对作品目录的 rel_path 拼回相对媒体库根的路径
    pub fn to_root_rel_path(&self, rel_path: &str) -> String {
        join_posix(&self.work_rel_path, rel_path)
    }

    pub fn resolve_track_path(&self, subtitle: Option<&str>, title: &str) -> String {
        match subtitle.filter(|s| !s.is_empty()) {
            Some(sub) => join_posix(&join_posix(&self.work_rel_path, sub), title),
            None => join_posix(&self.work_rel_path, title),
        }
    }

    pub fn require_local_root(&self, feature: &str) -> AppResult<PathBuf> {
        if !self.writable || self.provider.kind() != RootFolderKind::Local {
            return Err(AppError::unsupported_on_remote(
                feature,
                &self.root_folder_name,
            ));
        }
        self.provider
            .get_local_path(&self.work_rel_path)
            .ok_or_else(|| AppError::unsupported_on_remote(feature, &self.root_folder_name))
    }
}

pub fn join_posix(a: &str, b: &str) -> String {
    let a = a.trim_matches('/');
    let b = b.trim_matches('/');
    match (a.is_empty(), b.is_empty()) {
        (true, true) => String::new(),
        (true, false) => b.to_string(),
        (false, true) => a.to_string(),
        (false, false) => format!("{a}/{b}"),
    }
}

pub fn relative_posix(base: &str, full: &str) -> String {
    let base = base.trim_matches('/');
    let full = full.trim_matches('/');
    if base.is_empty() {
        return full.to_string();
    }
    if full == base {
        return String::new();
    }
    if let Some(rest) = full.strip_prefix(base) {
        if let Some(stripped) = rest.strip_prefix('/') {
            return stripped.to_string();
        }
    }
    full.to_string()
}

pub struct ProviderRegistry {
    providers: RwLock<HashMap<String, Arc<dyn FileSystemProvider>>>,
    order: RwLock<Vec<String>>,
}

impl Default for ProviderRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ProviderRegistry {
    pub fn new() -> Self {
        Self {
            providers: RwLock::new(HashMap::new()),
            order: RwLock::new(Vec::new()),
        }
    }

    pub async fn reload(&self, cfg: &Config) {
        let mut map: HashMap<String, Arc<dyn FileSystemProvider>> = HashMap::new();
        let mut order: Vec<String> = Vec::new();

        for rf in &cfg.root_folders {
            let provider: Arc<dyn FileSystemProvider> = match rf {
                RootFolderConfig::Local { name, path } => Arc::new(LocalProvider::new(
                    name.clone(),
                    PathBuf::from(path),
                    cfg.exclude_folder_globs.clone(),
                )),
                RootFolderConfig::Openlist {
                    name,
                    url,
                    base_path,
                    username,
                    password,
                    request_timeout_ms,
                    raw_url_cache_ttl_ms,
                } => Arc::new(OpenListProvider::new(
                    name.clone(),
                    url.clone(),
                    base_path.clone(),
                    username.clone().unwrap_or_default(),
                    password.clone().unwrap_or_default(),
                    *request_timeout_ms,
                    *raw_url_cache_ttl_ms,
                    cfg.exclude_folder_globs.clone(),
                )),
            };

            match provider.init().await {
                Ok(()) => {
                    order.push(rf.name().to_string());
                    map.insert(rf.name().to_string(), provider);
                }
                Err(err) => {
                    tracing::warn!("初始化媒体库 \"{}\" 失败，已跳过: {err}", rf.name());
                }
            }
        }

        *self.providers.write().await = map;
        *self.order.write().await = order;
    }

    pub async fn get(&self, name: &str) -> Option<Arc<dyn FileSystemProvider>> {
        self.providers.read().await.get(name).cloned()
    }

    pub async fn list(&self) -> Vec<Arc<dyn FileSystemProvider>> {
        let map = self.providers.read().await;
        let order = self.order.read().await;
        order
            .iter()
            .filter_map(|name| map.get(name).cloned())
            .collect()
    }

    pub async fn clear_caches(&self) {
        let providers = self.list().await;
        for provider in providers {
            provider.clear_caches().await;
        }
    }

    pub async fn resolve_work(&self, root_folder: &str, dir: &str) -> AppResult<WorkLocation> {
        let provider = self.get(root_folder).await.ok_or_else(|| {
            AppError::internal(format!(
                "找不到媒体库: \"{root_folder}\"，请尝试重启服务器或重新扫描."
            ))
        })?;
        let normalized = dir.replace('\\', "/");
        if normalized.contains('\0')
            || normalized.starts_with('/')
            || normalized.split('/').any(|seg| seg == "..")
        {
            return Err(AppError::forbidden(format!(
                "作品目录路径非法，超出媒体库边界: {dir}"
            )));
        }
        let work_rel_path = normalized.trim_matches('/').to_string();
        let writable = provider.writable();
        Ok(WorkLocation {
            provider,
            root_folder_name: root_folder.to_string(),
            work_rel_path,
            writable,
        })
    }
}
