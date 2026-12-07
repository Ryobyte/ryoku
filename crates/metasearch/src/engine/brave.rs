use crate::engine::{accept_language, resolve_url, EngineError, SearchContext, SearchEngine};
use crate::models::{EngineStage, SearchResult};
use async_trait::async_trait;
use scraper::{Html, Selector};
use url::Url;

/// Stage 1 Fast Direct Engine: Brave Search HTML scraper with automatic Tor fallback on rate-limit.
pub struct BraveEngine {
    search_url: String,
}

impl BraveEngine {
    pub fn new() -> Self {
        Self {
            search_url: "https://search.brave.com/search".to_string(),
        }
    }

    /// Parses live Brave Search HTML (`data-type="web"` cards, supporting both direct `https://` links
    /// and Brave's `/go/v1/...` links with canonical `<cite class="snippet-url">` extraction).
    pub fn parse_html(
        &self,
        html: &str,
        max_results: usize,
    ) -> Result<Vec<SearchResult>, EngineError> {
        let document = Html::parse_document(html);

        let card_sel = Selector::parse("#results div.snippet[data-type='web'], div[data-type='web']")
            .map_err(|e| EngineError::Parse(format!("selector error: {e}")))?;
        let primary_link_sel =
            Selector::parse("a.l1[href], a.heading-serpresult[href], .result-content a[href], a[href]")
                .map_err(|e| EngineError::Parse(format!("selector error: {e}")))?;
        let cite_sel = Selector::parse("cite.snippet-url, .url-wrapper cite")
            .map_err(|e| EngineError::Parse(format!("selector error: {e}")))?;
        let title_sel =
            Selector::parse(".search-snippet-title, .title, .snippet-title, span.title")
                .map_err(|e| EngineError::Parse(format!("selector error: {e}")))?;
        let desc_sel = Selector::parse(
            ".generic-snippet .content, .snippet-description, .snippet-content, p.description, .content",
        )
        .map_err(|e| EngineError::Parse(format!("selector error: {e}")))?;

        let mut results = Vec::new();
        let mut seen_urls = std::collections::HashSet::new();

        for card in document.select(&card_sel) {
            if results.len() >= max_results {
                break;
            }

            let mut chosen_href = None;
            let mut fallback_link_text = String::new();

            for anchor in card.select(&primary_link_sel) {
                if let Some(href) = anchor.value().attr("href") {
                    if let Some(abs) = resolve_url(href, self.base_url()) {
                        let is_brave_go = abs.starts_with("https://search.brave.com/go/");
                        let is_external = !abs.starts_with("https://search.brave.com")
                            && !abs.starts_with("https://brave.com/search");
                        if is_external || is_brave_go {
                            chosen_href = Some(abs);
                            fallback_link_text = anchor.text().collect::<Vec<_>>().join(" ");
                            break;
                        }
                    }
                }
            }

            let Some(raw_url) = chosen_href else {
                continue;
            };

            // When Brave wraps outbound links in `/go/v1/...`, reconstruct the clean direct URL
            // from `<cite class="snippet-url">` when available and unambiguous (no ellipsis).
            let cite_text = card
                .select(&cite_sel)
                .next()
                .map(|el| el.text().collect::<Vec<_>>().join(""))
                .unwrap_or_default();

            let url = if raw_url.starts_with("https://search.brave.com/go/") {
                reconstruct_url_from_cite(&cite_text).unwrap_or(raw_url)
            } else {
                raw_url
            };

            if !seen_urls.insert(url.clone()) {
                continue;
            }

            let title = card
                .select(&title_sel)
                .next()
                .map(|el| {
                    el.value()
                        .attr("title")
                        .filter(|t| !t.trim().is_empty())
                        .map(|t| t.to_string())
                        .unwrap_or_else(|| el.text().collect::<Vec<_>>().join(" "))
                })
                .filter(|t| !t.trim().is_empty())
                .unwrap_or(fallback_link_text);

            if title.trim().is_empty() {
                continue;
            }

            let snippet = card
                .select(&desc_sel)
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

/// Turns Brave's `<cite class="snippet-url">https://youtube.com › watch</cite>` into a clean URL.
fn reconstruct_url_from_cite(cite: &str) -> Option<String> {
    let cleaned = cite.trim();
    if cleaned.is_empty() || cleaned.contains("...") || cleaned.contains('…') {
        return None;
    }

    // Split breadcrumb segments separated by `›` or whitespace.
    let parts: Vec<&str> = cleaned
        .split('›')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    if parts.is_empty() {
        return None;
    }

    let mut base = parts[0].replace(' ', "");
    if !base.starts_with("http://") && !base.starts_with("https://") {
        base = format!("https://{base}");
    }

    let joined = if parts.len() == 1 {
        if base.ends_with('/') {
            base
        } else {
            format!("{base}/")
        }
    } else {
        let rest = parts[1..]
            .iter()
            .map(|p| p.trim_matches('/'))
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>()
            .join("/");
        format!("{}/{rest}", base.trim_end_matches('/'))
    };

    Url::parse(&joined).ok().map(|u| u.to_string())
}

impl Default for BraveEngine {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl SearchEngine for BraveEngine {
    fn name(&self) -> &'static str {
        "brave"
    }

    fn display_name(&self) -> &'static str {
        "Brave Search"
    }

    fn stage(&self) -> EngineStage {
        EngineStage::Fast
    }

    fn base_url(&self) -> &'static str {
        "https://search.brave.com"
    }

    fn weight(&self) -> f64 {
        1.55
    }

    async fn search(
        &self,
        ctx: &SearchContext,
        query: &str,
        max_results: usize,
    ) -> Result<Vec<SearchResult>, EngineError> {
        // Fast Direct request using OS-native TLS first (~0.9s).
        let direct = ctx
            .direct_client
            .get(&self.search_url)
            .query(&[("q", query), ("source", "web")])
            .header(
                reqwest::header::ACCEPT,
                "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
            )
            .header(reqwest::header::ACCEPT_LANGUAGE, accept_language(query))
            .send()
            .await;

        let failure = match direct {
            Ok(resp) => {
                let status = resp.status();
                if status.is_success() {
                    let body = resp.text().await?;
                    // An empty page is a valid "no results" answer, not a block.
                    return self.parse_html(&body, max_results);
                }
                match status.as_u16() {
                    403 | 429 => EngineError::RateLimited,
                    code => EngineError::HttpStatus(code),
                }
            }
            Err(err) => EngineError::Http(err),
        };

        // Automatic anti-block Tor fallback if direct was rate-limited.
        if ctx.tor_transport.is_enabled() {
            let target_url = format!(
                "{}?q={}&source=web",
                self.search_url,
                urlencoding::encode(query)
            );
            let body = ctx
                .tor_transport
                .get_text(&target_url, &ctx.user_agent, ctx.stage2_timeout)
                .await
                .map_err(EngineError::from)?;
            return self.parse_html(&body, max_results);
        }

        Err(failure)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_brave_web_snippets_and_go_v1_cite_urls() {
        let html = r#"
        <html><body>
          <div id="results">
            <div class="snippet" data-type="web">
              <a class="l1" href="/go/v1/AWrxILQnbGP2axa0YAGLgw">
                <div class="url-wrapper"><cite class="snippet-url">https://youtube.com</cite></div>
                <div class="title search-snippet-title" title="YouTube">YouTube</div>
              </a>
              <div class="generic-snippet"><div class="content">Enjoy the videos and music you love.</div></div>
            </div>
            <div class="snippet" data-type="web">
              <a href="https://docs.rs/">
                <div class="title">Docs.rs</div>
              </a>
              <div class="snippet-description">Documentation for Rust crates.</div>
            </div>
          </div>
        </body></html>
        "#;

        let engine = BraveEngine::new();
        let results = engine.parse_html(html, 10).expect("should parse");
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].title, "YouTube");
        assert_eq!(results[0].url, "https://youtube.com/");
        assert!(results[0].snippet.contains("videos and music"));
        assert_eq!(results[1].url, "https://docs.rs/");
    }
}
