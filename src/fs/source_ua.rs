pub fn get_source_user_agent(source: &str) -> Option<&'static str> {
    let url = url::Url::parse(source).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let host = url.domain()?;
    ["baidupcs.com", "pcs.baidu.com", "pan.baidu.com"]
        .iter()
        .any(|domain| {
            host.strip_suffix(domain)
                .is_some_and(|prefix| prefix.is_empty() || prefix.ends_with('.'))
        })
        .then_some("pan.baidu.com")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_http_hosts_and_subdomains_only() {
        for source in [
            "https://cdn.BaiduPCS.com:443/download",
            "http://d.pcs.baidu.com/",
            "https://pan.baidu.com",
        ] {
            assert_eq!(get_source_user_agent(source), Some("pan.baidu.com"));
        }
        for source in [
            "/tmp/baidupcs.com/a.wav",
            "ftp://pcs.baidu.com",
            "https://fakebaidupcs.com",
            "https://pan.baidu.com.example.org",
            "https://example.org/?url=pan.baidu.com",
        ] {
            assert_eq!(get_source_user_agent(source), None);
        }
    }
}
