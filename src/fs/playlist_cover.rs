use crate::error::{AppError, AppResult};
use imagesize::ImageType;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub const MAX_PLAYLIST_COVER_BYTES: usize = 5 * 1024 * 1024;

fn playlist_dir(cover_folder_dir: &str) -> io::Result<PathBuf> {
    let dir = std::path::absolute(Path::new(cover_folder_dir).join("playlists"))?;
    if dir.is_symlink() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "封面路径非法"));
    }
    Ok(dir)
}

pub fn save_playlist_cover(
    cover_folder_dir: &str,
    playlist_id: i64,
    bytes: &[u8],
    content_type: Option<&str>,
) -> AppResult<String> {
    if bytes.len() > MAX_PLAYLIST_COVER_BYTES {
        return Err(AppError::PayloadTooLarge("封面文件不能超过 5MB".into()));
    }
    let ext = match (content_type, imagesize::image_type(bytes)) {
        (Some("image/jpeg"), Ok(ImageType::Jpeg)) => "jpg",
        (Some("image/png"), Ok(ImageType::Png)) => "png",
        (Some("image/webp"), Ok(ImageType::Webp)) => "webp",
        _ => return Err(AppError::bad_request("封面只支持 JPEG/PNG/WebP")),
    };
    let size =
        imagesize::blob_size(bytes).map_err(|_| AppError::bad_request("无法解析封面图片"))?;
    if size.width == 0 || size.height == 0 {
        return Err(AppError::bad_request("无法解析封面图片"));
    }
    if (size.width as f64 / size.height as f64 - 4.0 / 3.0).abs() > 0.02 + f64::EPSILON {
        return Err(AppError::bad_request("封面比例必须为 4:3"));
    }

    let dir = playlist_dir(cover_folder_dir)?;
    fs::create_dir_all(&dir)?;
    let mut timestamp = chrono::Utc::now().timestamp_millis();
    loop {
        let name = format!("playlist_{playlist_id}_{timestamp}.{ext}");
        let path = dir.join(&name);
        let mut file = match fs::File::create_new(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                timestamp += 1;
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        if let Err(error) = file.write_all(bytes) {
            drop(file);
            let _ = fs::remove_file(path);
            return Err(error.into());
        }
        return Ok(format!("playlists/{name}"));
    }
}

pub fn resolve_playlist_cover_path(cover_folder_dir: &str, cover_file: &str) -> PathBuf {
    let Some(name) = cover_file.strip_prefix("playlists/") else {
        return PathBuf::new();
    };
    if name.contains(['/', '\\', ':']) || Path::new(name).file_name().is_none() {
        return PathBuf::new();
    }
    let Ok(dir) = playlist_dir(cover_folder_dir) else {
        return PathBuf::new();
    };
    let path = dir.join(name);
    if path.is_symlink() {
        return PathBuf::new();
    }
    path
}

pub fn remove_playlist_cover_file(cover_folder_dir: &str, cover_file: &str) {
    let path = resolve_playlist_cover_path(cover_folder_dir, cover_file);
    if !path.as_os_str().is_empty() {
        let _ = fs::remove_file(path);
    }
}

pub fn remove_all_playlist_cover_files(cover_folder_dir: &str, playlist_id: i64) {
    let Ok(files) = playlist_dir(cover_folder_dir).and_then(fs::read_dir) else {
        return;
    };
    let prefix = format!("playlist_{playlist_id}_");
    for file in files.flatten() {
        if file.file_name().to_string_lossy().starts_with(&prefix) {
            let _ = fs::remove_file(file.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png_header(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        bytes.extend(width.to_be_bytes());
        bytes.extend(height.to_be_bytes());
        bytes.extend([8, 6, 0, 0, 0]);
        bytes
    }

    #[test]
    fn uploads_are_unique_and_cleanup_is_per_playlist() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().to_str().unwrap();
        let png = png_header(400, 300);
        let save = |id| save_playlist_cover(dir, id, &png, Some("image/png")).unwrap();
        let first = save(2);
        let second = save(2);
        let other = save(20);
        assert!(first.starts_with("playlists/playlist_2_") && first.ends_with(".png"));
        assert_ne!(first, second);
        assert_eq!(
            fs::read(resolve_playlist_cover_path(dir, &first)).unwrap(),
            png
        );
        remove_playlist_cover_file(dir, &first);
        assert!(!root.path().join(first).exists());
        assert!(root.path().join(&second).exists());
        remove_all_playlist_cover_files(dir, 2);
        assert!(!root.path().join(second).exists());
        assert!(root.path().join(other).exists());
    }

    #[test]
    fn rejects_wrong_dimensions_mime_and_size_before_creating_files() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().to_str().unwrap();
        let upload = |bytes: &[u8], mime| save_playlist_cover(dir, 1, bytes, mime);
        for (width, height) in [(300, 300), (407, 300), (0, 0)] {
            assert!(upload(&png_header(width, height), Some("image/png")).is_err());
        }
        assert!(upload(&png_header(4, 3), Some("image/jpeg")).is_err());
        assert!(upload(b"text", Some("image/png")).is_err());
        assert!(upload(&png_header(4, 3), None).is_err());
        assert!(matches!(
            upload(&vec![0; MAX_PLAYLIST_COVER_BYTES + 1], Some("image/png")),
            Err(AppError::PayloadTooLarge(_))
        ));
        assert!(!root.path().join("playlists").exists());
        assert!(upload(&png_header(406, 300), Some("image/png")).is_ok());
        assert!(upload(&png_header(394, 300), Some("image/png")).is_ok());
    }

    #[test]
    fn recognizes_jpeg_and_webp_and_accepts_exact_size_limit() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().to_str().unwrap();
        let jpeg = b"\xff\xd8\xff\xc0\x00\x0b\x08\x00\x03\x00\x04\x01\x01\x11\x00\xff\xd9";
        let webp = b"RIFF\x16\0\0\0WEBPVP8X\x0a\0\0\0\0\0\0\0\x03\0\0\x02\0\0";
        let name = save_playlist_cover(dir, 1, jpeg, Some("image/jpeg")).unwrap();
        assert!(name.ends_with(".jpg"));
        let name = save_playlist_cover(dir, 1, webp, Some("image/webp")).unwrap();
        assert!(name.ends_with(".webp"));
        let mut large = png_header(4, 3);
        large.resize(MAX_PLAYLIST_COVER_BYTES, 0);
        assert!(save_playlist_cover(dir, 1, &large, Some("image/png")).is_ok());
    }

    #[test]
    fn unsafe_database_paths_cannot_escape_the_playlist_directory() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().to_str().unwrap();
        fs::write(root.path().join("keep"), []).unwrap();
        fs::create_dir(root.path().join("playlists")).unwrap();
        for file in [
            "keep",
            "playlists/../keep",
            "playlists/..\\keep",
            "playlists//keep",
            "playlists/..",
        ] {
            assert!(resolve_playlist_cover_path(dir, file)
                .as_os_str()
                .is_empty());
            remove_playlist_cover_file(dir, file);
        }
        assert!(root.path().join("keep").exists());
    }
}
