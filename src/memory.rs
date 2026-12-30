use crate::state::AppState;

/// 刷新当前调用线程的 jemalloc tcache（轻量、无跨 arena 锁竞争）。
pub fn flush_thread_tcache() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        use std::ptr;

        // SAFETY: `thread.tcache.flush` 是 jemalloc 官方无参控制项（NEITHER_READ_NOR_WRITE）。
        unsafe {
            let _ = tikv_jemalloc_sys::mallctl(
                c"thread.tcache.flush".as_ptr(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                0,
            );
        }
    }
}

/// 刷新当前线程缓存并立即将全部 arena 的空闲页归还操作系统。
///
/// 该操作会遍历全部 arena 触发 `madvise(MADV_DONTNEED)`，应在阻塞线程池或空闲清理路径调用。
pub fn reclaim_process_memory() -> bool {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        use std::ptr;

        flush_thread_tcache();
        // SAFETY: `arena.4096.purge` (MALLCTL_ARENAS_ALL = 4096) 是 jemalloc 官方无参控制项
        // （NEITHER_READ_NOR_WRITE），全空指针 + 0 长度为规范调用方式。
        unsafe {
            let rc = tikv_jemalloc_sys::mallctl(
                c"arena.4096.purge".as_ptr(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                0,
            );
            rc == 0
        }
    }

    #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
    {
        false
    }
}

/// 仅当主扫描器与后台作品文件扫描队列均已空闲时，统一回收瞬态缓存、收缩 SQLite 内存并归还空闲页。
///
/// 全局 `arena.4096.purge` 仅在 `spawn_blocking` 中执行，避免阻塞 Tokio 异步工作线程。
pub async fn reclaim_idle_resources_if_idle(state: &AppState) {
    if state.scanner.is_running().await || state.work_queue.is_busy().await {
        return;
    }
    state.providers.clear_caches().await;
    crate::scraper::dlsite::clear_http_client_cache();
    crate::fs::tracks::prune_work_track_locks();
    crate::db::reclaim_db_memory(&state.db).await;

    // 当前 worker 仅做轻量 tcache flush，全局 arena purge 卸载到 blocking 线程执行
    flush_thread_tcache();
    let purged = tokio::task::spawn_blocking(reclaim_process_memory)
        .await
        .unwrap_or(false);
    tracing::debug!(purged, "空闲资源与进程内存回收完成");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reclaim_process_memory_succeeds_on_linux_gnu() {
        let _buf: Vec<u8> = vec![1u8; 4 * 1024 * 1024];
        drop(_buf);
        let ok = reclaim_process_memory();
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        assert!(ok, "jemalloc arena purge should succeed on linux-gnu");
        #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
        let _ = ok;
    }
}
