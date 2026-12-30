use super::{creator, dlsite::build_http_client, retry_get};
use crate::config::Config;
use crate::db::works::UuidName;
use crate::error::{AppError, AppResult};
use crate::id_converter::id_number_to_code;
use scraper::{Html, Selector};

fn extract_voices(html: &str) -> AppResult<Vec<UuidName>> {
    let page = Html::parse_document(html);
    let cvs = Selector::parse(r#"a[href*="CVWorks"]"#)
        .map_err(|error| AppError::internal(error.to_string()))?;
    let voices: Vec<_> = page
        .select(&cvs)
        .map(|anchor| anchor.text().collect::<String>())
        .filter(|name| {
            !name.trim().is_empty() && !name.bytes().any(|byte| byte.is_ascii_alphabetic())
        })
        .map(|name| creator(&name))
        .collect();
    if voices.is_empty() {
        let tags = Selector::parse(r#"a[href*="TagWorks"]"#)
            .map_err(|error| AppError::internal(error.to_string()))?;
        if page.select(&tags).next().is_none() {
            return Err(AppError::BadGateway("无法解析 HVDB 作品页面".into()));
        }
    }
    Ok(voices)
}

pub async fn scrape_hvdb_vas(cfg: &Config, work_id: i64) -> AppResult<Vec<UuidName>> {
    let client = build_http_client(cfg, cfg.hvdb_timeout)?;
    let url = format!(
        "https://hvdb.me/Dashboard/WorkDetails/{}",
        id_number_to_code(work_id)
    );
    let bytes = retry_get(cfg, &client, &url, None).await?;
    extract_voices(&String::from_utf8_lossy(&bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_full_non_latin_names_and_distinguishes_empty_work_from_error_page() {
        let voices = extract_voices(
            r#"<a href="/CVWorks/1">山田<span>花子</span></a>
            <a href="/CVWorks/2">花子A</a><a href="/Other/3">別人</a>"#,
        )
        .unwrap();
        assert_eq!(voices.len(), 1);
        assert_eq!(voices[0].name, "山田花子");
        assert!(extract_voices(r#"<a href="/TagWorks/4">タグ</a>"#)
            .unwrap()
            .is_empty());
        assert!(extract_voices("<html>not found</html>").is_err());
    }
}
