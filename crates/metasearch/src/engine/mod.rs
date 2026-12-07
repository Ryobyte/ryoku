pub mod bing;
pub mod brave;
pub mod duckduckgo;
pub mod google;
pub mod health;
pub mod mojeek;
pub mod qwant;
pub mod startpage;
pub mod wikipedia;

use crate::models::{EngineMeta, EngineStage, SearchResult};
use crate::tor::{TorError, TorTransport};
use async_trait::async_trait;
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;

/// Shared execution context passed into every Stage 1 (Direct) and Stage 2 (Tor) engine adapter.
#[derive(Clone)]
pub struct SearchContext {
    pub direct_client: reqwest::Client,
    pub tor_transport: TorTransport,
    pub user_agent: String,
    pub stage2_timeout: Duration,
}

/// Errors that can occur when querying an upstream search engine.
#[derive(Debug, Error)]
pub enum EngineError {
    #[error("HTTP request failed: {0}")]
    Http(#[from] reqwest::Error),

    #[error("Upstream returned HTTP status {0}")]
    HttpStatus(u16),

    #[error("Rate limited or blocked by upstream engine")]
    RateLimited,

    #[error("Failed to parse engine response: {0}")]
    Parse(String),

    #[error("Engine asked for a CAPTCHA")]
    Captcha,

    #[error("Engine request timed out")]
    Timeout,

    #[error("Tor transport standing by: {0}")]
    Standby(String),

    #[error("Tor transport error: {0}")]
    Tor(String),
}

impl EngineError {
    /// Two-or-three-word reason shown next to the engine name.
    pub fn short_reason(&self) -> &'static str {
        match self {
            EngineError::Captcha => "CAPTCHA",
            EngineError::RateLimited | EngineError::HttpStatus(403 | 429) => "blocked",
            EngineError::Timeout => "timeout",
            EngineError::Http(e) if e.is_timeout() => "timeout",
            EngineError::Http(_) => "connection error",
            EngineError::HttpStatus(_) => "server error",
            EngineError::Parse(_) => "unreadable reply",
            EngineError::Standby(_) | EngineError::Tor(_) => "Tor unavailable",
        }
    }
}

impl From<TorError> for EngineError {
    fn from(err: TorError) -> Self {
        match err {
            TorError::Timeout => EngineError::Timeout,
            TorError::RateLimited(_) => EngineError::RateLimited,
            TorError::HttpStatus(code) => EngineError::HttpStatus(code),
            TorError::NotReady | TorError::Disabled => EngineError::Standby(err.to_string()),
            other => EngineError::Tor(other.to_string()),
        }
    }
}

/// Pluggable trait implemented by every Stage 1 (Fast) and Stage 2 (Tor) search engine adapter.
#[async_trait]
pub trait SearchEngine: Send + Sync {
    /// Stable lowercase identifier (e.g., `"wikipedia"`, `"brave"`, `"duckduckgo"`).
    fn name(&self) -> &'static str;

    /// Human-friendly display name shown in the UI.
    fn display_name(&self) -> &'static str;

    /// Pipeline stage this engine belongs to.
    fn stage(&self) -> EngineStage;

    /// Canonical homepage URL of the engine.
    fn base_url(&self) -> &'static str;

    /// Base ranking weight for results originating from this engine.
    fn weight(&self) -> f64 {
        1.0
    }

    /// Executes an asynchronous search query and returns normalized results.
    async fn search(
        &self,
        ctx: &SearchContext,
        query: &str,
        max_results: usize,
    ) -> Result<Vec<SearchResult>, EngineError>;

    /// Builds serializable metadata for UI telemetry.
    fn meta(&self) -> EngineMeta {
        EngineMeta {
            name: self.name().to_string(),
            display_name: self.display_name().to_string(),
            stage: self.stage(),
            base_url: self.base_url().to_string(),
        }
    }
}

/// Registry holding all configured Stage 1 (Fast) and Stage 2 (Tor) search engine adapters.
#[derive(Clone, Default)]
pub struct EngineRegistry {
    engines: Vec<Arc<dyn SearchEngine>>,
}

impl EngineRegistry {
    pub fn new() -> Self {
        Self {
            engines: Vec::new(),
        }
    }

    /// Creates a registry preloaded with enabled Stage 1 (Fast Direct) and Stage 2 (Tor) engines.
    pub fn with_defaults(
        enabled_stage1: &[String],
        enabled_stage2: &[String],
        tor_enabled: bool,
        google_store: google::GoogleApiStore,
    ) -> Self {
        let all_stage1: Vec<Arc<dyn SearchEngine>> = vec![
            Arc::new(google::GoogleCustomSearchEngine::new(google_store)),
            Arc::new(bing::BingEngine::new()),
            Arc::new(brave::BraveEngine::new()),
            Arc::new(duckduckgo::DuckDuckGoEngine::new()),
            Arc::new(wikipedia::WikipediaEngine::new()),
            Arc::new(mojeek::MojeekEngine::new()),
            Arc::new(startpage::StartpageEngine::new()),
            Arc::new(qwant::QwantLiteEngine::new()),
        ];

        let engines: Vec<Arc<dyn SearchEngine>> = if enabled_stage1.is_empty() {
            all_stage1
        } else {
            all_stage1
                .into_iter()
                .filter(|eng| enabled_stage1.iter().any(|name| name == eng.name()))
                .collect()
        };

        // Third-party engines can still register for the Tor stage; none ship by default, because
        // search engines answer Tor exits with a CAPTCHA.
        if tor_enabled && !enabled_stage2.is_empty() {
            tracing::debug!(?enabled_stage2, "No built-in Tor-stage engines");
        }

        Self { engines }
    }

    /// Registers an additional search engine adapter.
    pub fn register(&mut self, engine: Arc<dyn SearchEngine>) {
        self.engines.push(engine);
    }

    /// Returns all registered engines for a given pipeline stage.
    pub fn engines_for_stage(&self, stage: EngineStage) -> Vec<Arc<dyn SearchEngine>> {
        self.engines
            .iter()
            .filter(|e| e.stage() == stage)
            .cloned()
            .collect()
    }

    pub fn all(&self) -> &[Arc<dyn SearchEngine>] {
        &self.engines
    }

    /// Returns metadata for all registered engines.
    pub fn all_meta(&self) -> Vec<EngineMeta> {
        self.engines.iter().map(|e| e.meta()).collect()
    }

    pub fn len(&self) -> usize {
        self.engines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.engines.is_empty()
    }
}

/// Helper to normalize relative or protocol-relative URLs against a base URL.
pub(crate) fn resolve_url(raw: &str, base: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with("javascript:") || trimmed.starts_with('#') {
        return None;
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        return Some(trimmed.to_string());
    }
    if trimmed.starts_with("//") {
        return Some(format!("https:{trimmed}"));
    }
    url::Url::parse(base)
        .ok()
        .and_then(|b| b.join(trimmed).ok())
        .map(|u| u.to_string())
}

/// `Accept-Language` that matches the script of the query.
pub(crate) fn accept_language(query: &str) -> &'static str {
    if query.chars().any(|c| ('\u{0600}'..='\u{06FF}').contains(&c)) {
        "ar,en-US;q=0.8,en;q=0.6"
    } else {
        "en-US,en;q=0.9"
    }
}

/// Extracts plain text from an HTML fragment.
pub(crate) fn strip_tags(fragment: &str) -> String {
    scraper::Html::parse_fragment(fragment)
        .root_element()
        .text()
        .collect()
}
