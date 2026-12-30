use crate::config::Config;
use crate::fs::provider::ProviderRegistry;
use crate::routes::media_process::MediaTaskManager;
use crate::routes::syncer::SyncerManager;
use crate::scanner::work_queue::WorkScanQueue;
use crate::scanner::ScanManager;
use sqlx::SqlitePool;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::{Mutex, RwLock};

#[derive(Clone)]
pub struct AppState {
    pub data_dir: PathBuf,
    /// 使用 `Arc<Config>` 实现读路径零深拷贝快照（O(1) 引用计数递增），仅配置保存时 copy-on-write 替换
    pub config: Arc<RwLock<Arc<Config>>>,
    /// 串行化管理配置更新（写盘 + 重载媒体库 + 标签刷新），防止并发 PUT 乱序生效
    pub config_update_lock: Arc<Mutex<()>>,
    pub db: SqlitePool,
    pub providers: Arc<ProviderRegistry>,
    pub scanner: Arc<ScanManager>,
    pub work_queue: Arc<WorkScanQueue>,
    pub media_tasks: Arc<MediaTaskManager>,
    pub syncer: Arc<SyncerManager>,
}

impl AppState {
    pub async fn config_snapshot(&self) -> Arc<Config> {
        self.config.read().await.clone()
    }
}
