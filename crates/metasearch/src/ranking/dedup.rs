use crate::models::{format_display_url, SearchResult};
use std::collections::HashMap;
use url::Url;

const TRACKING_PARAMS: &[&str] = &[
    "fbclid",
    "gclid",
    "dclid",
    "msclkid",
    "mc_cid",
    "mc_eid",
    "ref",
    "ref_src",
    "ref_url",
    "srsltid",
    "igsh",
    "si",
];

/// Merges results with the same address. The order says nothing yet, and neither do the scores.
pub fn merge(results: Vec<SearchResult>) -> Vec<SearchResult> {
        let mut by_canonical: HashMap<String, SearchResult> = HashMap::new();
        let mut order: Vec<String> = Vec::new();

        for mut item in results {
            let key = normalize_url(&item.url);

            if let Some(existing) = by_canonical.get_mut(&key) {
                for src in item.sources {
                    if !existing.sources.contains(&src) {
                        existing.sources.push(src);
                    }
                }

                // Prefer HTTPS URL if the existing entry was HTTP.
                if existing.url.starts_with("http://") && item.url.starts_with("https://") {
                    existing.url = item.url;
                    existing.display_url = format_display_url(&existing.url);
                }

                // Keep the richer snippet and non-empty title.
                if item.snippet.len() > existing.snippet.len() {
                    existing.snippet = item.snippet;
                }
                if existing.title.is_empty() && !item.title.is_empty() {
                    existing.title = item.title;
                }

                existing.is_official = existing.is_official || item.is_official;
            } else {
                if item.sources.is_empty() {
                    item.sources.push(item.engine.clone());
                }
                order.push(key.clone());
                by_canonical.insert(key, item);
            }
        }

        order
            .into_iter()
            .filter_map(|k| by_canonical.remove(&k))
            .collect()
}

/// Normalizes a URL into a canonical comparison key for cross-engine deduplication.
pub fn normalize_url(raw: &str) -> String {
    let trimmed = raw.trim();
    let Ok(mut parsed) = Url::parse(trimmed) else {
        return trimmed.to_lowercase();
    };

    // Normalize host: lowercase & strip common mobile/www prefixes.
    let host = parsed
        .host_str()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let host = host
        .strip_prefix("www.")
        .or_else(|| host.strip_prefix("m."))
        .or_else(|| host.strip_prefix("mobile."))
        .unwrap_or(&host)
        .to_string();

    // Remove fragment (#section).
    parsed.set_fragment(None);

    // Filter out tracking query parameters and sort remaining pairs deterministically.
    let mut query_pairs: Vec<(String, String)> = parsed
        .query_pairs()
        .filter(|(k, _)| {
            let lower = k.to_ascii_lowercase();
            !lower.starts_with("utm_") && !TRACKING_PARAMS.contains(&lower.as_str())
        })
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    query_pairs.sort();

    // Normalize path: collapse trailing slash except on root.
    let path = parsed.path().trim_end_matches('/');

    // Include non-default port if present.
    let port_part = match (parsed.scheme(), parsed.port()) {
        ("http", Some(80)) | ("https", Some(443)) | (_, None) => String::new(),
        (_, Some(p)) => format!(":{p}"),
    };

    if query_pairs.is_empty() {
        format!("{host}{port_part}{path}")
    } else {
        let qs = query_pairs
            .into_iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("&");
        format!("{host}{port_part}{path}?{qs}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::EngineStage;

    #[test]
    fn normalizes_equivalent_urls_identically() {
        let a = normalize_url("https://www.rust-lang.org/tools/install/?utm_source=brave#top");
        let b = normalize_url("http://rust-lang.org:80/tools/install?fbclid=xyz");
        assert_eq!(a, b);
        assert_eq!(a, "rust-lang.org/tools/install");
    }

    #[test]
    fn merges_duplicates() {
        let results = vec![
            SearchResult::new(
                "Rust",
                "http://www.rust-lang.org/?utm_medium=search",
                "Short snippet",
                "mojeek",
                EngineStage::Fast,
                1,
                1.0,
            ),
            SearchResult::new(
                "Rust Programming Language",
                "https://rust-lang.org/",
                "A much more detailed official snippet about the Rust programming language.",
                "duckduckgo",
                EngineStage::Tor,
                0,
                1.2,
            ),
        ];

        let merged = merge(results);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].url, "https://rust-lang.org/");
        assert!(merged[0].sources.contains(&"mojeek".to_string()));
        assert!(merged[0].sources.contains(&"duckduckgo".to_string()));
        assert!(merged[0].snippet.contains("much more detailed"));
    }
}
