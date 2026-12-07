use crate::engine::{accept_language, resolve_url, EngineError, SearchContext, SearchEngine};
use crate::models::{EngineStage, SearchResult};
use async_trait::async_trait;
use scraper::{Html, Selector};
use std::time::Duration;
use url::Url;

/// DuckDuckGo: the HTML endpoint, with the lighter "lite" endpoint as a hedge when it is slow.
pub struct DuckDuckGoEngine {
    search_url: String,
}

impl DuckDuckGoEngine {
    pub fn new() -> Self {
        Self {
            search_url: "https://html.duckduckgo.com/html/".to_string(),
        }
    }

    /// Parses DuckDuckGo HTML search results and unwraps `/l/?uddg=...` redirect links.
    pub fn parse_html(
        &self,
        html: &str,
        max_results: usize,
    ) -> Result<Vec<SearchResult>, EngineError> {
        let document = Html::parse_document(html);

        let result_sel = Selector::parse("div.result, div.web-result")
            .map_err(|e| EngineError::Parse(format!("selector error: {e}")))?;
        let link_sel = Selector::parse("a.result__a")
            .map_err(|e| EngineError::Parse(format!("selector error: {e}")))?;
        let snippet_sel = Selector::parse("a.result__snippet, div.result__snippet")
            .map_err(|e| EngineError::Parse(format!("selector error: {e}")))?;

        let mut results = Vec::new();
        let mut seen = std::collections::HashSet::new();

        for card in document.select(&result_sel) {
            if results.len() >= max_results {
                break;
            }

            let Some(anchor) = card.select(&link_sel).next() else {
                continue;
            };
            let Some(raw_href) = anchor.value().attr("href") else {
                continue;
            };
            let Some(url) = unwrap_ddg_url(raw_href, self.base_url()) else {
                continue;
            };
            if url.contains("duckduckgo.com/y.js") || !seen.insert(url.clone()) {
                continue;
            }

            let title = anchor.text().collect::<Vec<_>>().join(" ");
            if title.trim().is_empty() {
                continue;
            }

            let snippet = card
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

impl Default for DuckDuckGoEngine {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl SearchEngine for DuckDuckGoEngine {
    fn name(&self) -> &'static str {
        "duckduckgo"
    }

    fn display_name(&self) -> &'static str {
        "DuckDuckGo"
    }

    fn stage(&self) -> EngineStage {
        EngineStage::Fast
    }

    fn base_url(&self) -> &'static str {
        "https://html.duckduckgo.com"
    }

    fn weight(&self) -> f64 {
        1.45
    }

    async fn search(
        &self,
        ctx: &SearchContext,
        query: &str,
        max_results: usize,
    ) -> Result<Vec<SearchResult>, EngineError> {
        let html = self.fetch_html(ctx, query, max_results);
        tokio::pin!(html);

        // Normal case: the HTML endpoint answers quickly. If it is slow or fails, try lite as well.
        let first = tokio::time::timeout(Duration::from_millis(2_500), &mut html).await;
        match first {
            Ok(Ok(results)) => Ok(results),
            // A challenge applies to our address, so asking the other endpoint would not help.
            Ok(Err(EngineError::Captcha)) => Err(EngineError::Captcha),
            Ok(Err(_)) => self.fetch_lite(ctx, query, max_results).await,
            Err(_) => {
                let lite = self.fetch_lite(ctx, query, max_results);
                tokio::pin!(lite);
                tokio::select! {
                    r = &mut html => match r {
                        Ok(results) => Ok(results),
                        Err(_) => lite.await,
                    },
                    r = &mut lite => match r {
                        Ok(results) => Ok(results),
                        Err(_) => html.await,
                    },
                }
            }
        }
    }
}

impl DuckDuckGoEngine {
    async fn fetch_html(
        &self,
        ctx: &SearchContext,
        query: &str,
        max_results: usize,
    ) -> Result<Vec<SearchResult>, EngineError> {
        let req = ctx
            .direct_client
            .post(&self.search_url)
            .form(&[("q", query), ("b", ""), ("kl", "wt-wt")])
            .header(reqwest::header::ORIGIN, "https://html.duckduckgo.com")
            .header(reqwest::header::REFERER, "https://html.duckduckgo.com/");
        let body = fetch_body(req, query).await?;
        self.parse_html(&body, max_results)
    }

    async fn fetch_lite(
        &self,
        ctx: &SearchContext,
        query: &str,
        max_results: usize,
    ) -> Result<Vec<SearchResult>, EngineError> {
        let req = ctx
            .direct_client
            .post("https://lite.duckduckgo.com/lite/")
            .form(&[("q", query), ("kl", "wt-wt")])
            .header(reqwest::header::ORIGIN, "https://lite.duckduckgo.com")
            .header(reqwest::header::REFERER, "https://lite.duckduckgo.com/");
        let body = fetch_body(req, query).await?;
        self.parse_lite(&body, max_results)
    }

    /// Parses the table-based "lite" page.
    pub fn parse_lite(&self, html: &str, max: usize) -> Result<Vec<SearchResult>, EngineError> {
        let doc = Html::parse_document(html);
        let sel = Selector::parse("a.result-link, td.result-snippet")
            .map_err(|e| EngineError::Parse(e.to_string()))?;
        let mut out: Vec<SearchResult> = Vec::new();
        let mut skip = false;
        for el in doc.select(&sel) {
            let text = el.text().collect::<Vec<_>>().join(" ");
            if el.value().name() == "td" {
                if let (false, Some(last)) = (skip, out.last_mut()) {
                    last.snippet = crate::models::collapse_whitespace(&text);
                }
                continue;
            }
            let url = el
                .value()
                .attr("href")
                .and_then(|h| unwrap_ddg_url(h, self.base_url()))
                .filter(|u| !u.contains("duckduckgo.com/"));
            skip = url.is_none() || out.len() >= max;
            if let (false, Some(url)) = (skip, url) {
                let idx = out.len();
                out.push(SearchResult::new(
                    text, url, "", self.name(), self.stage(), idx, self.weight(),
                ));
            }
        }
        Ok(out)
    }
}

async fn fetch_body(req: reqwest::RequestBuilder, query: &str) -> Result<String, EngineError> {
    let resp = req
        .header(
            reqwest::header::ACCEPT,
            "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
        )
        .header(reqwest::header::ACCEPT_LANGUAGE, accept_language(query))
        .send()
        .await?;
    let status = resp.status().as_u16();
    let body = resp.text().await?;
    // DuckDuckGo serves its "select all the ducks" challenge with HTTP 202.
    if status == 202 || body.contains("anomaly-modal") {
        return Err(EngineError::Captcha);
    }
    match status {
        200 => Ok(body),
        403 | 429 => Err(EngineError::RateLimited),
        code => Err(EngineError::HttpStatus(code)),
    }
}

/// Extracts the real destination URL from DuckDuckGo's `//duckduckgo.com/l/?uddg=<encoded>` wrapper.
fn unwrap_ddg_url(raw_href: &str, base: &str) -> Option<String> {
    let resolved = resolve_url(raw_href, base)?;
    let parsed = Url::parse(&resolved).ok()?;
    if parsed
        .host_str()
        .unwrap_or_default()
        .contains("duckduckgo.com")
        && parsed.path() == "/l/"
    {
        for (k, v) in parsed.query_pairs() {
            if k == "uddg" && (v.starts_with("http://") || v.starts_with("https://")) {
                return Some(v.into_owned());
            }
        }
    }
    Some(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_duckduckgo_html_and_unwraps_uddg_redirects() {
        let html = r#"
        <html><body>
          <div class="result results_links web-result">
            <h2 class="result__title">
              <a class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fwww.rust-lang.org%2F&amp;rut=abc">Rust Programming Language</a>
            </h2>
            <a class="result__snippet">A language empowering everyone to build reliable and efficient software.</a>
          </div>
          <div class="result web-result">
            <a class="result__a" href="https://doc.rust-lang.org/book/">The Rust Programming Language Book</a>
            <div class="result__snippet">Official Rust book.</div>
          </div>
        </body></html>
        "#;

        let engine = DuckDuckGoEngine::new();
        let results = engine.parse_html(html, 10).expect("should parse");
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].url, "https://www.rust-lang.org/");
        assert_eq!(results[0].title, "Rust Programming Language");
        assert_eq!(results[0].stage, EngineStage::Fast);
        assert_eq!(results[1].url, "https://doc.rust-lang.org/book/");
    }

    #[test]
    fn parses_lite_page_and_skips_ads() {
        let html = r#"<table>
          <tr><td><a class="result-link" href="https://duckduckgo.com/y.js?ad=1">Ad</a></td></tr>
          <tr><td class="result-snippet">Buy now</td></tr>
          <tr><td><a class="result-link" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Ftokio.rs%2F">Tokio</a></td></tr>
          <tr><td class="result-snippet">An async <b>runtime</b></td></tr></table>"#;
        let r = DuckDuckGoEngine::new().parse_lite(html, 10).unwrap();
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].url, "https://tokio.rs/");
        assert_eq!(r[0].snippet, "An async runtime");
    }
}
