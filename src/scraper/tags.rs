use serde::Deserialize;
use std::collections::BTreeMap;
use std::sync::OnceLock;

type Locales<Entry> = BTreeMap<String, Entry>;
type Tags<Entry> = BTreeMap<i64, Locales<Entry>>;

#[derive(Deserialize)]
struct UncensoredTag {
    name: String,
}

fn localized<'a, Entry>(locales: &'a Locales<Entry>, language: &str) -> Option<&'a Entry> {
    let prefix = language
        .split_once('-')
        .map_or(language, |(prefix, _)| prefix);
    locales
        .get(language)
        .or_else(|| {
            locales.iter().find_map(|(key, value)| {
                key.strip_prefix(prefix)?.starts_with('-').then_some(value)
            })
        })
        .or_else(|| locales.get("ja-jp"))
}

pub fn resolve_tag_name(tag_id: i64, tag_language: &str) -> Option<String> {
    static TAGS: OnceLock<Tags<String>> = OnceLock::new();
    let tags = TAGS.get_or_init(|| {
        serde_json::from_str(include_str!("../../assets/dlsite_tag_map.json")).unwrap_or_else(
            |error| {
                tracing::error!(%error, "无法解析 DLsite 标签表");
                Tags::new()
            },
        )
    });
    localized(tags.get(&tag_id)?, tag_language).cloned()
}

pub fn all_uncensored_tag_entries(tag_language: &str) -> Vec<(i64, String)> {
    static TAGS: OnceLock<Tags<UncensoredTag>> = OnceLock::new();
    let tags = TAGS.get_or_init(|| {
        serde_json::from_str(include_str!("../../assets/dlsite_tag_uncensored_lut.json"))
            .unwrap_or_else(|error| {
                tracing::error!(%error, "无法解析 DLsite 原始标签表");
                Tags::new()
            })
    });
    tags.iter()
        .filter_map(|(&id, entries)| {
            let tag = localized(entries, tag_language)?;
            (!tag.name.is_empty()).then(|| (id, tag.name.clone()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_exact_then_language_then_japanese() {
        assert_eq!(resolve_tag_name(1, "zh-tw").as_deref(), Some("學校/校園"));
        assert_eq!(resolve_tag_name(1, "zh-hk").as_deref(), Some("学校/学园"));
        assert_eq!(
            resolve_tag_name(1, "en").as_deref(),
            Some("School / Academy")
        );
        assert_eq!(resolve_tag_name(1, "fr-fr").as_deref(), Some("学校/学園"));
        assert_eq!(resolve_tag_name(25, "en-us").as_deref(), Some("ヤキモチ"));
        assert_eq!(resolve_tag_name(27, "fr-fr"), None);
        assert_eq!(resolve_tag_name(-1, "zh-cn"), None);
    }

    #[test]
    fn uncensored_names_are_ordered_by_numeric_id_and_use_the_same_fallback() {
        let entries = all_uncensored_tag_entries("en-gb");
        assert!(entries.contains(&(114, "Coercion / Compulsion".to_string())));
        assert!(entries.windows(2).all(|pair| pair[0].0 < pair[1].0));
        assert_eq!(
            all_uncensored_tag_entries("zh-tw"),
            all_uncensored_tag_entries("zh-cn")
        );
        assert!(all_uncensored_tag_entries("ja-jp").contains(&(114, "強制/無理矢理".to_string())));
    }
}
