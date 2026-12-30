use crate::config::RootFolderConfig;
use crate::id_converter::try_match_work_code_from_top_path;
use crate::scanner::ScanStartRequest;
use crate::state::AppState;
use notify::RecursiveMode;
use notify_debouncer_full::new_debouncer;
use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::time::Duration;

/// 本地媒体库文件监听器（跳过 OpenList 远程库），防抖聚合后增量触发单作品扫描
pub async fn start_file_watcher(state: AppState) {
    let (enabled, debounce_ms, max_depth, local_roots) = {
        let cfg = state.config.read().await;
        let locals: Vec<(String, PathBuf)> = cfg
            .root_folders
            .iter()
            .filter_map(|rf| match rf {
                RootFolderConfig::Local { name, path } => Some((name.clone(), PathBuf::from(path))),
                RootFolderConfig::Openlist { .. } => None,
            })
            .collect();
        (
            cfg.enable_file_watcher,
            cfg.file_watcher_debounce_ms.max(1000),
            cfg.scanner_max_recursion_depth,
            locals,
        )
    };

    if !enabled || local_roots.is_empty() {
        tracing::info!("[FileWatcher] 文件监听已禁用或无本地媒体库");
        return;
    }

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Vec<(String, String)>>();

    let roots_for_cb = local_roots.clone();
    std::thread::spawn(move || {
        let mut debouncer = match new_debouncer(
            Duration::from_millis(debounce_ms),
            None,
            move |result: notify_debouncer_full::DebounceEventResult| {
                if let Ok(events) = result {
                    let mut touched: HashSet<(String, String)> = HashSet::new();
                    for ev in events {
                        for p in &ev.paths {
                            for (root_name, root_path) in &roots_for_cb {
                                if let Ok(rel) = p.strip_prefix(root_path) {
                                    let rel_str = rel.to_string_lossy().replace('\\', "/");
                                    if let Some((_code, work_folder_rel)) =
                                        try_match_work_code_from_top_path(&rel_str)
                                    {
                                        let depth = work_folder_rel.split('/').count();
                                        if depth <= max_depth {
                                            touched.insert((root_name.clone(), work_folder_rel));
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if !touched.is_empty() {
                        let _ = tx.send(touched.into_iter().collect());
                    }
                }
            },
        ) {
            Ok(d) => d,
            Err(err) => {
                tracing::error!("[FileWatcher] 启动失败: {err}");
                return;
            }
        };

        for (name, path) in &local_roots {
            if let Err(err) = debouncer.watch(path, RecursiveMode::Recursive) {
                tracing::warn!(
                    "[FileWatcher] 监听媒体库 \"{name}\" ({}) 失败: {err}",
                    path.display()
                );
            } else {
                tracing::info!(
                    "[FileWatcher] 正在监听本地媒体库 \"{name}\" ({})",
                    path.display()
                );
            }
        }

        // 保持监听线程存活（零 CPU 唤醒）
        loop {
            std::thread::park();
        }
    });

    tokio::spawn(async move {
        // 去重待处理队列：当扫描器正忙时保留变更，待空闲后顺序补扫，避免批量导入漏扫
        let mut pending_queue: VecDeque<(String, String)> = VecDeque::new();
        let mut pending_set: HashSet<(String, String)> = HashSet::new();
        let mut scan_events = state.scanner.subscribe();

        loop {
            if pending_queue.is_empty() {
                pending_queue.shrink_to_fit();
                pending_set.shrink_to_fit();
                match rx.recv().await {
                    Some(batch) => {
                        for item in batch {
                            if pending_set.insert(item.clone()) {
                                pending_queue.push_back(item);
                            }
                        }
                    }
                    None => break,
                }
            } else {
                // 先尽量把已到达的新事件合并入队
                while let Ok(batch) = rx.try_recv() {
                    for item in batch {
                        if pending_set.insert(item.clone()) {
                            pending_queue.push_back(item);
                        }
                    }
                }
            }

            let Some((root_name, work_rel_path)) = pending_queue.front().cloned() else {
                continue;
            };

            // 若该目录对应的作品已入库且位置未变，直接投递到 work_queue 刷新文件/时长/转码缓存，
            // 避免被主扫描器 O(1) 未移动跳过逻辑忽略同路径下的文件替换
            if let Ok(Some(existing_work_id)) = sqlx::query_scalar::<_, i64>(
                "SELECT id FROM t_work WHERE root_folder = ? AND dir = ? LIMIT 1",
            )
            .bind(&root_name)
            .bind(&work_rel_path)
            .fetch_optional(&state.db)
            .await
            {
                state
                    .work_queue
                    .enqueue(&[existing_work_id], true, "file-watcher")
                    .await;
                tracing::info!(
                    "[FileWatcher] 已入队刷新既有作品文件 (work_id={existing_work_id}): [{root_name}] {work_rel_path}"
                );
                pending_queue.pop_front();
                pending_set.remove(&(root_name, work_rel_path));
                continue;
            }

            match state
                .scanner
                .start_job(
                    state.clone(),
                    ScanStartRequest {
                        action: "scan".to_string(),
                        root_folder: None,
                        root_folders: Some(vec![root_name.clone()]),
                        include_orphan_works: Some(false),
                        all_root_folders: Some(false),
                        work_code: None,
                        path: Some(work_rel_path.clone()),
                    },
                )
                .await
            {
                Ok(res) if res.started || res.queued => {
                    tracing::info!(
                        "[FileWatcher] 已触发单作品增量扫描 (queued={}): [{root_name}] {work_rel_path}",
                        res.queued
                    );
                    pending_queue.pop_front();
                    pending_set.remove(&(root_name, work_rel_path));
                }
                Ok(_) => {
                    // 扫描器正忙：等待当前任务结束事件或短超时后重试，绝不丢弃队列项
                    tokio::select! {
                        maybe_batch = rx.recv() => {
                            if let Some(batch) = maybe_batch {
                                for item in batch {
                                    if pending_set.insert(item.clone()) {
                                        pending_queue.push_back(item);
                                    }
                                }
                            } else {
                                break;
                            }
                        }
                        _ = scan_events.recv() => {}
                        _ = tokio::time::sleep(Duration::from_millis(800)) => {}
                    }
                }
                Err(err) => {
                    tracing::warn!(
                        "[FileWatcher] 触发增量扫描失败，跳过 [{root_name}] {work_rel_path}: {err}"
                    );
                    pending_queue.pop_front();
                    pending_set.remove(&(root_name, work_rel_path));
                }
            }
        }
    });
}
