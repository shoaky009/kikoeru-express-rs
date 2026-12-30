use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

/// 凭据占位符：读取配置时替换，写回时据此回填真实值
pub const CREDENTIAL_PLACEHOLDER: &str = "******";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum RootFolderConfig {
    Local {
        name: String,
        path: String,
    },
    Openlist {
        name: String,
        url: String,
        #[serde(rename = "basePath")]
        base_path: String,
        #[serde(default)]
        username: Option<String>,
        #[serde(default)]
        password: Option<String>,
        #[serde(rename = "requestTimeoutMs", default)]
        request_timeout_ms: Option<u64>,
        #[serde(rename = "rawUrlCacheTtlMs", default)]
        raw_url_cache_ttl_ms: Option<u64>,
    },
}

impl RootFolderConfig {
    pub fn name(&self) -> &str {
        match self {
            Self::Local { name, .. } | Self::Openlist { name, .. } => name,
        }
    }

    pub fn is_openlist(&self) -> bool {
        matches!(self, Self::Openlist { .. })
    }

    pub fn kind_str(&self) -> &'static str {
        match self {
            Self::Local { .. } => "local",
            Self::Openlist { .. } => "openlist",
        }
    }
}

/// 兼容旧版 config.json（其中 local 项可能缺省 `type` 字段）的解析辅助
fn deserialize_root_folders<'de, D>(deserializer: D) -> Result<Vec<RootFolderConfig>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw_list: Vec<Value> = Vec::deserialize(deserializer)?;
    let mut out = Vec::with_capacity(raw_list.len());
    for item in raw_list {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(name) = obj
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            tracing::warn!("rootFolders 中存在缺少 name 的项，已跳过");
            continue;
        };
        let kind = obj.get("type").and_then(Value::as_str).unwrap_or("local");
        match kind {
            "local" => {
                if let Some(path) = obj
                    .get("path")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    out.push(RootFolderConfig::Local {
                        name: name.to_string(),
                        path: path.to_string(),
                    });
                } else {
                    tracing::warn!("rootFolder \"{name}\" 缺少 path，已跳过");
                }
            }
            "openlist" => {
                let url = obj.get("url").and_then(Value::as_str).unwrap_or("");
                let base_path = obj.get("basePath").and_then(Value::as_str).unwrap_or("");
                if url.is_empty() || base_path.is_empty() {
                    tracing::warn!("rootFolder \"{name}\" 缺少 url 或 basePath，已跳过");
                    continue;
                }
                out.push(RootFolderConfig::Openlist {
                    name: name.to_string(),
                    url: url.to_string(),
                    base_path: base_path.to_string(),
                    username: obj
                        .get("username")
                        .and_then(Value::as_str)
                        .map(String::from),
                    password: obj
                        .get("password")
                        .and_then(Value::as_str)
                        .map(String::from),
                    request_timeout_ms: obj.get("requestTimeoutMs").and_then(Value::as_u64),
                    raw_url_cache_ttl_ms: obj.get("rawUrlCacheTtlMs").and_then(Value::as_u64),
                });
            }
            other => {
                tracing::warn!("rootFolder \"{name}\" 的 type=\"{other}\" 不受支持，已跳过");
            }
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Config {
    pub version: String,
    pub sqlite_type: String,
    pub production: bool,
    pub db_busy_timeout: u64,
    pub check_update: bool,
    pub check_beta_update: bool,
    pub max_parallelism: usize,
    pub work_scan_concurrency: usize,
    #[serde(deserialize_with = "deserialize_root_folders")]
    pub root_folders: Vec<RootFolderConfig>,
    pub exclude_folder_globs: Vec<String>,
    pub cover_folder_dir: String,
    pub database_folder_dir: String,
    pub lyric_folder_dir: String,
    pub transcode_folder_dir: String,
    pub transcode_temp_folder_dir: String,
    pub audio_cache_folder_dir: String,
    #[serde(rename = "persistentLUFSCachePath", alias = "persistentLufsCachePath")]
    pub persistent_lufs_cache_path: String,
    pub cover_use_default_path: bool,
    pub db_use_default_path: bool,
    pub voice_work_default_path: String,
    pub auth: bool,
    pub md5secret: String,
    pub jwtsecret: String,
    pub expires_in: i64,
    pub scanner_max_recursion_depth: usize,
    pub enable_file_watcher: bool,
    pub file_watcher_debounce_ms: u64,
    pub page_size: usize,
    pub tag_language: String,
    pub retry: usize,
    pub dlsite_timeout: u64,
    pub hvdb_timeout: u64,
    pub retry_delay: u64,
    pub http_proxy_host: String,
    pub http_proxy_port: u16,
    pub listen_port: u16,
    pub block_remote_connection: bool,
    pub behind_proxy: bool,
    pub https_enabled: bool,
    pub https_private_key: String,
    pub https_cert: String,
    pub https_port: u16,
    pub enable_gzip: bool,
    pub rewind_seek_time: u64,
    pub forward_seek_time: u64,
    pub offload_media: bool,
    pub offload_stream_path: String,
    pub offload_download_path: String,
    #[serde(rename = "enableIPV6")]
    pub enable_ipv6: bool,
    pub important_work_tree_option: String,
    pub transcode_keep_count: usize,
    pub kikoeru_meta_server_url: String,
    pub meta_crypto_key: String,
    /// 新增：外部 HTTP API 触发扫描用的独立 API Key（空字符串表示未启用）
    pub scan_api_key: String,
}

fn random_hex_32() -> String {
    let mut buf = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut buf);
    hex::encode(buf)
}

pub fn default_data_path() -> PathBuf {
    if let Ok(dir) = std::env::var("KIKOERU_DATA_DIR") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn env_flag_enabled(key: &str) -> bool {
    std::env::var(key)
        .ok()
        .map(|v| {
            let t = v.trim();
            !t.is_empty() && !t.eq_ignore_ascii_case("false") && t != "0"
        })
        .unwrap_or(false)
}

fn default_voice_work_path() -> String {
    if env_flag_enabled("IS_DOCKER") {
        "/usr/src/kikoeru/VoiceWork".to_string()
    } else {
        default_data_path()
            .join("..")
            .join("VoiceWork")
            .to_string_lossy()
            .to_string()
    }
}

fn is_node_env_production() -> bool {
    std::env::var("NODE_ENV")
        .map(|v| v == "production")
        .unwrap_or(false)
}

impl Default for Config {
    fn default() -> Self {
        let is_prod = is_node_env_production();
        Self {
            version: APP_VERSION.to_string(),
            sqlite_type: "sqlite3".to_string(),
            production: is_prod,
            db_busy_timeout: 1000,
            check_update: true,
            check_beta_update: false,
            max_parallelism: 16,
            work_scan_concurrency: 2,
            root_folders: Vec::new(),
            exclude_folder_globs: vec!["**/@eaDir/**".to_string()],
            cover_folder_dir: "./covers".to_string(),
            database_folder_dir: "./sqlite".to_string(),
            lyric_folder_dir: "./sqlite/lyrics".to_string(),
            transcode_folder_dir: "./sqlite/transcode".to_string(),
            transcode_temp_folder_dir: "./sqlite/transcode/temp".to_string(),
            audio_cache_folder_dir: "./sqlite/audio_cache".to_string(),
            persistent_lufs_cache_path: "./sqlite/LUFSCache.json".to_string(),
            cover_use_default_path: false,
            db_use_default_path: true,
            voice_work_default_path: default_voice_work_path(),
            auth: is_prod,
            md5secret: random_hex_32(),
            jwtsecret: random_hex_32(),
            expires_in: 2_592_000,
            scanner_max_recursion_depth: 2,
            enable_file_watcher: false,
            file_watcher_debounce_ms: 10_000,
            page_size: 12,
            tag_language: "zh-cn".to_string(),
            retry: 5,
            dlsite_timeout: 10_000,
            hvdb_timeout: 10_000,
            retry_delay: 2_000,
            http_proxy_host: String::new(),
            http_proxy_port: 0,
            listen_port: 8888,
            block_remote_connection: false,
            behind_proxy: false,
            https_enabled: false,
            https_private_key: "kikoeru.key".to_string(),
            https_cert: "kikoeru.crt".to_string(),
            https_port: 8443,
            enable_gzip: true,
            rewind_seek_time: 5,
            forward_seek_time: 30,
            offload_media: false,
            offload_stream_path: "/media/stream/".to_string(),
            offload_download_path: "/media/download/".to_string(),
            enable_ipv6: false,
            important_work_tree_option: "count:(mp3|wav|mp4)$".to_string(),
            transcode_keep_count: 200,
            kikoeru_meta_server_url: "https://meta.number17.online".to_string(),
            meta_crypto_key: String::new(),
            // 运行时通过 effective_scan_api_key() 优先读取 KIKOERU_SCAN_API_KEY 环境变量，不将其自动持久化到 config.json
            scan_api_key: String::new(),
        }
    }
}

impl Config {
    pub fn config_path(data_dir: &Path) -> PathBuf {
        data_dir.join("config").join("config.json")
    }

    pub fn load_or_create(data_dir: &Path) -> anyhow::Result<Self> {
        let cfg_path = Self::config_path(data_dir);
        let mut cfg = if cfg_path.exists() {
            let content = fs::read_to_string(&cfg_path)?;
            serde_json::from_str::<Config>(&content)?
        } else {
            let mut initial = Self::default();
            initial.normalize_paths(data_dir);
            initial.save(data_dir)?;
            return Ok(initial);
        };
        cfg.normalize_paths(data_dir);
        Ok(cfg)
    }

    pub fn normalize_paths(&mut self, data_dir: &Path) {
        if !Path::new(&self.cover_folder_dir).is_absolute() {
            self.cover_folder_dir = data_dir
                .join(&self.cover_folder_dir)
                .to_string_lossy()
                .to_string();
        }
        if !Path::new(&self.database_folder_dir).is_absolute() {
            self.database_folder_dir = data_dir
                .join(&self.database_folder_dir)
                .to_string_lossy()
                .to_string();
        }
        if self.cover_use_default_path {
            self.cover_folder_dir = data_dir.join("covers").to_string_lossy().to_string();
        }
        if self.db_use_default_path {
            self.database_folder_dir = data_dir.join("sqlite").to_string_lossy().to_string();
        }

        let db_dir = PathBuf::from(&self.database_folder_dir);
        self.lyric_folder_dir = db_dir.join("lyrics").to_string_lossy().to_string();
        self.transcode_folder_dir = db_dir.join("transcode").to_string_lossy().to_string();
        self.transcode_temp_folder_dir = db_dir
            .join("transcode")
            .join("temp")
            .to_string_lossy()
            .to_string();
        self.audio_cache_folder_dir = db_dir.join("audio_cache").to_string_lossy().to_string();
        self.persistent_lufs_cache_path =
            db_dir.join("LUFSCache.json").to_string_lossy().to_string();

        if is_node_env_production() || self.production {
            self.auth = true;
            self.production = true;
        }
    }

    /// 运行时生效的外部扫描 API Key：环境变量 KIKOERU_SCAN_API_KEY 优先于 config.json（支持 Docker 随时轮换或移除）
    pub fn effective_scan_api_key(&self) -> String {
        if let Ok(env_key) = std::env::var("KIKOERU_SCAN_API_KEY") {
            let trimmed = env_key.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
        self.scan_api_key.clone()
    }

    pub fn save(&self, data_dir: &Path) -> anyhow::Result<()> {
        use std::io::Write;

        if env_flag_enabled("FREEZE_CONFIG_FILE") {
            return Ok(());
        }
        let cfg_path = Self::config_path(data_dir);
        let parent = cfg_path.parent().unwrap_or(data_dir);
        fs::create_dir_all(parent)?;
        let json = serde_json::to_string_pretty(self)?;
        let tmp_path = parent.join(format!(".config.{}.tmp", uuid::Uuid::new_v4()));
        let write_res = (|| -> std::io::Result<()> {
            let mut file = fs::File::create(&tmp_path)?;
            file.write_all(json.as_bytes())?;
            file.sync_all()?;
            drop(file);
            fs::rename(&tmp_path, &cfg_path)?;
            Ok(())
        })();
        if let Err(err) = write_res {
            let _ = fs::remove_file(&tmp_path);
            return Err(err.into());
        }
        Ok(())
    }

    /// 返回给管理后台读取的脱敏版本（移除 md5secret/jwtsecret，隐藏 openlist 密码和 scanApiKey）
    pub fn redacted_json(&self) -> Value {
        let mut val = serde_json::to_value(self).unwrap_or(Value::Null);
        if let Some(obj) = val.as_object_mut() {
            obj.remove("md5secret");
            obj.remove("jwtsecret");
            if let Some(rfs) = obj.get_mut("rootFolders").and_then(Value::as_array_mut) {
                for rf in rfs {
                    if let Some(rf_obj) = rf.as_object_mut() {
                        if rf_obj
                            .get("password")
                            .and_then(Value::as_str)
                            .is_some_and(|p| !p.is_empty())
                        {
                            rf_obj.insert(
                                "password".to_string(),
                                Value::String(CREDENTIAL_PLACEHOLDER.to_string()),
                            );
                        }
                    }
                }
            }
            if !self.effective_scan_api_key().is_empty() {
                obj.insert(
                    "scanApiKey".to_string(),
                    Value::String(CREDENTIAL_PLACEHOLDER.to_string()),
                );
            }
        }
        val
    }

    /// 合并来自 PUT /api/config/admin 的更新，保护不可变密钥并回填脱敏占位符
    pub fn apply_admin_patch(&mut self, mut patch: Value, data_dir: &Path) -> anyhow::Result<()> {
        if let Some(obj) = patch.as_object_mut() {
            obj.remove("production");
            obj.remove("md5secret");
            obj.remove("jwtsecret");
            if is_node_env_production() || self.production {
                obj.remove("auth");
            }
            if obj.get("scanApiKey").and_then(Value::as_str) == Some(CREDENTIAL_PLACEHOLDER) {
                obj.insert(
                    "scanApiKey".to_string(),
                    Value::String(self.scan_api_key.clone()),
                );
            }
            if let Some(rfs) = obj.get_mut("rootFolders").and_then(Value::as_array_mut) {
                for rf in rfs {
                    if let Some(rf_obj) = rf.as_object_mut() {
                        if rf_obj.get("password").and_then(Value::as_str)
                            == Some(CREDENTIAL_PLACEHOLDER)
                        {
                            let rf_name = rf_obj.get("name").and_then(Value::as_str).unwrap_or("");
                            if let Some(existing_pw) = self.find_openlist_password(rf_name) {
                                rf_obj.insert("password".to_string(), Value::String(existing_pw));
                            }
                        }
                    }
                }
            }
        }

        let mut merged = serde_json::to_value(&*self)?;
        if let (Some(base), Some(updates)) = (merged.as_object_mut(), patch.as_object()) {
            for (k, v) in updates {
                base.insert(k.clone(), v.clone());
            }
        }
        let mut next: Config = serde_json::from_value(merged)?;
        next.md5secret = self.md5secret.clone();
        next.jwtsecret = self.jwtsecret.clone();
        next.production = self.production;
        if next.production {
            next.auth = true;
        }
        next.normalize_paths(data_dir);
        next.save(data_dir)?;
        *self = next;
        Ok(())
    }

    pub fn find_openlist_password(&self, name: &str) -> Option<String> {
        self.root_folders.iter().find_map(|rf| match rf {
            RootFolderConfig::Openlist {
                name: n, password, ..
            } if n == name => password.clone(),
            _ => None,
        })
    }

    pub fn is_remote_root_folder(&self, name: &str) -> bool {
        self.root_folders
            .iter()
            .any(|rf| rf.name() == name && rf.is_openlist())
    }

    pub fn http_proxy_url(&self) -> Option<String> {
        if !self.http_proxy_host.trim().is_empty() && self.http_proxy_port > 0 {
            let host = self.http_proxy_host.trim();
            if host.starts_with("http://") || host.starts_with("https://") {
                Some(format!("{host}:{}", self.http_proxy_port))
            } else {
                Some(format!("http://{host}:{}", self.http_proxy_port))
            }
        } else {
            None
        }
    }
}
