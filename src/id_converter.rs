use regex::Regex;
use std::sync::OnceLock;
use uuid::Uuid;

/// 作品 ID 分割因子：低 12 位十进制存番号数字，高位存类型 (RJ=0, BJ=1, VJ=2, CC=3)
pub const ID_SPLITTER: i64 = 1_000_000_000_000;
pub const ID_TYPE_LIST: [&str; 4] = ["RJ", "BJ", "VJ", "CC"];

/// 社团 ID 分割因子：RG=0, BG=1, VG=2
pub const CIRCLE_ID_SPLITTER: i64 = 1_000_000_000;
pub const CIRCLE_ID_TYPE_LIST: [&str; 3] = ["RG", "BG", "VG"];

/// 与原版 kikoeru-express 完全一致的 UUID v5 命名空间（用于 VA 与画师 ID）
pub const NAME_UUID_NAMESPACE: Uuid = Uuid::from_bytes([
    0x69, 0x9d, 0x9c, 0x07, 0xb9, 0x65, 0x43, 0x99, 0xba, 0xfd, 0x18, 0xa3, 0xca, 0xcf, 0x07, 0x3c,
]);

/// 根据声优/画师名称计算确定性 UUID v5（与 Node 版 uuid.v5(name, '699d9c07-b965-4399-bafd-18a3cacf073c') 逐字符一致）
pub fn name_to_uuid(name: &str) -> String {
    Uuid::new_v5(&NAME_UUID_NAMESPACE, name.as_bytes()).to_string()
}

pub fn get_id_type_number(id: i64) -> i64 {
    id / ID_SPLITTER
}

pub fn get_id_digit(id: i64) -> i64 {
    id % ID_SPLITTER
}

pub fn format_id(id_digit: i64) -> String {
    if id_digit >= 1_000_000 {
        format!("{id_digit:08}")
    } else {
        format!("{id_digit:06}")
    }
}

/// 1 -> "RJ000001", 1000000 -> "RJ01000000", 1e12+1 -> "BJ000001"
pub fn id_number_to_code(id: i64) -> String {
    let id_digit = get_id_digit(id);
    let id_type = get_id_type_number(id) as usize;
    let prefix = ID_TYPE_LIST.get(id_type).copied().unwrap_or("RJ");
    format!("{prefix}{}", format_id(id_digit))
}

/// "RJ000001" -> 1, "BJ000001" -> 1_000_000_000_001
pub fn code_to_id_number(code: &str) -> Option<i64> {
    let trimmed = code.trim();
    if trimmed.len() < 3 || !trimmed.is_ascii() {
        return None;
    }
    let up = trimmed.to_ascii_uppercase();
    let prefix = up.get(..2)?;
    let type_idx = ID_TYPE_LIST.iter().position(|&t| t == prefix)? as i64;
    let digits_str = up.get(2..)?;
    if !digits_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let digits: i64 = digits_str.parse().ok()?;
    Some(type_idx * ID_SPLITTER + digits)
}

pub fn get_id_type_string_from_id(id: i64) -> &'static str {
    let idx = get_id_type_number(id) as usize;
    ID_TYPE_LIST.get(idx).copied().unwrap_or("RJ")
}

pub fn get_id_type_string_from_code(code: &str) -> Option<String> {
    let trimmed = code.trim();
    if trimmed.len() >= 2 && trimmed.is_ascii() {
        trimmed.get(..2).map(|s| s.to_ascii_uppercase())
    } else {
        None
    }
}

pub fn get_id_digit_from_code(code: &str) -> &str {
    let trimmed = code.trim();
    if trimmed.is_ascii() {
        trimmed.get(2..).unwrap_or("")
    } else {
        ""
    }
}

/// RG01105 -> 1105, BG01105 -> 1000001105
pub fn circle_code_to_id(code: &str) -> Option<i64> {
    let up = code.trim().to_uppercase();
    for (idx, prefix) in CIRCLE_ID_TYPE_LIST.iter().enumerate() {
        if let Some(rest) = up.strip_prefix(prefix) {
            let digits: i64 = rest.parse().ok()?;
            return Some((idx as i64) * CIRCLE_ID_SPLITTER + digits);
        }
    }
    None
}

pub fn circle_id_to_code(id: i64) -> String {
    let idx = (id / CIRCLE_ID_SPLITTER) as usize;
    let digit = id % CIRCLE_ID_SPLITTER;
    let prefix = CIRCLE_ID_TYPE_LIST.get(idx).copied().unwrap_or("RG");
    format!("{prefix}{digit:05}")
}

pub fn is_custom_code(code: &str) -> bool {
    code.to_uppercase().starts_with("CC")
}

pub fn min_custom_number() -> i64 {
    ID_SPLITTER * 3 + 1
}

pub fn max_custom_number() -> i64 {
    ID_SPLITTER * 4 - 1
}

pub fn is_valid_work_id(id: i64) -> bool {
    get_id_digit(id) != 0
}

/// 修复番号位数：不足 6 位补到 6 位，7 位补到 8 位
pub fn try_normalize_code(raw_code: &str) -> Option<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^([a-zA-Z]{2})(\d+)$").expect("valid regex"));
    let caps = re.captures(raw_code.trim())?;
    let prefix = caps[1].to_uppercase();
    let mut digits = caps[2].to_string();
    if digits.len() < 6 {
        digits = format!("{digits:0>6}");
    } else if digits.len() > 6 && digits.len() < 8 {
        digits = format!("{digits:0>8}");
    }
    Some(format!("{prefix}{digits}"))
}

/// 从文件夹名匹配 RJ/BJ/VJ/CC 番号字节范围（大小写不敏感，便于精确原地替换小写前缀如 `cc000000`）
pub fn find_work_code_span(folder_name: &str) -> Option<(usize, usize)> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"(?i)((?:RJ|BJ|VJ|CC)\d+)").expect("valid regex"));
    re.captures(folder_name)
        .and_then(|c| c.get(1))
        .map(|m| (m.start(), m.end()))
}

/// 从文件夹名匹配 RJ/BJ/VJ/CC 番号（与原版 `/((RJ|BJ|VJ|CC)\d+)/i` 一致）
pub fn match_work_code(folder_name: &str) -> Option<String> {
    let (start, end) = find_work_code_span(folder_name)?;
    Some(folder_name[start..end].to_uppercase())
}

pub fn is_work_folder_name(folder_name: &str) -> bool {
    match_work_code(folder_name).is_some()
}

/// 在相对路径各段中寻找第一个包含番号的文件夹段
pub fn try_match_work_code_from_top_path(relative_path: &str) -> Option<(String, String)> {
    let parts: Vec<&str> = relative_path.split('/').filter(|s| !s.is_empty()).collect();
    for (idx, part) in parts.iter().enumerate() {
        if let Some(code) = match_work_code(part) {
            let folder_path = parts[..=idx].join("/");
            return Some((code, folder_path));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_conversion_matches_kikoeru_express() {
        assert_eq!(id_number_to_code(1), "RJ000001");
        assert_eq!(id_number_to_code(128949), "RJ128949");
        assert_eq!(id_number_to_code(1_000_000), "RJ01000000");
        assert_eq!(id_number_to_code(ID_SPLITTER + 1), "BJ000001");
        assert_eq!(id_number_to_code(2 * ID_SPLITTER + 1_000_000), "VJ01000000");
        assert_eq!(id_number_to_code(3 * ID_SPLITTER + 1), "CC000001");

        assert_eq!(code_to_id_number("RJ000001"), Some(1));
        assert_eq!(code_to_id_number("RJ01585738"), Some(1_585_738));
        assert_eq!(code_to_id_number("BJ000001"), Some(ID_SPLITTER + 1));
        assert_eq!(code_to_id_number("VJ000001"), Some(2 * ID_SPLITTER + 1));
        assert_eq!(code_to_id_number("CC000000"), Some(3 * ID_SPLITTER));
    }

    #[test]
    fn circle_conversion_matches_kikoeru_express() {
        assert_eq!(circle_code_to_id("RG01105"), Some(1105));
        assert_eq!(circle_code_to_id("BG01105"), Some(1_000_001_105));
        assert_eq!(circle_id_to_code(1105), "RG01105");
        assert_eq!(circle_id_to_code(1_000_001_105), "BG01105");
    }

    #[test]
    fn normalize_code_pads_correctly() {
        assert_eq!(try_normalize_code("RJ12345"), Some("RJ012345".to_string()));
        assert_eq!(try_normalize_code("RJ123456"), Some("RJ123456".to_string()));
        assert_eq!(
            try_normalize_code("RJ1234567"),
            Some("RJ01234567".to_string())
        );
        assert_eq!(
            try_normalize_code("RJ01234567"),
            Some("RJ01234567".to_string())
        );
    }

    #[test]
    fn name_to_uuid_is_deterministic_v5() {
        let id = name_to_uuid("N/A");
        assert_eq!(id.len(), 36);
        assert_eq!(id, name_to_uuid("N/A"));
    }
}
