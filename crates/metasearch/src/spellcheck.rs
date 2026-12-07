use serde::{Deserialize, Serialize};
use std::time::Duration;

/// Popular English & Arabic canonical terms for instant offline typo correction.
const KNOWN_POPULAR_TERMS: &[&str] = &[
    "google",
    "youtube",
    "facebook",
    "instagram",
    "pinterest",
    "twitter",
    "whatsapp",
    "telegram",
    "tiktok",
    "netflix",
    "amazon",
    "github",
    "chatgpt",
    "wikipedia",
    "reddit",
    "linkedin",
    "spotify",
    "discord",
    "twitch",
    "gmail",
    "rust",
    "python",
    "javascript",
    "جوجل",
    "يوتيوب",
    "فيسبوك",
    "انستجرام",
    "بنتريست",
    "تويتر",
    "واتساب",
    "تليجرام",
    "نتفلكس",
    "امازون",
    "ويكيبيديا",
];

/// Result of running live + offline typo detection on a search query.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SpellCheckResult {
    pub original_query: String,
    /// Present when a high-confidence typo correction was detected.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub corrected_query: Option<String>,
    /// Related autocomplete suggestions.
    pub suggestions: Vec<String>,
}

/// Checks for English or Arabic typos using live autocomplete suggestions (with a fast 450ms cap)
/// plus an instant offline Levenshtein fallback for popular sites & terms.
pub async fn check_spelling(client: &reqwest::Client, raw_query: &str) -> SpellCheckResult {
    let original = raw_query.trim().to_string();
    if original.is_empty() || original.chars().count() < 3 {
        return SpellCheckResult {
            original_query: original,
            corrected_query: None,
            suggestions: Vec::new(),
        };
    }

    // Fetch live suggestions within 450ms so we never stall Stage 1 search latency.
    let suggestions = fetch_suggestions_bounded(client, &original, Duration::from_millis(450)).await;

    let corrected = detect_correction_from_suggestions(&original, &suggestions)
        .or_else(|| offline_fuzzy_correction(&original));

    SpellCheckResult {
        original_query: original,
        corrected_query: corrected,
        suggestions,
    }
}

/// Fetches live autocomplete/spelling suggestions for the search box (`/api/suggest?q=...`).
pub async fn fetch_suggestions_bounded(
    client: &reqwest::Client,
    query: &str,
    timeout: Duration,
) -> Vec<String> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    let fut = async {
        let resp = client
            .get("https://suggestqueries.google.com/complete/search")
            .query(&[("client", "firefox"), ("q", trimmed)])
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let text = resp.text().await.ok()?;
        parse_opensearch_suggestions(&text)
    };

    tokio::time::timeout(timeout, fut)
        .await
        .ok()
        .flatten()
        .unwrap_or_default()
}

/// Parses OpenSearch JSON array format `["query", ["sugg1", "sugg2", ...]]`.
pub fn parse_opensearch_suggestions(body: &str) -> Option<Vec<String>> {
    let val: serde_json::Value = serde_json::from_str(body).ok()?;
    let arr = val.as_array()?;
    let list = arr.get(1)?.as_array()?;
    let items: Vec<String> = list
        .iter()
        .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
        .filter(|s| !s.is_empty())
        .take(8)
        .collect();
    Some(items)
}

/// Determines whether the top live suggestion is a genuine typo correction of `original`
/// (rather than merely a prefix completion like `"rust"` -> `"rust lang"`).
pub fn detect_correction_from_suggestions(
    original: &str,
    suggestions: &[String],
) -> Option<String> {
    let orig_norm = normalize_text(original);
    if orig_norm.is_empty() {
        return None;
    }

    // If the exact query already appears as one of the top suggestions, spelling is valid!
    if suggestions
        .iter()
        .take(5)
        .any(|s| normalize_text(s) == orig_norm)
    {
        return None;
    }

    let orig_word_count = orig_norm.split_whitespace().count();
    let orig_chars = orig_norm.chars().count();

    for candidate in suggestions.iter().take(3) {
        let cand_norm = normalize_text(candidate);
        if cand_norm.is_empty() || cand_norm == orig_norm {
            continue;
        }

        // Ignore pure prefix completions (e.g., "you" -> "youtube") unless the user typed a typo.
        if cand_norm.starts_with(&orig_norm) {
            continue;
        }

        let cand_word_count = cand_norm.split_whitespace().count();
        if (cand_word_count as isize - orig_word_count as isize).abs() > 1 {
            continue;
        }

        let dist = levenshtein(&orig_norm, &cand_norm);
        let max_allowed = match orig_chars {
            0..=4 => 1,
            5..=8 => 2,
            _ => 3,
        };

        if dist >= 1 && dist <= max_allowed {
            return Some(candidate.clone());
        }
    }

    None
}

/// Instant offline Levenshtein typo corrector for common single-word site names (English & Arabic).
pub fn offline_fuzzy_correction(original: &str) -> Option<String> {
    let orig_norm = normalize_text(original);
    if orig_norm.contains(' ') || orig_norm.chars().count() < 4 {
        return None;
    }

    if KNOWN_POPULAR_TERMS.iter().any(|t| *t == orig_norm) {
        return None;
    }

    let max_dist = if orig_norm.chars().count() <= 5 { 1 } else { 2 };
    let mut best: Option<(&str, usize)> = None;

    for &term in KNOWN_POPULAR_TERMS {
        let d = levenshtein(&orig_norm, term);
        if d >= 1 && d <= max_dist {
            if best.map_or(true, |(_, bd)| d < bd) {
                best = Some((term, d));
            }
        }
    }

    best.map(|(term, _)| term.to_string())
}

fn normalize_text(input: &str) -> String {
    input
        .split_whitespace()
        .map(|w| w.to_lowercase())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Unicode-aware Levenshtein edit distance (works for both English and Arabic).
pub fn levenshtein(a: &str, b: &str) -> usize {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let m = a_chars.len();
    let n = b_chars.len();

    if m == 0 {
        return n;
    }
    if n == 0 {
        return m;
    }

    let mut prev: Vec<usize> = (0..=n).collect();
    let mut curr = vec![0usize; n + 1];

    for (i, &ac) in a_chars.iter().enumerate() {
        curr[0] = i + 1;
        for (j, &bc) in b_chars.iter().enumerate() {
            let cost = usize::from(ac != bc);
            curr[j + 1] = (prev[j + 1] + 1)
                .min(curr[j] + 1)
                .min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }

    prev[n]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corrects_english_and_arabic_typos_from_suggestions() {
        let en = detect_correction_from_suggestions(
            "yutube",
            &["youtube".to_string(), "youtube music".to_string()],
        );
        assert_eq!(en.as_deref(), Some("youtube"));

        let ar = detect_correction_from_suggestions(
            "يوتوب",
            &["يوتيوب".to_string(), "يوتيوب ميوزك".to_string()],
        );
        assert_eq!(ar.as_deref(), Some("يوتيوب"));

        // Exact valid queries must NOT be falsely rewritten
        let exact = detect_correction_from_suggestions(
            "youtube",
            &["youtube".to_string(), "youtube music".to_string()],
        );
        assert_eq!(exact, None);
    }

    #[test]
    fn offline_fuzzy_catches_common_site_typos() {
        assert_eq!(offline_fuzzy_correction("pintrest").as_deref(), Some("pinterest"));
        assert_eq!(offline_fuzzy_correction("googel").as_deref(), Some("google"));
        assert_eq!(offline_fuzzy_correction("يوتوب").as_deref(), Some("يوتيوب"));
        assert_eq!(offline_fuzzy_correction("youtube"), None);
    }
}
