use crate::config::Config;
use crate::db::tracks::{
    apply_work_rel_path_mappings, delete_translate_tasks_under, get_track_rows, RelPathMapping,
};
use crate::db::works::{set_work_memo, update_work_local_lyric_status};
use crate::error::{AppError, AppResult};
use crate::fs::gbk::propose_gbk_name;
use crate::fs::local::normalize_nfc;
use crate::fs::provider::{
    join_posix, relative_posix, MediaMode, MediaTarget, ProviderRegistry, RootFolderKind,
    WorkLocation,
};
use crate::fs::tracks::{
    apply_important_folder_flag, consume_work_scan_needed, ext_lower, get_track_list,
    is_supported_image_ext, is_supported_media_ext, is_supported_subtitle_ext, make_light_memo,
    migrate_durations_from_memo, natural_sort_tree, rows_missing_duration,
    sync_work_tracks_with_lyric_unlocked, to_tree, work_track_lock, TreeNode,
};
use serde::Serialize;
use serde_json::{json, Value};
use sqlx::{Row, SqlitePool};
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

pub struct WorkFileContext {
    pub work_id: i64,
    pub title: String,
    pub root_folder: String,
    pub dir: String,
    pub lyric_status: String,
    pub memo_raw: Option<String>,
    pub loc: WorkLocation,
    pub root_abs: Option<PathBuf>,
    pub root_real: Option<PathBuf>,
}

async fn load_work_context(
    pool: &SqlitePool,
    providers: &ProviderRegistry,
    work_id: i64,
    require_local: bool,
) -> AppResult<WorkFileContext> {
    if work_id <= 0 {
        return Err(AppError::bad_request("作品 id 无效"));
    }
    let row = sqlx::query(
        "SELECT title, root_folder, dir, lyric_status, CAST(memo AS TEXT) AS memo FROM t_work WHERE id = ?",
    )
    .bind(work_id)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| AppError::not_found(format!("作品 id={work_id} 不存在")))?;

    let title: String = row.get("title");
    let root_folder: String = row.get("root_folder");
    let dir: String = row.get("dir");
    let lyric_status: String = row.try_get("lyric_status").unwrap_or_default();
    let memo_raw: Option<String> = row.try_get("memo").ok().flatten();

    let loc = providers.resolve_work(&root_folder, &dir).await?;
    let local_path = loc.provider.get_local_path(&loc.work_rel_path);

    if require_local
        && (!loc.writable || loc.provider.kind() != RootFolderKind::Local || local_path.is_none())
    {
        return Err(AppError::unsupported_on_remote(
            "作品文件管理",
            &loc.root_folder_name,
        ));
    }

    let (root_abs, root_real) = if let Some(abs) = local_path {
        let real = tokio::fs::canonicalize(&abs).await.map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                AppError::not_found(format!("作品文件夹不存在：{}", abs.display()))
            } else {
                AppError::Io(e)
            }
        })?;
        if !real.is_dir() {
            return Err(AppError::not_found(format!(
                "作品路径不是文件夹：{}",
                abs.display()
            )));
        }
        (Some(abs), Some(real))
    } else {
        (None, None)
    };

    Ok(WorkFileContext {
        work_id,
        title,
        root_folder,
        dir,
        lyric_status,
        memo_raw,
        loc,
        root_abs,
        root_real,
    })
}

fn has_control_chars(s: &str) -> bool {
    s.chars().any(|c| (c as u32) <= 0x1F || (c as u32) == 0x7F)
}

pub fn normalize_work_rel_path(input: &str, allow_root: bool) -> AppResult<String> {
    if input.contains('\0') {
        return Err(AppError::bad_request("路径包含非法字符"));
    }
    if input.starts_with('/')
        || (input.len() >= 2
            && input.as_bytes()[1] == b':'
            && input.as_bytes()[0].is_ascii_alphabetic())
    {
        return Err(AppError::bad_request("路径必须是作品内的相对路径"));
    }
    let mut segments = Vec::new();
    for seg in input.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return Err(AppError::bad_request("路径不能包含 .."));
        }
        if has_control_chars(seg) {
            return Err(AppError::bad_request("路径包含非法字符"));
        }
        segments.push(seg);
    }
    let result = segments.join("/");
    if !allow_root && result.is_empty() {
        return Err(AppError::bad_request("不能对作品文件夹本身执行该操作"));
    }
    Ok(result)
}

pub fn validate_entry_name(input: &str) -> AppResult<String> {
    let name = normalize_nfc(input);
    if name.is_empty() {
        return Err(AppError::bad_request("名称不能为空"));
    }
    if name != name.trim() {
        return Err(AppError::bad_request("名称首尾不能包含空白字符"));
    }
    if name == "." || name == ".." {
        return Err(AppError::bad_request("名称不能是 . 或 .."));
    }
    if name.contains('/') || name.contains('\\') {
        return Err(AppError::bad_request("名称不能包含路径分隔符"));
    }
    if has_control_chars(&name) {
        return Err(AppError::bad_request("名称包含非法字符"));
    }
    if name.len() > 255 {
        return Err(AppError::bad_request("名称过长"));
    }
    Ok(name)
}

fn dirname_rel(rel: &str) -> String {
    rel.rsplit_once('/')
        .map(|(p, _)| p.to_string())
        .unwrap_or_default()
}

fn basename_rel(rel: &str) -> &str {
    rel.rsplit('/').next().unwrap_or(rel)
}

fn abs_of(ctx: &WorkFileContext, rel: &str) -> AppResult<PathBuf> {
    let root = ctx.root_abs.as_ref().ok_or_else(|| {
        AppError::unsupported_on_remote("作品文件管理", &ctx.loc.root_folder_name)
    })?;
    if rel.is_empty() {
        Ok(root.clone())
    } else {
        let mut p = root.clone();
        for seg in rel.split('/') {
            p.push(seg);
        }
        Ok(p)
    }
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

async fn assert_inside_work(
    ctx: &WorkFileContext,
    abs_path: &Path,
    allow_root: bool,
) -> AppResult<()> {
    let (Some(root_abs), Some(root_real)) = (&ctx.root_abs, &ctx.root_real) else {
        return Err(AppError::unsupported_on_remote(
            "作品文件管理",
            &ctx.loc.root_folder_name,
        ));
    };
    let lex_root = lexical_normalize(root_abs);
    let lex_target = lexical_normalize(abs_path);
    if !allow_root && lex_target == lex_root {
        return Err(AppError::bad_request("不能对作品文件夹本身执行该操作"));
    }
    if !lex_target.starts_with(&lex_root) {
        return Err(AppError::forbidden("目标路径超出了作品文件夹"));
    }

    // 真实路径校验，防符号链接逃逸
    let real_check = match tokio::fs::canonicalize(&lex_target).await {
        Ok(p) => p,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let mut cur = lex_target.parent().unwrap_or(&lex_root).to_path_buf();
            loop {
                match tokio::fs::canonicalize(&cur).await {
                    Ok(p) => break p,
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                        let Some(parent) = cur.parent() else {
                            break cur;
                        };
                        cur = parent.to_path_buf();
                    }
                    Err(err) => return Err(AppError::Io(err)),
                }
            }
        }
        Err(e) => return Err(AppError::Io(e)),
    };
    if !real_check.starts_with(root_real) {
        return Err(AppError::forbidden("目标路径超出了作品文件夹"));
    }
    Ok(())
}

async fn resolve_existing(
    ctx: &WorkFileContext,
    rel: &str,
    allow_root: bool,
) -> AppResult<(PathBuf, std::fs::Metadata)> {
    let abs = abs_of(ctx, rel)?;
    assert_inside_work(ctx, &abs, allow_root).await?;
    let meta = tokio::fs::symlink_metadata(&abs).await.map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            AppError::not_found(format!(
                "文件或文件夹不存在：{}",
                if rel.is_empty() {
                    "作品根目录"
                } else {
                    rel
                }
            ))
        } else {
            AppError::Io(e)
        }
    })?;
    if meta.file_type().is_symlink() {
        return Err(AppError::bad_request("不支持操作符号链接"));
    }
    Ok((abs, meta))
}

fn classify_file_node_type(name: &str) -> &'static str {
    let ext = ext_lower(name);
    if is_supported_media_ext(&ext) {
        "audio"
    } else if is_supported_image_ext(&ext) {
        "image"
    } else if is_supported_subtitle_ext(&ext) || ext == ".txt" {
        "text"
    } else {
        "other"
    }
}

fn collect_tracked_nodes(tree: &[TreeNode], out: &mut HashMap<String, TreeNode>) {
    for node in tree {
        if node.node_type == "folder" {
            if let Some(children) = &node.children {
                collect_tracked_nodes(children, out);
            }
        } else if let Some(rel) = &node.rel_path {
            out.insert(rel.clone(), node.clone());
        }
    }
}

fn build_disk_tree_boxed<'a>(
    ctx: &'a WorkFileContext,
    rel_dir: &'a str,
    tracked: &'a HashMap<String, TreeNode>,
) -> futures::future::BoxFuture<'a, AppResult<Vec<TreeNode>>> {
    Box::pin(async move {
        let provider_rel = join_posix(&ctx.loc.work_rel_path, rel_dir);
        let entries = ctx.loc.provider.list(&provider_rel).await?;
        let mut nodes = Vec::with_capacity(entries.len());

        for entry in entries {
            let rel = relative_posix(&ctx.loc.work_rel_path, &entry.rel_path);
            if entry.is_dir {
                let children = build_disk_tree_boxed(ctx, &rel, tracked).await?;
                nodes.push(TreeNode {
                    node_type: "folder".to_string(),
                    title: entry.name,
                    subtitle: None,
                    hash: None,
                    duration: None,
                    work_title: None,
                    media_stream_url: None,
                    media_download_url: None,
                    children: Some(children),
                    important: None,
                    rel_path: Some(rel),
                    size: None,
                    untracked: None,
                    download_url: None,
                    content_url: None,
                });
                continue;
            }
            let encoded = urlencoding::encode(&rel);
            let download_url = format!("/api/files/{}/download?path={encoded}", ctx.work_id);
            let content_url = format!("/api/files/{}/content?path={encoded}", ctx.work_id);
            if let Some(t) = tracked.get(&rel) {
                let mut node = t.clone();
                node.size = Some(entry.size);
                node.download_url = Some(download_url);
                node.content_url = Some(content_url);
                nodes.push(node);
            } else {
                nodes.push(TreeNode {
                    node_type: classify_file_node_type(&entry.name).to_string(),
                    title: entry.name,
                    subtitle: None,
                    hash: None,
                    duration: None,
                    work_title: None,
                    media_stream_url: None,
                    media_download_url: None,
                    children: None,
                    important: None,
                    rel_path: Some(rel),
                    size: Some(entry.size),
                    untracked: Some(true),
                    download_url: Some(download_url),
                    content_url: Some(content_url),
                });
            }
        }
        Ok(nodes)
    })
}

pub async fn get_work_file_tree(
    pool: &SqlitePool,
    cfg: &Config,
    providers: &ProviderRegistry,
    work_id: i64,
) -> AppResult<(Value, bool)> {
    let ctx = load_work_context(pool, providers, work_id, false).await?;
    let tracks = get_track_list(pool, &cfg.audio_cache_folder_dir, work_id, &ctx.loc, true).await?;
    let mut track_tree = to_tree(
        cfg,
        &tracks,
        &ctx.title,
        &ctx.dir,
        &ctx.loc.root_folder_name,
    );
    natural_sort_tree(&mut track_tree);

    let is_local_writable = ctx.loc.writable
        && ctx.loc.provider.kind() == RootFolderKind::Local
        && ctx.root_abs.is_some();

    let mut tree = if is_local_writable {
        let mut tracked = HashMap::new();
        collect_tracked_nodes(&track_tree, &mut tracked);
        let mut disk_tree = build_disk_tree_boxed(&ctx, "", &tracked).await?;
        natural_sort_tree(&mut disk_tree);
        disk_tree
    } else {
        track_tree
    };

    apply_important_folder_flag(&mut tree, &cfg.important_work_tree_option);
    let scan_marked = consume_work_scan_needed(work_id);
    let needs_scan = rows_missing_duration(&get_track_rows(pool, work_id).await?) || scan_marked;

    Ok((
        json!({
            "workId": work_id,
            "title": ctx.title,
            "rootFolder": ctx.loc.root_folder_name,
            "dir": ctx.dir,
            "writable": is_local_writable,
            "tree": tree,
        }),
        needs_scan,
    ))
}

async fn finalize_change_locked(
    pool: &SqlitePool,
    cfg: &Config,
    ctx: &WorkFileContext,
    mappings: &[RelPathMapping],
    deleted: &[String],
) -> AppResult<(Value, bool)> {
    if !mappings.is_empty() {
        apply_work_rel_path_mappings(pool, ctx.work_id, mappings).await?;
    }
    if !deleted.is_empty() {
        let _ = delete_translate_tasks_under(pool, ctx.work_id, deleted).await;
    }

    let (_, has_lyric) = sync_work_tracks_with_lyric_unlocked(
        pool,
        &cfg.audio_cache_folder_dir,
        ctx.work_id,
        &ctx.loc,
        true,
    )
    .await?;
    let memo = make_light_memo(has_lyric);
    set_work_memo(pool, ctx.work_id, &memo).await?;
    update_work_local_lyric_status(pool, has_lyric, &ctx.lyric_status, ctx.work_id).await?;
    migrate_durations_from_memo(pool, ctx.work_id, ctx.memo_raw.as_deref()).await?;

    let rows = get_track_rows(pool, ctx.work_id).await?;
    let queued = rows_missing_duration(&rows);
    Ok((memo, queued))
}

pub async fn rename_work_entry(
    pool: &SqlitePool,
    cfg: &Config,
    providers: &ProviderRegistry,
    work_id: i64,
    raw_path: &str,
    raw_name: &str,
) -> AppResult<(Value, bool)> {
    let lock = work_track_lock(work_id);
    let _guard = lock.lock().await;

    let ctx = load_work_context(pool, providers, work_id, true).await?;
    let rel = normalize_work_rel_path(raw_path, false)?;
    let new_name = validate_entry_name(raw_name)?;
    let (src_abs, src_meta) = resolve_existing(&ctx, &rel, false).await?;
    let parent_rel = dirname_rel(&rel);
    let target_rel = join_posix(&parent_rel, &new_name);
    let target_abs = abs_of(&ctx, &target_rel)?;
    assert_inside_work(&ctx, &target_abs, false).await?;

    let is_dir = src_meta.is_dir();
    if src_abs == target_abs {
        return Ok((
            json!({ "path": rel, "changed": false, "isDir": is_dir, "workScanQueued": false }),
            false,
        ));
    }
    if tokio::fs::symlink_metadata(&target_abs).await.is_ok() {
        return Err(AppError::conflict(format!("目标名称已存在：{new_name}")));
    }

    let old_root_rel = join_posix(&ctx.loc.work_rel_path, &rel);
    let new_root_rel = join_posix(&ctx.loc.work_rel_path, &target_rel);
    ctx.loc
        .provider
        .rename(&old_root_rel, &new_root_rel)
        .await?;

    let mapping = vec![RelPathMapping {
        from: rel,
        to: target_rel.clone(),
    }];
    let (memo, queued) = match finalize_change_locked(pool, cfg, &ctx, &mapping, &[]).await {
        Ok(res) => res,
        Err(err) => {
            // 数据库路径映射失败时尽力回滚磁盘改名，避免轨道 hash 被静默重建
            let _ = ctx.loc.provider.rename(&new_root_rel, &old_root_rel).await;
            return Err(err);
        }
    };
    Ok((
        json!({
            "path": target_rel,
            "changed": true,
            "isDir": is_dir,
            "memo": memo,
            "workScanQueued": queued,
        }),
        queued,
    ))
}

pub async fn create_work_dir(
    pool: &SqlitePool,
    providers: &ProviderRegistry,
    work_id: i64,
    raw_parent: &str,
    raw_name: &str,
) -> AppResult<Value> {
    let ctx = load_work_context(pool, providers, work_id, true).await?;
    let parent_rel = normalize_work_rel_path(raw_parent, true)?;
    let name = validate_entry_name(raw_name)?;
    let (_, meta) = resolve_existing(&ctx, &parent_rel, true).await?;
    if !meta.is_dir() {
        return Err(AppError::bad_request(format!("不是文件夹：{parent_rel}")));
    }
    let target_rel = join_posix(&parent_rel, &name);
    let target_abs = abs_of(&ctx, &target_rel)?;
    assert_inside_work(&ctx, &target_abs, false).await?;
    if tokio::fs::symlink_metadata(&target_abs).await.is_ok() {
        return Err(AppError::conflict(format!("文件夹已存在：{name}")));
    }
    tokio::fs::create_dir(&target_abs).await?;
    Ok(json!({ "path": target_rel }))
}

fn drop_nested_paths(paths: &[String]) -> Vec<String> {
    paths
        .iter()
        .filter(|item| {
            !paths.iter().any(|other| {
                *other != **item
                    && item
                        .strip_prefix(other.as_str())
                        .is_some_and(|r| r.starts_with('/'))
            })
        })
        .cloned()
        .collect()
}

fn copy_dir_recursive_sync(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        if ty.is_symlink() {
            continue;
        }
        let dest_path = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive_sync(&entry.path(), &dest_path)?;
        } else {
            std::fs::copy(entry.path(), dest_path)?;
        }
    }
    Ok(())
}

pub async fn move_or_copy_work_entries(
    pool: &SqlitePool,
    cfg: &Config,
    providers: &ProviderRegistry,
    work_id: i64,
    raw_paths: &[String],
    raw_target: &str,
    copy: bool,
) -> AppResult<(Value, bool)> {
    let lock = work_track_lock(work_id);
    let _guard = lock.lock().await;
    let ctx = load_work_context(pool, providers, work_id, true).await?;
    if raw_paths.is_empty() {
        return Err(AppError::bad_request("paths 不能为空"));
    }
    let mut normalized = Vec::new();
    for p in raw_paths {
        let r = normalize_work_rel_path(p, false)?;
        if !normalized.contains(&r) {
            normalized.push(r);
        }
    }
    let paths = drop_nested_paths(&normalized);
    let target_rel = normalize_work_rel_path(raw_target, true)?;
    let (_, target_meta) = resolve_existing(&ctx, &target_rel, true).await?;
    if !target_meta.is_dir() {
        return Err(AppError::bad_request(format!("不是文件夹：{target_rel}")));
    }

    let mut results = Vec::new();
    let mut errors = Vec::new();
    let mut mappings = Vec::new();

    for rel in paths {
        let step: AppResult<Value> = async {
            let (src_abs, src_meta) = resolve_existing(&ctx, &rel, false).await?;
            let parent_rel = dirname_rel(&rel);
            let item_name = basename_rel(&rel);
            if target_rel == rel {
                return Err(AppError::bad_request("目标文件夹不能是源文件夹自身"));
            }
            if src_meta.is_dir()
                && target_rel
                    .strip_prefix(&rel)
                    .is_some_and(|r| r.starts_with('/'))
            {
                return Err(AppError::bad_request(
                    "不能把文件夹移动/复制到它自己的子文件夹",
                ));
            }
            if target_rel == parent_rel {
                return Err(AppError::bad_request(if copy {
                    "目标位置就是当前所在文件夹"
                } else {
                    "目标位置与当前位置相同"
                }));
            }
            let dest_rel = join_posix(&target_rel, item_name);
            let dest_abs = abs_of(&ctx, &dest_rel)?;
            assert_inside_work(&ctx, &dest_abs, false).await?;
            if tokio::fs::symlink_metadata(&dest_abs).await.is_ok() {
                return Err(AppError::conflict(format!(
                    "目标位置已存在同名项：{item_name}"
                )));
            }
            if copy {
                let s = src_abs.clone();
                let d = dest_abs.clone();
                let is_dir = src_meta.is_dir();
                tokio::task::spawn_blocking(move || {
                    if is_dir {
                        copy_dir_recursive_sync(&s, &d)
                    } else {
                        std::fs::copy(&s, &d).map(|_| ())
                    }
                })
                .await
                .map_err(|e| AppError::internal(e.to_string()))??;
            } else {
                ctx.loc
                    .provider
                    .rename(
                        &join_posix(&ctx.loc.work_rel_path, &rel),
                        &join_posix(&ctx.loc.work_rel_path, &dest_rel),
                    )
                    .await?;
                mappings.push(RelPathMapping {
                    from: rel.clone(),
                    to: dest_rel.clone(),
                });
            }
            Ok(json!({ "path": dest_rel, "from": rel, "isDir": src_meta.is_dir() }))
        }
        .await;

        match step {
            Ok(item) => results.push(item),
            Err(err) => errors.push(json!({ "path": rel, "error": err.to_string() })),
        }
    }

    if results.is_empty() {
        return Ok((
            json!({ "success": false, "results": results, "errors": errors, "workScanQueued": false }),
            false,
        ));
    }
    let (memo, queued) = finalize_change_locked(pool, cfg, &ctx, &mappings, &[]).await?;
    Ok((
        json!({
            "success": errors.is_empty(),
            "results": results,
            "errors": errors,
            "memo": memo,
            "workScanQueued": queued,
        }),
        queued,
    ))
}

pub async fn delete_work_entries(
    pool: &SqlitePool,
    cfg: &Config,
    providers: &ProviderRegistry,
    work_id: i64,
    raw_paths: &[String],
    recursive: bool,
) -> AppResult<(Value, bool)> {
    let lock = work_track_lock(work_id);
    let _guard = lock.lock().await;
    let ctx = load_work_context(pool, providers, work_id, true).await?;
    if raw_paths.is_empty() {
        return Err(AppError::bad_request("paths 不能为空"));
    }
    let mut normalized = Vec::new();
    for p in raw_paths {
        let r = normalize_work_rel_path(p, false)?;
        if !normalized.contains(&r) {
            normalized.push(r);
        }
    }
    let paths = drop_nested_paths(&normalized);

    let mut results = Vec::new();
    let mut errors = Vec::new();
    let mut deleted = Vec::new();

    for rel in paths {
        let step: AppResult<bool> = async {
            let (abs, meta) = resolve_existing(&ctx, &rel, false).await?;
            let is_dir = meta.is_dir();
            if is_dir {
                if !recursive {
                    let mut rd = tokio::fs::read_dir(&abs).await?;
                    if rd.next_entry().await?.is_some() {
                        return Err(AppError::bad_request("文件夹非空，需要确认递归删除"));
                    }
                    tokio::fs::remove_dir(&abs).await?;
                } else {
                    tokio::fs::remove_dir_all(&abs).await?;
                }
            } else {
                tokio::fs::remove_file(&abs).await?;
            }
            Ok(is_dir)
        }
        .await;

        match step {
            Ok(is_dir) => {
                deleted.push(rel.clone());
                results.push(json!({ "path": rel, "isDir": is_dir }));
            }
            Err(err) => errors.push(json!({ "path": rel, "error": err.to_string() })),
        }
    }

    if deleted.is_empty() {
        return Ok((
            json!({ "success": false, "results": results, "errors": errors, "workScanQueued": false }),
            false,
        ));
    }
    let (memo, queued) = finalize_change_locked(pool, cfg, &ctx, &[], &deleted).await?;
    Ok((
        json!({
            "success": errors.is_empty(),
            "results": results,
            "errors": errors,
            "memo": memo,
            "workScanQueued": queued,
        }),
        queued,
    ))
}

/// 流式落盘后的临时上传文件；若未成功迁入目标目录，Drop 时自动清理临时文件，避免大文件占满内存。
pub struct StagedUploadFile {
    pub original_name: String,
    pub temp_path: PathBuf,
    pub size: u64,
    persisted: bool,
}

impl StagedUploadFile {
    pub fn new(original_name: String, temp_path: PathBuf, size: u64) -> Self {
        Self {
            original_name,
            temp_path,
            size,
            persisted: false,
        }
    }

    pub fn set_size(&mut self, size: u64) {
        self.size = size;
    }

    fn mark_persisted(&mut self) {
        self.persisted = true;
    }
}

struct TempPathGuard(Option<PathBuf>);

impl Drop for TempPathGuard {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn is_cross_device_error(err: &std::io::Error) -> bool {
    #[cfg(unix)]
    {
        err.raw_os_error() == Some(libc::EXDEV)
    }
    #[cfg(not(unix))]
    {
        let _ = err;
        false
    }
}

fn is_hardlink_unsupported_error(err: &std::io::Error) -> bool {
    #[cfg(unix)]
    {
        matches!(
            err.raw_os_error(),
            Some(libc::EPERM | libc::EOPNOTSUPP | libc::ENOSYS | libc::EMLINK)
        )
    }
    #[cfg(not(unix))]
    {
        let _ = err;
        true
    }
}

/// 将目标同文件系统内的临时文件以无覆盖、原子方式发布到 `target_dir_abs`，返回 `(final_name, dest_rel)`。
async fn publish_same_fs_temp_no_overwrite(
    ctx: &WorkFileContext,
    same_fs_temp: &Path,
    target_rel: &str,
    valid_name: &str,
) -> AppResult<(String, String)> {
    let stem = Path::new(valid_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    let ext = Path::new(valid_name)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| format!(".{s}"))
        .unwrap_or_default();

    for i in 0..1000 {
        let candidate = if i == 0 {
            valid_name.to_string()
        } else {
            format!("{stem} ({i}){ext}")
        };
        let dest_rel = join_posix(target_rel, &candidate);
        let dest_abs = abs_of(ctx, &dest_rel)?;
        assert_inside_work(ctx, &dest_abs, false).await?;

        match tokio::fs::hard_link(same_fs_temp, &dest_abs).await {
            Ok(()) => return Ok((candidate, dest_rel)),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) if is_hardlink_unsupported_error(&err) => {
                // 不支持硬链接的文件系统（如部分 SMB/exFAT）：确认目标尚不存在后用同盘原子 rename 发布
                if tokio::fs::try_exists(&dest_abs).await.unwrap_or(false) {
                    continue;
                }
                tokio::fs::rename(same_fs_temp, &dest_abs).await?;
                return Ok((candidate, dest_rel));
            }
            Err(err) => return Err(AppError::Io(err)),
        }
    }
    Err(AppError::conflict(format!("同名文件过多：{valid_name}")))
}

impl Drop for StagedUploadFile {
    fn drop(&mut self) {
        if !self.persisted {
            let _ = std::fs::remove_file(&self.temp_path);
        }
    }
}

pub async fn upload_work_files(
    pool: &SqlitePool,
    cfg: &Config,
    providers: &ProviderRegistry,
    work_id: i64,
    raw_target: &str,
    files: Vec<StagedUploadFile>,
) -> AppResult<(Value, bool)> {
    let lock = work_track_lock(work_id);
    let _guard = lock.lock().await;
    let ctx = load_work_context(pool, providers, work_id, true).await?;
    if files.is_empty() {
        return Err(AppError::bad_request("没有收到上传文件"));
    }
    let target_rel = normalize_work_rel_path(raw_target, true)?;
    let (target_dir_abs, target_meta) = resolve_existing(&ctx, &target_rel, true).await?;
    if !target_meta.is_dir() {
        return Err(AppError::bad_request(format!("不是文件夹：{target_rel}")));
    }

    let mut saved = Vec::new();
    let mut errors = Vec::new();

    for mut staged in files {
        let orig_name = staged.original_name.clone();
        let size = staged.size;
        let step: AppResult<Value> = async {
            let clean_base = orig_name
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or("file")
                .trim();
            let valid_name = validate_entry_name(clean_base)?;

            // 先尝试同文件系统原子无覆盖发布；仅在跨挂载点(EXDEV)时复制到目标目录同盘隐藏临时文件再原子发布
            let first_rel = join_posix(&target_rel, &valid_name);
            let first_abs = abs_of(&ctx, &first_rel)?;
            assert_inside_work(&ctx, &first_abs, false).await?;

            let (final_name, dest_rel) = match tokio::fs::hard_link(&staged.temp_path, &first_abs)
                .await
            {
                Ok(()) => (valid_name.clone(), first_rel),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    publish_same_fs_temp_no_overwrite(
                        &ctx,
                        &staged.temp_path,
                        &target_rel,
                        &valid_name,
                    )
                    .await?
                }
                Err(err) if is_cross_device_error(&err) || is_hardlink_unsupported_error(&err) => {
                    let dest_tmp = target_dir_abs
                        .join(format!(".kikoeru_upload_{}.tmp", uuid::Uuid::new_v4()));
                    assert_inside_work(&ctx, &dest_tmp, false).await?;
                    let mut dest_guard = TempPathGuard(Some(dest_tmp.clone()));
                    tokio::fs::copy(&staged.temp_path, &dest_tmp).await?;
                    let res = publish_same_fs_temp_no_overwrite(
                        &ctx,
                        &dest_tmp,
                        &target_rel,
                        &valid_name,
                    )
                    .await?;
                    // 若通过 hard_link 发布，dest_tmp 仍存在，立即清理；若通过 rename 发布则 NotFound 可忽略
                    match tokio::fs::remove_file(&dest_tmp).await {
                        Ok(()) => {
                            dest_guard.0 = None;
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                            dest_guard.0 = None;
                        }
                        Err(_) => {}
                    }
                    res
                }
                Err(err) => return Err(AppError::Io(err)),
            };

            // 仅在源临时文件确已移除后才撤防，防止源临时文件泄漏
            match tokio::fs::remove_file(&staged.temp_path).await {
                Ok(()) => staged.mark_persisted(),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => staged.mark_persisted(),
                Err(_) => {}
            }

            Ok(json!({
                "originalName": orig_name,
                "name": final_name,
                "path": dest_rel,
                "size": size,
            }))
        }
        .await;

        match step {
            Ok(v) => saved.push(v),
            Err(err) => errors.push(json!({ "name": orig_name, "error": err.to_string() })),
        }
    }

    if saved.is_empty() {
        return Ok((
            json!({ "success": false, "files": saved, "errors": errors, "workScanQueued": false }),
            false,
        ));
    }
    let (memo, queued) = finalize_change_locked(pool, cfg, &ctx, &[], &[]).await?;
    Ok((
        json!({
            "success": errors.is_empty(),
            "files": saved,
            "errors": errors,
            "memo": memo,
            "workScanQueued": queued,
        }),
        queued,
    ))
}

#[derive(Debug, Clone, Serialize)]
pub struct GbkPlanItem {
    pub from: String,
    pub to: String,
    #[serde(rename = "currentName")]
    pub current_name: String,
    #[serde(rename = "proposedName")]
    pub proposed_name: String,
    #[serde(rename = "isDir")]
    pub is_dir: bool,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

fn dir_may_contain_selection(dir_rel: &str, prefixes: &[String], exact: &HashSet<String>) -> bool {
    if dir_rel.is_empty() || prefixes.iter().any(|p| p.is_empty()) {
        return true;
    }
    let slash_prefix = format!("{dir_rel}/");
    if prefixes.iter().any(|p| {
        p == dir_rel || p.starts_with(&slash_prefix) || dir_rel.starts_with(&format!("{p}/"))
    }) {
        return true;
    }
    exact
        .iter()
        .any(|item| item == dir_rel || item.starts_with(&slash_prefix))
}

fn plan_directory_gbk<'a>(
    ctx: &'a WorkFileContext,
    old_dir_rel: &'a str,
    final_dir_rel: &'a str,
    prefixes: &'a [String],
    exact: &'a HashSet<String>,
    items: &'a mut Vec<GbkPlanItem>,
) -> futures::future::BoxFuture<'a, AppResult<()>> {
    Box::pin(async move {
        if !dir_may_contain_selection(old_dir_rel, prefixes, exact) {
            return Ok(());
        }
        let entries = ctx
            .loc
            .provider
            .list(&join_posix(&ctx.loc.work_rel_path, old_dir_rel))
            .await?;

        let is_eligible = |rel: &str| -> bool {
            if exact.contains(rel) {
                return true;
            }
            prefixes
                .iter()
                .any(|p| p.is_empty() || rel == p || rel.starts_with(&format!("{p}/")))
        };

        struct Decision {
            name: String,
            old_rel: String,
            is_dir: bool,
            desired_name: String,
            proposed_name: Option<String>,
            status: String,
            reason: Option<String>,
        }

        let mut decisions: Vec<Decision> = entries
            .into_iter()
            .map(|e| {
                let old_rel = join_posix(old_dir_rel, &e.name);
                let proposed = if is_eligible(&old_rel) {
                    propose_gbk_name(&e.name)
                } else {
                    None
                };
                let desired = proposed.clone().unwrap_or_else(|| e.name.clone());
                Decision {
                    name: e.name,
                    old_rel,
                    is_dir: e.is_dir,
                    desired_name: desired,
                    proposed_name: proposed,
                    status: "ok".to_string(),
                    reason: None,
                }
            })
            .collect();

        let mut name_counts: HashMap<String, usize> = HashMap::new();
        for d in &decisions {
            *name_counts.entry(d.desired_name.clone()).or_insert(0) += 1;
        }
        for d in &mut decisions {
            if d.proposed_name.is_none() {
                continue;
            }
            if name_counts.get(&d.desired_name).copied().unwrap_or(0) > 1 {
                d.status = "conflict".to_string();
                d.reason = Some("同一文件夹内有多个文件会转换为相同名称".to_string());
                d.desired_name = d.name.clone();
                continue;
            }
            let target_abs = abs_of(ctx, &join_posix(old_dir_rel, &d.desired_name))?;
            if tokio::fs::symlink_metadata(&target_abs).await.is_ok()
                && !d.name.eq_ignore_ascii_case(&d.desired_name)
            {
                d.status = "conflict".to_string();
                d.reason = Some("目标名称已存在".to_string());
                d.desired_name = d.name.clone();
            }
        }

        for d in decisions {
            let final_child = join_posix(final_dir_rel, &d.desired_name);
            if d.is_dir {
                plan_directory_gbk(ctx, &d.old_rel, &final_child, prefixes, exact, items).await?;
            }
            if let Some(proposed) = d.proposed_name {
                let ok = d.status == "ok";
                items.push(GbkPlanItem {
                    from: d.old_rel.clone(),
                    to: if ok { final_child } else { d.old_rel },
                    current_name: d.name,
                    proposed_name: proposed,
                    is_dir: d.is_dir,
                    status: d.status,
                    reason: d.reason,
                });
            }
        }
        Ok(())
    })
}

pub async fn fix_work_names_gbk(
    pool: &SqlitePool,
    cfg: &Config,
    providers: &ProviderRegistry,
    work_id: i64,
    raw_paths: Option<&[String]>,
    dry_run: bool,
) -> AppResult<(Value, bool)> {
    let lock = work_track_lock(work_id);
    let _guard = lock.lock().await;
    let ctx = load_work_context(pool, providers, work_id, true).await?;

    let (prefixes, exact) = match raw_paths {
        None | Some([]) => (vec![String::new()], HashSet::new()),
        Some(list) => {
            let mut norm = Vec::new();
            for p in list {
                let r = normalize_work_rel_path(p, true)?;
                if !norm.contains(&r) {
                    norm.push(r);
                }
            }
            let selections: Vec<String> = drop_nested_paths(&norm)
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect();
            if selections.is_empty() {
                (vec![String::new()], HashSet::new())
            } else {
                for sel in &selections {
                    resolve_existing(&ctx, sel, false).await?;
                }
                let set: HashSet<String> = selections.iter().cloned().collect();
                (selections, set)
            }
        }
    };

    let mut items = Vec::new();
    plan_directory_gbk(&ctx, "", "", &prefixes, &exact, &mut items).await?;

    let mut ok_items: Vec<GbkPlanItem> =
        items.iter().filter(|i| i.status == "ok").cloned().collect();

    if dry_run || ok_items.is_empty() {
        return Ok((
            json!({
                "dryRun": dry_run,
                "items": items,
                "applied": 0,
                "errors": [],
                "workScanQueued": false,
            }),
            false,
        ));
    }

    // 从深到浅重命名，先改文件再改父目录
    ok_items.sort_by_key(|b| std::cmp::Reverse(b.from.split('/').count()));

    let mut mappings = Vec::new();
    let mut errors = Vec::new();
    for item in ok_items {
        let parent_rel = dirname_rel(&item.from);
        let physical_to = join_posix(&parent_rel, &item.proposed_name);
        match ctx
            .loc
            .provider
            .rename(
                &join_posix(&ctx.loc.work_rel_path, &item.from),
                &join_posix(&ctx.loc.work_rel_path, &physical_to),
            )
            .await
        {
            Ok(()) => mappings.push(RelPathMapping {
                from: item.from,
                to: item.to,
            }),
            Err(err) => errors.push(json!({ "path": item.from, "error": err.to_string() })),
        }
    }

    let final_mappings = if errors.is_empty() {
        &mappings[..]
    } else {
        &[]
    };
    let (memo, queued) = finalize_change_locked(pool, cfg, &ctx, final_mappings, &[]).await?;
    Ok((
        json!({
            "dryRun": dry_run,
            "items": items,
            "applied": mappings.len(),
            "errors": errors,
            "memo": memo,
            "workScanQueued": queued,
        }),
        queued,
    ))
}

pub async fn resolve_work_file_target(
    pool: &SqlitePool,
    providers: &ProviderRegistry,
    work_id: i64,
    raw_path: &str,
    mode: MediaMode,
) -> AppResult<(MediaTarget, String)> {
    let ctx = load_work_context(pool, providers, work_id, false).await?;
    let rel = normalize_work_rel_path(raw_path, false)?;
    let name = basename_rel(&rel).to_string();

    if ctx.root_abs.is_some() {
        let (abs, meta) = resolve_existing(&ctx, &rel, false).await?;
        if !meta.is_file() {
            return Err(AppError::bad_request(format!("不是文件：{rel}")));
        }
        return Ok((MediaTarget::Local(abs), name));
    }

    let provider_rel = join_posix(&ctx.loc.work_rel_path, &rel);
    let stat = ctx.loc.provider.stat(&provider_rel).await?;
    if stat.is_none_or(|s| s.is_dir) {
        return Err(AppError::not_found(format!("文件不存在：{rel}")));
    }
    let target = ctx.loc.provider.resolve_media(&provider_rel, mode).await?;
    Ok((target, name))
}
