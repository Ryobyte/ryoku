use crate::engine::{resolve_url, EngineError, SearchContext, SearchEngine};
use crate::models::{EngineStage, SearchResult};
use async_trait::async_trait;
use scraper::{Html, Selector};

/// Stage 1 Fast Engine: Mojeek independent index HTML scraper.
pub struct MojeekEngine {
    search_url: String,
}

impl MojeekEngine {
    pub fn new() -> Self {
        Self {
            search_url: "https://www.mojeek.com/search".to_string(),
        }
    }

    /// Parses Mojeek standard HTML search results.
    pub fn parse_html(&self, html: &str, max_results: usize) -> Result<Vec<SearchResult>, EngineError> {
        let document = Html::parse_document(html);

        let item_sel = Selector::parse("ul.results-standard li")
            .map_err(|e| EngineError::Parse(format!("selector error: {e}")))?;
        let title_link_sel = Selector::parse("a.title")
            .map_err(|e| EngineError::Parse(format!("selector error: {e}")))?;
        let snippet_sel = Selector::parse("p.s")
            .map_err(|e| EngineError::Parse(format!("selector error: {e}")))?;

        let mut results = Vec::new();
        let mut seen = std::collections::HashSet::new();

        for item in document.select(&item_sel) {
            if results.len() >= max_results {
                break;
            }

            let Some(anchor) = item.select(&title_link_sel).next() else {
                continue;
            };
            let Some(href) = anchor.value().attr("href") else {
                continue;
            };
            let Some(url) = resolve_url(href, self.base_url()) else {
                continue;
            };
            if !seen.insert(url.clone()) {
                continue;
            }

            let title = anchor.text().collect::<Vec<_>>().join(" ");
            if title.trim().is_empty() {
                continue;
            }

            let snippet = item
                .select(&snippet_sel)
                .next()
                .map(|el| el.text().collect::<Vec<_>>().join(" "))
                .unwrap_or_default();

            let rank_idx = results.len();
            results.push(SearchResult::new(
                title,
                url,
                snippet,
                self.name(),
                self.stage(),
                rank_idx,
                self.weight(),
            ));
        }

        Ok(results)
    }
}

impl Default for MojeekEngine {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl SearchEngine for MojeekEngine {
    fn name(&self) -> &'static str {
        "mojeek"
    }

    fn display_name(&self) -> &'static str {
        "Mojeek"
    }

    fn stage(&self) -> EngineStage {
        EngineStage::Fast
    }

    fn base_url(&self) -> &'static str {
        "https://www.mojeek.com"
    }

    fn weight(&self) -> f64 {
        1.0
    }

    async fn search(
        &self,
        ctx: &SearchContext,
        query: &str,
        max_results: usize,
    ) -> Result<Vec<SearchResult>, EngineError> {
        let response = ctx
            .direct_client
            .get(&self.search_url)
            .query(&[("q", query)])
            .header(reqwest::header::ACCEPT, "text/html,application/xhtml+xml")
            .header(reqwest::header::ACCEPT_LANGUAGE, "en-US,en;q=0.9")
            .send()
            .await?;

        let status = response.status();
        if status.as_u16() == 429 || status.as_u16() == 403 {
            return Err(EngineError::RateLimited);
        }
        if !status.is_success() {
            return Err(EngineError::HttpStatus(status.as_u16()));
        }

        let body = response.text().await?;
        self.parse_html(&body, max_results)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mojeek_standard_results() {
        let html = r#"
        <html><body>
          <ul class="results-standard">
            <li>
              <a class="title" href="https://tokio.rs/">Tokio - An asynchronous Rust runtime</a>
              <p class="u">tokio.rs</p>
              <p class="s">Build reliable network applications without compromising speed.</p>
            </li>
          </ul>
        </body></html>
        "#;

        let engine = MojeekEngine::new();
        let results = engine.parse_html(html, 10).expect("should parse");
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].title, "Tokio - An asynchronous Rust runtime");
        assert_eq!(results[0].url, "https://tokio.rs/");
        assert!(results[0].snippet.contains("reliable network applications"));
    }
}
