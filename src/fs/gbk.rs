use encoding_rs::{GBK, SHIFT_JIS};
use std::fs;
use std::io;
use std::path::Path;

pub fn propose_gbk_name(name: &str) -> Option<String> {
    let (bytes, _, unmappable) = GBK.encode(name);
    if unmappable || GBK.decode_without_bom_handling_and_without_replacement(&bytes)? != name {
        return None;
    }
    let converted = SHIFT_JIS.decode_without_bom_handling_and_without_replacement(&bytes)?;
    if converted.is_empty()
        || converted == name
        || converted.chars().any(|ch| {
            ch.is_control() || matches!(ch, '\u{fffd}' | '\u{ff61}'..='\u{ff9f}' | '/' | '\\')
        })
    {
        return None;
    }
    Some(converted.into_owned())
}

pub fn fix_gbk_shift_jis_recursive(work_dir: &Path) -> io::Result<usize> {
    let mut renamed = 0;
    for entry in fs::read_dir(work_dir)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            renamed += fix_gbk_shift_jis_recursive(&path)?;
        }
        let Some(name) = entry.file_name().to_str().and_then(propose_gbk_name) else {
            continue;
        };
        let target = work_dir.join(name);
        match target.symlink_metadata() {
            Ok(_) => continue,
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
        fs::rename(path, target)?;
        renamed += 1;
    }
    Ok(renamed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_suggests_lossless_safe_changes() {
        assert_eq!(
            propose_gbk_name("擔杮岅.wav").as_deref(),
            Some("日本語.wav")
        );
        for name in [
            "",
            "01.wav",
            "日本語",
            "擔杮岅🎧",
            "擔杮岅/",
            "擔杮岅\\",
            "擔杮岅\n",
        ] {
            assert_eq!(propose_gbk_name(name), None, "{name:?}");
        }
    }

    #[test]
    fn repairs_children_before_directories_and_preserves_existing_files() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("擔杮岅");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("擔杮岅.wav"), "audio").unwrap();
        fs::write(dir.join("擔杮岅.txt"), "old").unwrap();
        fs::write(dir.join("日本語.txt"), "keep").unwrap();
        assert_eq!(fix_gbk_shift_jis_recursive(root.path()).unwrap(), 2);
        let fixed = root.path().join("日本語");
        assert!(fixed.join("日本語.wav").exists());
        assert!(fixed.join("擔杮岅.txt").exists());
        assert_eq!(fs::read(fixed.join("日本語.txt")).unwrap(), b"keep");
        assert_eq!(fix_gbk_shift_jis_recursive(root.path()).unwrap(), 0);
    }
}
