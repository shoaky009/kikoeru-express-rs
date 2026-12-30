use std::fs;
use std::path::{Path, PathBuf};

pub fn work_cache_dir(audio_cache_dir: &str, work_id: i64) -> PathBuf {
    Path::new(audio_cache_dir).join(work_id.to_string())
}

pub fn gen_waveform_path(audio_cache_dir: &str, work_id: i64, seq: i64) -> PathBuf {
    Path::new(audio_cache_dir).join(relative_waveform_path(work_id, seq))
}

pub fn relative_waveform_path(work_id: i64, seq: i64) -> String {
    format!("{work_id}/waveform/{seq}.kwav")
}

pub fn gen_transcode_output_path(
    audio_cache_dir: &str,
    work_id: i64,
    seq: i64,
    bit_rate: u32,
) -> PathBuf {
    work_cache_dir(audio_cache_dir, work_id)
        .join("transcode")
        .join(format!("{seq}_{bit_rate}.m4a"))
}

pub fn gen_transcode_temp_path(audio_cache_dir: &str, work_id: i64) -> PathBuf {
    let random = hex::encode(rand::random::<[u8; 6]>());
    let timestamp = chrono::Utc::now().timestamp_millis();
    work_cache_dir(audio_cache_dir, work_id)
        .join("transcode/temp")
        .join(format!("{random}_{timestamp}.m4a"))
}

pub fn delete_track_cache_files(audio_cache_dir: &str, work_id: i64, seq: i64) {
    let waveform = gen_waveform_path(audio_cache_dir, work_id, seq);
    let _ = fs::remove_file(&waveform);
    let _ = fs::remove_file(waveform.with_extension("kwav.tmp"));

    let dir = work_cache_dir(audio_cache_dir, work_id).join("transcode");
    let Ok(files) = fs::read_dir(dir) else { return };
    let prefix = format!("{seq}_");
    for file in files.flatten() {
        let name = file.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(&prefix) && name.ends_with(".m4a") {
            let _ = fs::remove_file(file.path());
        }
    }
}

pub fn delete_old_transcode_files(audio_cache_dir: &str, max_files: usize) {
    let Ok(works) = fs::read_dir(audio_cache_dir) else {
        return;
    };
    let mut entries = Vec::new();
    for work in works.flatten() {
        let dir = work.path().join("transcode");
        if !work.file_type().is_ok_and(|kind| kind.is_dir()) || dir.is_symlink() {
            continue;
        }
        let Ok(files) = fs::read_dir(dir) else {
            continue;
        };
        for file in files.flatten() {
            let Ok(metadata) = file.metadata() else {
                continue;
            };
            if metadata.is_file() {
                if let Ok(accessed) = metadata.accessed() {
                    entries.push((accessed, file.path()));
                }
            }
        }
    }
    let excess = entries.len().saturating_sub(max_files);
    if excess > 0 {
        entries.sort_unstable();
        for (_, path) in entries.into_iter().take(excess) {
            let _ = fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    #[test]
    fn cleanup_scopes_track_deletion_but_evicts_globally_by_access_time() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().to_str().unwrap();
        let waveform = gen_waveform_path(cache, 7, 1);
        assert_eq!(waveform, root.path().join("7/waveform/1.kwav"));
        let temporary = gen_transcode_temp_path(cache, 7);
        let first = gen_transcode_output_path(cache, 7, 1, 128);
        let older = gen_transcode_output_path(cache, 7, 10, 128);
        let newer = gen_transcode_output_path(cache, 8, 1, 128);
        let partial = waveform.with_extension("kwav.tmp");
        for path in [&waveform, &partial, &first, &older, &newer, &temporary] {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, []).unwrap();
        }
        delete_track_cache_files(cache, 7, 1);
        assert!(!waveform.exists() && !partial.exists() && !first.exists());
        assert!(older.exists() && newer.exists());
        let times = fs::FileTimes::new().set_accessed(SystemTime::now() - Duration::from_secs(90));
        fs::File::open(&older).unwrap().set_times(times).unwrap();
        delete_old_transcode_files(cache, 1);
        assert!(!older.exists() && newer.exists());
        delete_old_transcode_files(cache, 0);
        assert!(!newer.exists() && temporary.exists());
    }
}
