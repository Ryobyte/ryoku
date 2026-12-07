use crate::engine::{EngineError, SearchContext, SearchEngine};
use crate::models::{EngineStage, SearchResult};
use async_trait::async_trait;
use scraper::Html;
use serde::Deserialize;

/// Stage 1 Fast Engine: Wikipedia MediaWiki Action API (automatically selects Arabic or English Wikipedia).
pub struct WikipediaEngine;

impl WikipediaEngine {
    pub fn new() -> Self {
        Self
    }

    /// Parses Wikipedia's `action=query&list=search` JSON response into `SearchResult`s.
    pub fn parse_response(
        &self,
        body: &str,
        article_base: &str,
        max_results: usize,
    ) -> Result<Vec<SearchResult>, EngineError> {
        let parsed: WikiApiResponse =
            serde_json::from_str(body).map_err(|e| EngineError::Parse(e.to_string()))?;

        let items = parsed.query.map(|q| q.search).unwrap_or_default();

        // Cap Wikipedia to 4 reference articles so encyclopedia hits never drown out real websites.
        let cap = max_results.min(4);

        let results = items
            .into_iter()
            .take(cap)
            .enumerate()
            .map(|(idx, item)| {
                let slug = item.title.replace(' ', "_");
                let encoded_slug = urlencoding::encode(&slug);
                let url = format!("{article_base}{encoded_slug}");
                let clean_snippet = strip_html_tags(&item.snippet);

                SearchResult::new(
                    format!("{} — Wikipedia", item.title),
                    url,
                    clean_snippet,
                    self.name(),
                    self.stage(),
                    idx,
                    self.weight(),
                )
            })
            .collect();

        Ok(results)
    }
}

impl Default for WikipediaEngine {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl SearchEngine for WikipediaEngine {
    fn name(&self) -> &'static str {
        "wikipedia"
    }

    fn display_name(&self) -> &'static str {
        "Wikipedia"
    }

    fn stage(&self) -> EngineStage {
        EngineStage::Fast
    }

    fn base_url(&self) -> &'static str {
        "https://en.wikipedia.org"
    }

    /// Intentionally lower than primary web search engines so official sites always rank above Wikipedia.
    fn weight(&self) -> f64 {
        0.55
    }

    async fn search(
        &self,
        ctx: &SearchContext,
        query: &str,
        max_results: usize,
    ) -> Result<Vec<SearchResult>, EngineError> {
        let is_arabic = query.chars().any(|c| ('\u{0600}'..='\u{06FF}').contains(&c));
        let (api_endpoint, article_base) = if is_arabic {
            (
                "https://ar.wikipedia.org/w/api.php",
                "https://ar.wikipedia.org/wiki/",
            )
        } else {
            (
                "https://en.wikipedia.org/w/api.php",
                "https://en.wikipedia.org/wiki/",
            )
        };

        let limit = max_results.clamp(1, 4).to_string();
        let response = ctx
            .direct_client
            .get(api_endpoint)
            .query(&[
                ("action", "query"),
                ("list", "search"),
                ("srsearch", query),
                ("format", "json"),
                ("utf8", "1"),
                ("srlimit", limit.as_str()),
            ])
            .header(
                reqwest::header::USER_AGENT,
                "RustBrowserMetasearch/0.1 (https://github.com/rust-browser; desktop-metasearch)",
            )
            .send()
            .await?;

        let status = response.status();
        if status.as_u16() == 429 {
            return Err(EngineError::RateLimited);
        }
        if !status.is_success() {
            return Err(EngineError::HttpStatus(status.as_u16()));
        }

        let body = response.text().await?;
        self.parse_response(&body, article_base, max_results)
    }
}

#[derive(Debug, Deserialize)]
struct WikiApiResponse {
    query: Option<WikiQuery>,
}

#[derive(Debug, Deserialize)]
struct WikiQuery {
    #[serde(default)]
    search: Vec<WikiSearchItem>,
}

#[derive(Debug, Deserialize)]
struct WikiSearchItem {
    title: String,
    #[serde(default)]
    snippet: String,
}

fn strip_html_tags(snippet: &str) -> String {
    let fragment = Html::parse_fragment(snippet);
    fragment.root_element().text().collect::<Vec<_>>().join("")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_wikipedia_json_and_strips_snippet_html() {
        let sample = r#"{
            "query": {
                "search": [
                    {
                        "title": "Rust (programming language)",
                        "snippet": "<span class=\"searchmatch\">Rust</span> is a general-purpose programming language emphasizing performance."
                    },
                    {
                        "title": "Cargo (software)",
                        "snippet": "Cargo is the official package manager for <span class=\"searchmatch\">Rust</span>."
                    }
                ]
            }
        }"#;

        let engine = WikipediaEngine::new();
        let results = engine
            .parse_response(sample, "https://en.wikipedia.org/wiki/", 5)
            .expect("should parse");
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].title, "Rust (programming language) — Wikipedia");
        assert_eq!(
            results[0].url,
            "https://en.wikipedia.org/wiki/Rust_%28programming_language%29"
        );
        assert_eq!(
            results[0].snippet,
            "Rust is a general-purpose programming language emphasizing performance."
        );
        assert_eq!(results[0].engine, "wikipedia");
        assert_eq!(results[0].stage, EngineStage::Fast);
    }
}
