use crate::engine::{accept_language, resolve_url, strip_tags, EngineError, SearchContext, SearchEngine};
use crate::models::{EngineStage, SearchResult};
use async_trait::async_trait;
use scraper::{Html, Selector};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Startpage web search over a direct connection (Tor exits only ever get a CAPTCHA there).
pub struct StartpageEngine {
    search_url: String,
    /// Short-lived form code from the home page, required by the search form.
    form_code: Mutex<Option<(String, Instant)>>,
}

impl StartpageEngine {
    pub fn new() -> Self {
        Self {
            search_url: "https://www.startpage.com/sp/search".to_string(),
            form_code: Mutex::new(None),
        }
    }

    /// Parses Startpage HTML result cards into normalized `SearchResult`s.
    pub fn parse_html(
        &self,
        html: &str,
        max_results: usize,
    ) -> Result<Vec<SearchResult>, EngineError> {
        if let Some(found) = self.parse_embedded_json(html, max_results) {
            return Ok(found);
        }
        let document = Html::parse_document(html);

        let card_sel = Selector::parse("div.w-gl__result, section.w-gl__result, div.result")
            .map_err(|e| EngineError::Parse(format!("selector error: {e}")))?;
        let link_sel = Selector::parse("a.w-gl__result-title, a.result-link, h2 a[href]")
            .map_err(|e| EngineError::Parse(format!("selector error: {e}")))?;
        let snippet_sel = Selector::parse("p.w-gl__description, p.description")
            .map_err(|e| EngineError::Parse(format!("selector error: {e}")))?;

        let mut results = Vec::new();
        let mut seen = std::collections::HashSet::new();

        for card in document.select(&card_sel) {
            if results.len() >= max_results {
                break;
            }

            let Some(anchor) = card.select(&link_sel).next() else {
                continue;
            };
            let Some(raw_href) = anchor.value().attr("href") else {
                continue;
            };
            let Some(url) = resolve_url(raw_href, self.base_url()) else {
                continue;
            };
            if url.contains("startpage.com") || !seen.insert(url.clone()) {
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

impl Default for StartpageEngine {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl SearchEngine for StartpageEngine {
    fn name(&self) -> &'static str {
        "startpage"
    }

    fn display_name(&self) -> &'static str {
        "Startpage"
    }

    fn stage(&self) -> EngineStage {
        EngineStage::Fast
    }

    fn base_url(&self) -> &'static str {
        "https://www.startpage.com"
    }

    fn weight(&self) -> f64 {
        1.25
    }

    async fn search(
        &self,
        ctx: &SearchContext,
        query: &str,
        max_results: usize,
    ) -> Result<Vec<SearchResult>, EngineError> {
        let code = self.form_code(ctx).await?;
        let resp = ctx
            .direct_client
            .post(&self.search_url)
            .form(&[
                ("query", query),
                ("cat", "web"),
                ("t", "device"),
                ("sc", code.as_str()),
            ])
            .header(reqwest::header::ACCEPT, "text/html,application/xhtml+xml")
            .header(reqwest::header::ACCEPT_LANGUAGE, accept_language(query))
            .header(reqwest::header::ORIGIN, self.base_url())
            .header(reqwest::header::REFERER, "https://www.startpage.com/")
            .send()
            .await?;
        if resp.url().path().starts_with("/sp/captcha") {
            return Err(self.challenged());
        }
        match resp.status().as_u16() {
            200..=299 => {}
            403 | 429 => return Err(EngineError::RateLimited),
            code => return Err(EngineError::HttpStatus(code)),
        }
        let body = resp.text().await?;

        // Normal result pages also mention "captcha" in their scripts, so only an otherwise
        // empty page counts as a challenge.
        let results = self.parse_html(&body, max_results)?;
        if results.is_empty() && body.to_ascii_lowercase().contains("captcha") {
            return Err(self.challenged());
        }
        Ok(results)
    }
}

impl StartpageEngine {
    fn challenged(&self) -> EngineError {
        if let Ok(mut slot) = self.form_code.lock() {
            *slot = None;
        }
        EngineError::Captcha
    }

    async fn form_code(&self, ctx: &SearchContext) -> Result<String, EngineError> {
        if let Ok(slot) = self.form_code.lock() {
            if let Some((code, at)) = slot.as_ref() {
                if at.elapsed() < Duration::from_secs(45 * 60) {
                    return Ok(code.clone());
                }
            }
        }
        let resp = ctx
            .direct_client
            .get("https://www.startpage.com/")
            .header(reqwest::header::ACCEPT, "text/html,application/xhtml+xml")
            .header(reqwest::header::ACCEPT_LANGUAGE, "en-US,en;q=0.9")
            .send()
            .await?;
        if resp.url().path().starts_with("/sp/captcha") {
            return Err(EngineError::Captcha);
        }
        let code = parse_form_code(&resp.text().await?).unwrap_or_default();
        if !code.is_empty() {
            if let Ok(mut slot) = self.form_code.lock() {
                *slot = Some((code.clone(), Instant::now()));
            }
        }
        Ok(code)
    }

    /// Current Startpage pages carry their results as JSON inside a React bootstrap script.
    fn parse_embedded_json(&self, html: &str, max: usize) -> Option<Vec<SearchResult>> {
        let marker = "React.createElement(UIStartpage.AppSerpWeb,";
        let start = html.find(marker)? + marker.len();
        let json: serde_json::Value = serde_json::Deserializer::from_str(&html[start..])
            .into_iter()
            .next()?
            .ok()?;
        let blocks = json.pointer("/render/presenter/regions/mainline")?.as_array()?;
        let items = blocks
            .iter()
            .filter(|b| {
                b["display_type"]
                    .as_str()
                    .is_some_and(|t| t.starts_with("web-"))
            })
            .filter_map(|b| b["results"].as_array())
            .flatten();
        let mut out = Vec::new();
        for item in items {
            let (Some(url), Some(title)) = (item["clickUrl"].as_str(), item["title"].as_str())
            else {
                continue;
            };
            if out.len() >= max || !url.starts_with("http") {
                continue;
            }
            let idx = out.len();
            out.push(SearchResult::new(
                strip_tags(title),
                url,
                strip_tags(item["description"].as_str().unwrap_or_default()),
                self.name(),
                self.stage(),
                idx,
                self.weight(),
            ));
        }
        Some(out)
    }
}

fn parse_form_code(html: &str) -> Option<String> {
    let sel = Selector::parse("form input[name='sc']").ok()?;
    Html::parse_document(html)
        .select(&sel)
        .next()?
        .value()
        .attr("value")
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_startpage_web_results() {
        let html = r#"
        <html><body>
          <div class="w-gl__result">
            <a class="w-gl__result-title" href="https://tokio.rs/">
              <h3>Tokio - An asynchronous Rust runtime</h3>
            </a>
            <p class="w-gl__description">Tokio is an event-driven, non-blocking I/O platform for writing asynchronous applications.</p>
          </div>
        </body></html>
        "#;

        let engine = StartpageEngine::new();
        let results = engine.parse_html(html, 10).expect("should parse");
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].url, "https://tokio.rs/");
        assert_eq!(results[0].title, "Tokio - An asynchronous Rust runtime");
        assert_eq!(results[0].stage, EngineStage::Fast);
    }

    #[test]
    fn parses_embedded_json_results() {
        let html = r#"<script>React.createElement(UIStartpage.AppSerpWeb, {"render":{"presenter":{"regions":{"mainline":[
            {"display_type":"ads","results":[{"clickUrl":"https://ad.test","title":"Ad"}]},
            {"display_type":"web-google","results":[{"clickUrl":"https://tokio.rs/","title":"<b>Tokio</b> runtime","description":"Async &amp; fast"}]}
        ]}}}}), document.x); var captcha = 1;</script>"#;
        let r = StartpageEngine::new().parse_html(html, 10).unwrap();
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].title, "Tokio runtime");
        assert_eq!(r[0].snippet, "Async & fast");
        assert_eq!(
            parse_form_code(r#"<form id="search"><input name="sc" value="abc"></form>"#).as_deref(),
            Some("abc")
        );
    }
}
