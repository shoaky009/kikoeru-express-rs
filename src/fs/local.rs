use crate::error::{AppError, AppResult};
use crate::fs::provider::{
    join_posix, FileSystemProvider, FsEntry, FsStat, MediaMode, MediaTarget, RootFolderKind,
};
use async_trait::async_trait;
use globset::{Glob, GlobSet, GlobSetBuilder};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::UNIX_EPOCH;
use unicode_normalization::UnicodeNormalization;

const DIR_NAME_CACHE_MAX: usize = 256;

pub fn normalize_nfc(s: &str) -> String {
    s.nfc().collect()
}

pub fn build_glob_set(patterns: &[String]) -> GlobSet {
    let mut builder = GlobSetBuilder::new();
    for pat in patterns {
        if let Ok(glob) = Glob::new(pat) {
            builder.add(glob);
        }
    }
    builder.build().unwrap_or_else(|_| GlobSet::empty())
}

fn system_time_to_ms(t: std::io::Result<std::time::SystemTime>) -> i64 {
    t.ok()
        .and_then(|st| st.duration_since(UNIX_EPOCH).ok())
        .map(|d| (d.as_secs_f64() * 1000.0).round() as i64)
        .unwrap_or(0)
}

/// 校验路径是否逃逸出 root_real（含符号链接与不存在目标的最近已存在祖先目录校验）
pub fn assert_path_within_root(root_path: &Path, candidate: &Path) -> AppResult<()> {
    let root_real = std::fs::canonicalize(root_path).unwrap_or_else(|_| root_path.to_path_buf());
    assert_path_within_canonical_root(&root_real, candidate)
}

fn assert_path_within_canonical_root(root_real: &Path, candidate: &Path) -> AppResult<()> {
    let target_real = match std::fs::canonicalize(candidate) {
        Ok(p) => p,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let mut cur = candidate.parent().unwrap_or(root_real).to_path_buf();
            loop {
                match std::fs::canonicalize(&cur) {
                    Ok(p) => break p,
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                        let Some(parent) = cur.parent() else {
                            return Err(AppError::forbidden("路径超出了允许的根目录范围"));
                        };
                        cur = parent.to_path_buf();
                    }
                    Err(err) => return Err(AppError::Io(err)),
                }
            }
        }
        Err(e) => return Err(AppError::Io(e)),
    };
    if !target_real.starts_with(root_real) {
        return Err(AppError::forbidden("路径超出了媒体库根目录范围"));
    }
    Ok(())
}

type DirNameCache = RwLock<HashMap<PathBuf, HashMap<String, String>>>;

pub struct LocalProvider {
    name: String,
    root_path: Arc<PathBuf>,
    root_real: Arc<PathBuf>,
    exclude_globs: GlobSet,
    /// 目录实际路径 -> { NFC 名称 -> 磁盘原始名称 }
    dir_name_cache: Arc<DirNameCache>,
}

impl LocalProvider {
    pub fn new(name: String, root_path: PathBuf, exclude_patterns: Vec<String>) -> Self {
        let root_real = std::fs::canonicalize(&root_path).unwrap_or_else(|_| root_path.clone());
        Self {
            name,
            root_path: Arc::new(root_path),
            root_real: Arc::new(root_real),
            exclude_globs: build_glob_set(&exclude_patterns),
            dir_name_cache: Arc::new(DirNameCache::default()),
        }
    }

    fn resolve_segment(dir_name_cache: &DirNameCache, parent: &Path, seg_nfc: &str) -> String {
        if let Ok(cache) = dir_name_cache.read() {
            if let Some(map) = cache.get(parent) {
                if let Some(raw) = map.get(seg_nfc) {
                    return raw.clone();
                }
            }
        }
        // 重建该目录的 NFC -> raw 映射
        if let Ok(rd) = std::fs::read_dir(parent) {
            let mut map = HashMap::new();
            for entry in rd.flatten() {
                if let Some(raw) = entry.file_name().to_str() {
                    map.insert(normalize_nfc(raw), raw.to_string());
                }
            }
            let resolved = map
                .get(seg_nfc)
                .cloned()
                .unwrap_or_else(|| seg_nfc.to_string());
            if let Ok(mut cache) = dir_name_cache.write() {
                if cache.len() >= DIR_NAME_CACHE_MAX {
                    cache.clear();
                }
                cache.insert(parent.to_path_buf(), map);
            }
            return resolved;
        }
        seg_nfc.to_string()
    }

    fn resolve_abs_sync(
        root_path: &Path,
        root_real: &Path,
        dir_name_cache: &DirNameCache,
        rel_path: &str,
    ) -> AppResult<PathBuf> {
        if rel_path.contains('\0') {
            return Err(AppError::bad_request("路径包含非法空字符"));
        }
        let clean = rel_path.replace('\\', "/");
        let trimmed = clean.trim();
        if trimmed.starts_with('/')
            || (trimmed.len() >= 2
                && trimmed.as_bytes()[0].is_ascii_alphabetic()
                && trimmed.as_bytes()[1] == b':')
        {
            return Err(AppError::forbidden("不允许使用绝对路径访问媒体库"));
        }
        let mut segments = Vec::new();
        for seg in trimmed.split('/') {
            if seg.is_empty() || seg == "." {
                continue;
            }
            if seg == ".." {
                return Err(AppError::forbidden("路径不允许包含上级目录跳转 (..)"));
            }
            segments.push(seg);
        }
        if segments.is_empty() {
            return Ok(root_path.to_path_buf());
        }
        let mut cur = root_path.to_path_buf();
        for seg in segments {
            let seg_nfc = normalize_nfc(seg);
            let direct = cur.join(&seg_nfc);
            if direct.exists() {
                cur = direct;
            } else {
                let raw = Self::resolve_segment(dir_name_cache, &cur, &seg_nfc);
                cur = cur.join(raw);
            }
        }
        assert_path_within_canonical_root(root_real, &cur)?;
        Ok(cur)
    }

    fn abs(&self, rel_path: &str) -> AppResult<PathBuf> {
        Self::resolve_abs_sync(
            &self.root_path,
            &self.root_real,
            &self.dir_name_cache,
            rel_path,
        )
    }

    fn deferred_abs(&self, rel_path: &str) -> impl FnOnce() -> AppResult<PathBuf> + Send + 'static {
        let root_path = Arc::clone(&self.root_path);
        let root_real = Arc::clone(&self.root_real);
        let dir_name_cache = Arc::clone(&self.dir_name_cache);
        let rel_path = rel_path.to_owned();
        move || Self::resolve_abs_sync(&root_path, &root_real, &dir_name_cache, &rel_path)
    }

    async fn abs_async(&self, rel_path: &str) -> AppResult<PathBuf> {
        tokio::task::spawn_blocking(self.deferred_abs(rel_path))
            .await
            .map_err(|err| AppError::internal(err.to_string()))?
    }

    fn invalidate_cache(&self) {
        if let Ok(mut cache) = self.dir_name_cache.write() {
            cache.clear();
            cache.shrink_to_fit();
        }
    }
}

#[async_trait]
impl FileSystemProvider for LocalProvider {
    fn kind(&self) -> RootFolderKind {
        RootFolderKind::Local
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn writable(&self) -> bool {
        true
    }

    async fn init(&self) -> AppResult<()> {
        let root = self.root_path.clone();
        tokio::task::spawn_blocking(move || -> AppResult<()> {
            let meta = std::fs::metadata(root.as_path()).map_err(|e| {
                AppError::internal(format!("本地媒体库路径不可用 {}: {e}", root.display()))
            })?;
            if !meta.is_dir() {
                return Err(AppError::internal(format!(
                    "本地媒体库路径不是文件夹: {}",
                    root.display()
                )));
            }
            Ok(())
        })
        .await
        .map_err(|e| AppError::internal(e.to_string()))?
    }

    async fn stat(&self, rel_path: &str) -> AppResult<Option<FsStat>> {
        let resolve = self.deferred_abs(rel_path);
        tokio::task::spawn_blocking(move || match std::fs::metadata(resolve()?) {
            Ok(meta) => Ok(Some(FsStat {
                is_dir: meta.is_dir(),
                size: meta.len(),
                mtime_ms: system_time_to_ms(meta.modified()),
            })),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(AppError::Io(e)),
        })
        .await
        .map_err(|e| AppError::internal(e.to_string()))?
    }

    async fn list(&self, rel_path: &str) -> AppResult<Vec<FsEntry>> {
        let resolve = self.deferred_abs(rel_path);
        let root_real = self.root_real.clone();
        let rel_base = normalize_nfc(rel_path.trim_matches('/'));
        let globs = self.exclude_globs.clone();

        tokio::task::spawn_blocking(move || -> AppResult<Vec<FsEntry>> {
            let abs_dir = resolve()?;
            let rd = std::fs::read_dir(&abs_dir).map_err(AppError::Io)?;
            let mut entries = Vec::new();
            for item in rd {
                let dirent = item.map_err(AppError::Io)?;
                let Some(raw_name) = dirent.file_name().to_str().map(String::from) else {
                    continue;
                };
                let name = normalize_nfc(&raw_name);
                let rel = join_posix(&rel_base, &name);
                if !globs.is_empty() && globs.is_match(&rel) {
                    continue;
                }
                let path = dirent.path();
                if let Ok(ft) = dirent.file_type() {
                    if ft.is_symlink() {
                        match std::fs::canonicalize(&path) {
                            Ok(real) if real.starts_with(root_real.as_path()) => {}
                            _ => continue,
                        }
                    }
                }
                let Ok(meta) = std::fs::metadata(&path) else {
                    continue;
                };
                entries.push(FsEntry {
                    name,
                    rel_path: rel,
                    is_dir: meta.is_dir(),
                    size: meta.len(),
                    mtime_ms: system_time_to_ms(meta.modified()),
                });
            }
            entries.sort_by(|a, b| {
                b.is_dir
                    .cmp(&a.is_dir)
                    .then_with(|| crate::fs::tracks::natural_cmp_strings(&a.name, &b.name))
            });
            Ok(entries)
        })
        .await
        .map_err(|e| AppError::internal(e.to_string()))?
    }

    async fn list_recursive(&self, rel_path: &str) -> AppResult<Vec<FsEntry>> {
        let resolve = self.deferred_abs(rel_path);
        let root_real = self.root_real.clone();
        let rel_root = normalize_nfc(rel_path.trim_matches('/'));
        let globs = self.exclude_globs.clone();

        tokio::task::spawn_blocking(move || -> AppResult<Vec<FsEntry>> {
            let abs_root = resolve()?;
            let root_meta = std::fs::metadata(&abs_root).map_err(AppError::Io)?;
            if !root_meta.is_dir() {
                return Err(AppError::not_found(format!(
                    "目标目录不是文件夹: {}",
                    abs_root.display()
                )));
            }
            let mut out = Vec::new();
            let mut stack = vec![(abs_root, rel_root)];
            while let Some((cur_abs, cur_rel)) = stack.pop() {
                let rd = std::fs::read_dir(&cur_abs).map_err(AppError::Io)?;
                for item in rd {
                    let dirent = item.map_err(AppError::Io)?;
                    let Some(raw_name) = dirent.file_name().to_str().map(String::from) else {
                        continue;
                    };
                    let name = normalize_nfc(&raw_name);
                    let child_rel = join_posix(&cur_rel, &name);
                    if !globs.is_empty() && globs.is_match(&child_rel) {
                        continue;
                    }
                    let path = dirent.path();
                    // 不跟随符号链接，避免越界读取或目录环
                    let ft = dirent.file_type().map_err(AppError::Io)?;
                    if ft.is_symlink() {
                        continue;
                    }
                    let meta = std::fs::symlink_metadata(&path).map_err(AppError::Io)?;
                    if meta.is_dir() {
                        if let Ok(real) = std::fs::canonicalize(&path) {
                            if !real.starts_with(root_real.as_path()) {
                                continue;
                            }
                        }
                        stack.push((path, child_rel));
                    } else {
                        out.push(FsEntry {
                            name,
                            rel_path: child_rel,
                            is_dir: false,
                            size: meta.len(),
                            mtime_ms: system_time_to_ms(meta.modified()),
                        });
                    }
                }
            }
            Ok(out)
        })
        .await
        .map_err(|e| AppError::internal(e.to_string()))?
    }

    async fn read_file(&self, rel_path: &str) -> AppResult<Vec<u8>> {
        let abs_path = self.abs_async(rel_path).await?;
        Ok(tokio::fs::read(abs_path).await?)
    }

    async fn resolve_media(&self, rel_path: &str, _mode: MediaMode) -> AppResult<MediaTarget> {
        Ok(MediaTarget::Local(self.abs_async(rel_path).await?))
    }

    async fn resolve_source(&self, rel_path: &str) -> AppResult<String> {
        let abs_path = self.abs_async(rel_path).await?;
        Ok(abs_path.to_string_lossy().into_owned())
    }

    async fn rename(&self, old_rel: &str, new_rel: &str) -> AppResult<()> {
        let resolve_old = self.deferred_abs(old_rel);
        let resolve_new = self.deferred_abs(new_rel);
        let (old_abs, new_abs) = tokio::task::spawn_blocking(move || -> AppResult<_> {
            Ok((resolve_old()?, resolve_new()?))
        })
        .await
        .map_err(|err| AppError::internal(err.to_string()))??;
        tokio::fs::rename(old_abs, new_abs).await?;
        self.invalidate_cache();
        Ok(())
    }

    fn get_local_path(&self, rel_path: &str) -> Option<PathBuf> {
        self.abs(rel_path).ok()
    }

    async fn clear_caches(&self) {
        self.invalidate_cache();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn async_paths_resolve_decomposed_names_across_rename() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let folder = root.path().join("cafe\u{301}");
        tokio::fs::create_dir(&folder).await?;
        tokio::fs::write(folder.join("song.mp3"), b"audio").await?;
        let provider = LocalProvider::new("main".into(), root.path().to_path_buf(), vec![]);
        let relative = "café/song.mp3";

        assert_eq!(provider.list("café").await?[0].rel_path, relative);
        assert_eq!(provider.list_recursive("café").await?[0].rel_path, relative);
        assert_eq!(provider.read_file(relative).await?, b"audio");
        let MediaTarget::Local(path) = provider.resolve_media(relative, MediaMode::Stream).await?
        else {
            panic!("expected a local media path");
        };
        assert_eq!(provider.get_local_path(relative).as_ref(), Some(&path));
        assert_eq!(
            provider.resolve_source(relative).await?,
            path.to_string_lossy()
        );

        provider.rename("café", "album").await?;
        assert!(provider.stat(relative).await?.is_none());
        assert_eq!(provider.read_file("album/song.mp3").await?, b"audio");
        Ok(())
    }
}
