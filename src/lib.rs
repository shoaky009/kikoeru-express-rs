pub mod auth;
pub mod config;
pub mod db;
pub mod error;
pub mod fs;
pub mod id_converter;
pub mod memory;
pub mod routes;
pub mod scanner;
pub mod scraper;
pub mod state;
pub mod tls;

use crate::config::Config;
use crate::db::init_database;
use crate::fs::provider::ProviderRegistry;
use crate::routes::media_process::MediaTaskManager;
use crate::routes::syncer::SyncerManager;
use crate::scanner::work_queue::WorkScanQueue;
use crate::scanner::ScanManager;
use crate::state::AppState;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::{Mutex, RwLock};

pub async fn init_app_state(data_dir: &Path) -> anyhow::Result<AppState> {
    let cfg = Config::load_or_create(data_dir)?;
    let pool = init_database(&cfg).await?;

    let providers = Arc::new(ProviderRegistry::new());
    providers.reload(&cfg).await;

    let state = AppState {
        data_dir: data_dir.to_path_buf(),
        config: Arc::new(RwLock::new(Arc::new(cfg))),
        config_update_lock: Arc::new(Mutex::new(())),
        db: pool,
        providers,
        scanner: Arc::new(ScanManager::new()),
        work_queue: Arc::new(WorkScanQueue::new()),
        media_tasks: Arc::new(MediaTaskManager::new()),
        syncer: Arc::new(SyncerManager::new()),
    };

    state.work_queue.spawn_worker(state.clone());
    Ok(state)
}

pub fn locate_public_dir(data_dir: &Path) -> Option<PathBuf> {
    if let Ok(env_dir) = std::env::var("KIKOERU_PUBLIC_DIR") {
        let p = PathBuf::from(env_dir);
        if p.is_dir() {
            return Some(p);
        }
    }
    [
        data_dir.join("public"),
        data_dir.join("web").join("dist"),
        PathBuf::from("/usr/src/kikoeru/public"),
    ]
    .into_iter()
    .find(|candidate| candidate.join("index.html").is_file())
}
