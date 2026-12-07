use url::Url;

/// Classification result for omnibox or CLI user input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OmniboxTarget {
    Url(String),
    SearchQuery(String),
}

/// Classifies raw user input into either a navigable URL or a search query.
pub fn classify_input(raw: &str) -> OmniboxTarget {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return OmniboxTarget::SearchQuery(String::new());
    }

    // Internal browser schemes or explicit URL schemes (http, https, chrome, file, about, data)
    let lower = trimmed.to_ascii_lowercase();
    for prefix in [
        "http://",
        "https://",
        "chrome://",
        "chrome-extension://",
        "file://",
        "about:",
        "data:",
        "view-source:",
    ] {
        if lower.starts_with(prefix) {
            return OmniboxTarget::Url(trimmed.to_string());
        }
    }

    // Any whitespace means it's a search query, not a bare domain/URL.
    if trimmed.chars().any(char::is_whitespace) {
        return OmniboxTarget::SearchQuery(trimmed.to_string());
    }

    // Localhost or explicit loopback/IPv4 address with optional port/path
    let host_part = trimmed.split('/').next().unwrap_or(trimmed);
    let host_no_port = host_part.split(':').next().unwrap_or(host_part);

    if host_no_port.eq_ignore_ascii_case("localhost") || is_ipv4(host_no_port) {
        return OmniboxTarget::Url(format!("http://{trimmed}"));
    }

    // File names such as `main.py` or `node.js` are searches, unless a path follows.
    let ext = host_no_port.rsplit('.').next().unwrap_or_default().to_ascii_lowercase();
    if host_part == trimmed
        && matches!(
            ext.as_str(),
            "js" | "ts" | "jsx" | "tsx" | "py" | "txt" | "json" | "html" | "css" | "exe" | "dll" | "cpp" | "java" | "pdf" | "docx" | "xlsx" | "yml" | "toml"
        )
    {
        return OmniboxTarget::SearchQuery(trimmed.to_string());
    }

    // Bare domain with a plausible TLD (e.g., `pinterest.com`, `rust-lang.org/learn`)
    if looks_like_domain(host_no_port) {
        return OmniboxTarget::Url(format!("https://{trimmed}"));
    }

    OmniboxTarget::SearchQuery(trimmed.to_string())
}

/// Resolves user input into a final navigable URL, routing all search queries
/// to the local embedded metasearch server (`http://127.0.0.1:<port>/search?q=<query>`).
pub fn resolve_input(raw: &str, metasearch_base_url: &str) -> String {
    let base = metasearch_base_url.trim_end_matches('/');
    match classify_input(raw) {
        OmniboxTarget::Url(url) => url,
        OmniboxTarget::SearchQuery(query) if query.is_empty() => format!("{base}/"),
        OmniboxTarget::SearchQuery(query) => {
            format!("{base}/search?q={}", urlencoding::encode(&query))
        }
    }
}

/// Inspects a Chromium omnibox navigation URL and extracts a search query if Chromium
/// attempted to route a default omnibox search to an external fallback search engine
/// (e.g., `google.com/search?q=...&sourceid=chrome`), allowing seamless redirection to local metasearch.
pub fn extract_chrome_omnibox_fallback_query(raw_url: &str) -> Option<String> {
    let parsed = Url::parse(raw_url).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    let path = parsed.path();

    let is_google_chrome_omnibox = (host == "www.google.com" || host == "google.com")
        && path == "/search"
        && parsed
            .query_pairs()
            .any(|(k, v)| k == "sourceid" && v.eq_ignore_ascii_case("chrome"));

    if !is_google_chrome_omnibox {
        return None;
    }

    parsed
        .query_pairs()
        .find(|(k, _)| k == "q")
        .map(|(_, v)| v.into_owned())
        .filter(|q| !q.trim().is_empty())
}

fn is_ipv4(s: &str) -> bool {
    let parts: Vec<&str> = s.split('.').collect();
    parts.len() == 4 && parts.iter().all(|p| p.parse::<u8>().is_ok())
}

fn looks_like_domain(host: &str) -> bool {
    if !host.contains('.') || host.starts_with('.') || host.ends_with('.') || host.contains("..") {
        return false;
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    let tld = labels.last().copied().unwrap_or_default();
    let valid_tld = tld.len() >= 2 && tld.chars().all(|c| c.is_ascii_alphabetic());
    let valid_labels = labels.iter().all(|label| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-')
    });
    valid_tld && valid_labels
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_urls_from_search_queries() {
        let base = "http://127.0.0.1:54321";

        assert_eq!(
            resolve_input("https://www.pinterest.com", base),
            "https://www.pinterest.com"
        );
        assert_eq!(
            resolve_input("pinterest.com/ideas", base),
            "https://pinterest.com/ideas"
        );
        assert_eq!(
            resolve_input("localhost:3000/api", base),
            "http://localhost:3000/api"
        );
        assert_eq!(
            resolve_input("127.0.0.1:8080", base),
            "http://127.0.0.1:8080"
        );
        assert_eq!(
            resolve_input("chrome://extensions", base),
            "chrome://extensions"
        );
        assert_eq!(
            resolve_input("rust async metasearch", base),
            "http://127.0.0.1:54321/search?q=rust%20async%20metasearch"
        );
        assert_eq!(
            resolve_input("rust", base),
            "http://127.0.0.1:54321/search?q=rust"
        );
        assert_eq!(
            resolve_input("node.js", base),
            "http://127.0.0.1:54321/search?q=node.js"
        );
        assert_eq!(resolve_input("", base), "http://127.0.0.1:54321/");
    }

    #[test]
    fn extracts_chrome_fallback_omnibox_search() {
        assert_eq!(
            extract_chrome_omnibox_fallback_query(
                "https://www.google.com/search?q=rust+cef&sourceid=chrome&ie=UTF-8"
            ),
            Some("rust cef".to_string())
        );
        // Normal user click to google.com without sourceid=chrome is NOT hijacked
        assert_eq!(
            extract_chrome_omnibox_fallback_query("https://www.google.com/search?q=rust"),
            None
        );
    }
}
