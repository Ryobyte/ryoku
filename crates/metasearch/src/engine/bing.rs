use crate::engine::{resolve_url, EngineError, SearchContext, SearchEngine};
use crate::models::{EngineStage, SearchResult};
use async_trait::async_trait;
use base64::Engine as _;
use scraper::{Html, Selector};
use url::Url;

/// Stage 1 Fast Direct Engine: Bing Web Search HTML scraper (English + Arabic + international).
pub struct BingEngine {
    search_url: String,
}

impl BingEngine {
    pub fn new() -> Self {
        Self {
            search_url: "https://www.bing.com/search".to_string(),
        }
    }

    /// Parses Bing `<li class="b_algo">` web results and decodes `bing.com/ck/a?...&u=a1<b64>` links.
    pub fn parse_html(
        &self,
        html: &str,
        max_results: usize,
    ) -> Result<Vec<SearchResult>, EngineError> {
        let document = Html::parse_document(html);

        let item_sel = Selector::parse("li.b_algo")
            .map_err(|e| EngineError::Parse(format!("selector error: {e}")))?;
        let link_sel = Selector::parse("h2 a[href], .b_title a[href]")
            .map_err(|e| EngineError::Parse(format!("selector error: {e}")))?;
        let snippet_sel = Selector::parse(".b_caption p, p.b_lineclamp2, p.b_lineclamp3, p.b_lineclamp4, .b_algoSlug")
            .map_err(|e| EngineError::Parse(format!("selector error: {e}")))?;

        let mut results = Vec::new();
        let mut seen = std::collections::HashSet::new();

        for item in document.select(&item_sel) {
            if results.len() >= max_results {
                break;
            }

            let Some(anchor) = item.select(&link_sel).next() else {
                continue;
            };
            let Some(raw_href) = anchor.value().attr("href") else {
                continue;
            };
            let Some(url) = unwrap_bing_url(raw_href, self.base_url()) else {
                continue;
            };
            if url.contains("bing.com/aclick") || !seen.insert(url.clone()) {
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

impl Default for BingEngine {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl SearchEngine for BingEngine {
    fn name(&self) -> &'static str {
        "bing"
    }

    fn display_name(&self) -> &'static str {
        "Bing Web"
    }

    fn stage(&self) -> EngineStage {
        EngineStage::Fast
    }

    fn base_url(&self) -> &'static str {
        "https://www.bing.com"
    }

    fn weight(&self) -> f64 {
        1.65
    }

    async fn search(
        &self,
        ctx: &SearchContext,
        query: &str,
        max_results: usize,
    ) -> Result<Vec<SearchResult>, EngineError> {
        let accept_lang = if contains_arabic(query) {
            "ar,en-US;q=0.9,en;q=0.8"
        } else {
            "en-US,en;q=0.9"
        };

        let response = ctx
            .direct_client
            .get(&self.search_url)
            .query(&[("q", query), ("count", "12")])
            .header(
                reqwest::header::ACCEPT,
                "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
            )
            .header(reqwest::header::ACCEPT_LANGUAGE, accept_lang)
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

/// Decodes Bing's `https://www.bing.com/ck/a?...&u=a1<base64url>` redirect URLs to clean target URLs.
pub fn unwrap_bing_url(raw_href: &str, base: &str) -> Option<String> {
    let resolved = resolve_url(raw_href, base)?;
    let parsed = Url::parse(&resolved).ok()?;

    if parsed.host_str().unwrap_or_default().contains("bing.com") && parsed.path().starts_with("/ck/") {
        for (k, v) in parsed.query_pairs() {
            if k == "u" {
                let encoded = v.strip_prefix("a1").unwrap_or(&v);
                if let Ok(decoded_bytes) =
                    base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(encoded)
                {
                    if let Ok(target) = String::from_utf8(decoded_bytes) {
                        if target.starts_with("http://") || target.starts_with("https://") {
                            return Some(target);
                        }
                    }
                }
            }
        }
    }

    Some(resolved)
}

fn contains_arabic(s: &str) -> bool {
    s.chars().any(|c| ('\u{0600}'..='\u{06FF}').contains(&c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_bing_base64_redirect_and_parses_algo_items() {
        let html = r#"
        <html><body>
          <ol id="b_results">
            <li class="b_algo">
              <h2><a href="https://www.bing.com/ck/a?!&amp;&amp;u=a1aHR0cHM6Ly93d3cueW91dHViZS5jb20v&amp;ntb=1"><strong>YouTube</strong></a></h2>
              <div class="b_caption"><p>Enjoy the videos and music you love.</p></div>
            </li>
            <li class="b_algo">
              <h2><a href="https://www.google.com/">Google</a></h2>
              <div class="b_caption"><p>Search the world's information.</p></div>
            </li>
          </ol>
        </body></html>
        "#;

        let engine = BingEngine::new();
        let results = engine.parse_html(html, 10).expect("should parse");
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].url, "https://www.youtube.com/");
        assert_eq!(results[0].title, "YouTube");
        assert!(results[0].snippet.contains("videos and music"));
        assert_eq!(results[1].url, "https://www.google.com/");
    }
}
