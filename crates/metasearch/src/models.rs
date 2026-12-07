use serde::{Deserialize, Serialize};
use url::Url;

/// Execution stage of a search engine within the two-stage progressive pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineStage {
    /// Stage 1: Fast direct HTTP/API search engines.
    Fast,
    /// Stage 2: Tor-routed anti-bot engines (`arti-client` / SOCKS5 fallback).
    Tor,
}

/// Identifies which cache tier served an immediate cached response.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CacheLayer {
    L1Memory,
    L2Sqlite,
}

/// Static metadata describing a registered search engine.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineMeta {
    pub name: String,
    pub display_name: String,
    pub stage: EngineStage,
    pub base_url: String,
}

/// The part of the results page a result belongs to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Section {
    Official,
    #[default]
    Best,
    Discussions,
    More,
}

/// A single normalized search result returned by an engine.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SearchResult {
    pub title: String,
    pub url: String,
    pub display_url: String,
    pub snippet: String,
    pub engine: String,
    pub stage: EngineStage,
    pub score: f64,
    pub sources: Vec<String>,
    pub is_official: bool,
    #[serde(default)]
    pub section: Section,
}

impl SearchResult {
    /// Constructs a new `SearchResult` with derived `display_url` and initial source metadata.
    pub fn new(
        title: impl Into<String>,
        url: impl Into<String>,
        snippet: impl Into<String>,
        engine: impl Into<String>,
        stage: EngineStage,
        rank_index: usize,
        engine_weight: f64,
    ) -> Self {
        let url_str = url.into().trim().to_string();
        let engine_str = engine.into();
        let display_url = format_display_url(&url_str);
        // Base reciprocal-rank score refined by deduplication & official domain boost plugins.
        let score = engine_weight / ((rank_index as f64) + 1.0);

        Self {
            title: collapse_whitespace(&title.into()),
            url: url_str,
            display_url,
            snippet: collapse_whitespace(&snippet.into()),
            sources: vec![engine_str.clone()],
            engine: engine_str,
            stage,
            score,
            is_official: false,
            section: Section::default(),
        }
    }
}

/// Live lifecycle state of an individual engine during a search request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineState {
    Pending,
    Searching,
    Completed,
    Standby,
    Timeout,
    Error,
}

/// Progress update emitted for a single engine.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineStatus {
    pub engine: String,
    pub display_name: String,
    pub stage: EngineStage,
    pub state: EngineState,
    pub result_count: usize,
    pub latency_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// Real-time Server-Sent Event payload streamed from `/api/search/stream`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SearchEvent {
    Started {
        query: String,
        engines: Vec<EngineMeta>,
        cache_hit: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        cache_layer: Option<CacheLayer>,
    },
    /// Emitted when a typo was automatically corrected before querying upstream engines.
    SpellCorrection {
        original_query: String,
        corrected_query: String,
        suggestions: Vec<String>,
    },
    EngineUpdate(EngineStatus),
    ResultsBatch {
        engine: String,
        stage: EngineStage,
        results: Vec<SearchResult>,
    },
    /// Authoritative deduplicated & ranked list pushed after each merge or cache hit.
    ResultsSnapshot {
        results: Vec<SearchResult>,
    },
    StageComplete {
        stage: EngineStage,
        elapsed_ms: u64,
    },
    Finished {
        total_results: usize,
        elapsed_ms: u64,
        cache_hit: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        cache_layer: Option<CacheLayer>,
    },
}

/// Aggregated response returned by the non-streaming JSON endpoint `/api/search`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchResponse {
    pub query: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub corrected_from: Option<String>,
    pub cache_hit: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_layer: Option<CacheLayer>,
    pub elapsed_ms: u64,
    pub engines: Vec<EngineStatus>,
    pub results: Vec<SearchResult>,
}

/// Formats a URL into a clean breadcrumb-like display string (e.g., `rust-lang.org › learn`).
pub fn format_display_url(raw_url: &str) -> String {
    match Url::parse(raw_url) {
        Ok(parsed) => {
            let host = parsed
                .host_str()
                .unwrap_or(raw_url)
                .trim_start_matches("www.");
            let path_segments: Vec<&str> = parsed
                .path_segments()
                .map(|segs| segs.filter(|s| !s.is_empty()).take(3).collect())
                .unwrap_or_default();

            if path_segments.is_empty() {
                host.to_string()
            } else {
                format!("{host} › {}", path_segments.join(" › "))
            }
        }
        Err(_) => raw_url.to_string(),
    }
}

/// Collapses runs of whitespace and trims leading/trailing whitespace.
pub fn collapse_whitespace(input: &str) -> String {
    input.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_display_url_cleanly() {
        assert_eq!(
            format_display_url("https://www.rust-lang.org/tools/install?foo=bar"),
            "rust-lang.org › tools › install"
        );
        assert_eq!(
            format_display_url("https://en.wikipedia.org/"),
            "en.wikipedia.org"
        );
    }

    #[test]
    fn collapses_whitespace_in_result_fields() {
        let res = SearchResult::new(
            "  Rust   Programming \n Language ",
            "https://www.rust-lang.org/",
            "  A  fast\t\tand reliable   language. ",
            "brave",
            EngineStage::Fast,
            0,
            1.2,
        );
        assert_eq!(res.title, "Rust Programming Language");
        assert_eq!(res.snippet, "A fast and reliable language.");
        assert_eq!(res.display_url, "rust-lang.org");
        assert!((res.score - 1.2).abs() < f64::EPSILON);
    }
}
