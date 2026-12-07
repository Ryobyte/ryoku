use crate::engine::{EngineError, SearchContext, SearchEngine};
use crate::models::{EngineStage, SearchResult};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

/// Local credentials for Google's official Custom Search JSON API (`customsearch/v1`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GoogleApiCredentials {
    pub api_key: String,
    pub cse_cx: String,
}

impl GoogleApiCredentials {
    pub fn is_configured(&self) -> bool {
        !self.api_key.trim().is_empty() && !self.cse_cx.trim().is_empty()
    }
}

/// Thread-safe store for Google Custom Search API credentials (env vars or local JSON file).
#[derive(Clone)]
pub struct GoogleApiStore {
    creds: Arc<RwLock<GoogleApiCredentials>>,
    config_path: Option<PathBuf>,
}

impl GoogleApiStore {
    /// Loads credentials from `GOOGLE_API_KEY` / `GOOGLE_CSE_CX` env vars or a local JSON file.
    pub fn load(config_path: Option<PathBuf>) -> Self {
        let resolved_path = config_path.or_else(default_google_config_path);

        let mut creds = resolved_path
            .as_deref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|txt| serde_json::from_str::<GoogleApiCredentials>(&txt).ok())
            .unwrap_or_default();

        if let Ok(key) = std::env::var("GOOGLE_API_KEY") {
            if !key.trim().is_empty() {
                creds.api_key = key.trim().to_string();
            }
        }
        if let Ok(cx) = std::env::var("GOOGLE_CSE_CX") {
            if !cx.trim().is_empty() {
                creds.cse_cx = cx.trim().to_string();
            }
        }

        Self {
            creds: Arc::new(RwLock::new(creds)),
            config_path: resolved_path,
        }
    }

    pub fn in_memory(creds: GoogleApiCredentials) -> Self {
        Self {
            creds: Arc::new(RwLock::new(creds)),
            config_path: None,
        }
    }

    pub fn get(&self) -> GoogleApiCredentials {
        self.creds.read().expect("google creds lock").clone()
    }

    pub fn is_configured(&self) -> bool {
        self.creds.read().expect("google creds lock").is_configured()
    }

    pub fn save(&self, new_creds: GoogleApiCredentials) -> std::io::Result<()> {
        let cleaned = GoogleApiCredentials {
            api_key: new_creds.api_key.trim().to_string(),
            cse_cx: new_creds.cse_cx.trim().to_string(),
        };
        if let Some(ref path) = self.config_path {
            save_json(path, &cleaned)?;
        }
        *self.creds.write().expect("google creds lock") = cleaned;
        Ok(())
    }
}

fn save_json(path: &Path, creds: &GoogleApiCredentials) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(creds)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
    std::fs::write(path, json)
}

fn default_google_config_path() -> Option<PathBuf> {
    directories::ProjectDirs::from("io", "novarust", "browser")
        .map(|d| d.config_dir().join("google_api.json"))
}

/// Stage 1 Fast Direct Engine backed by Google's official Custom Search JSON API.
pub struct GoogleCustomSearchEngine {
    store: GoogleApiStore,
    endpoint: String,
}

impl GoogleCustomSearchEngine {
    pub fn new(store: GoogleApiStore) -> Self {
        Self {
            store,
            endpoint: "https://www.googleapis.com/customsearch/v1".to_string(),
        }
    }

    /// Parses Google Custom Search JSON API response items into normalized `SearchResult`s.
    pub fn parse_response(
        &self,
        body: &str,
        max_results: usize,
    ) -> Result<Vec<SearchResult>, EngineError> {
        let parsed: GoogleCseResponse =
            serde_json::from_str(body).map_err(|e| EngineError::Parse(e.to_string()))?;

        let results = parsed
            .items
            .into_iter()
            .take(max_results)
            .enumerate()
            .map(|(idx, item)| {
                SearchResult::new(
                    item.title,
                    item.link,
                    item.snippet.unwrap_or_default(),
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

#[async_trait]
impl SearchEngine for GoogleCustomSearchEngine {
    fn name(&self) -> &'static str {
        "google"
    }

    fn display_name(&self) -> &'static str {
        "Google"
    }

    fn stage(&self) -> EngineStage {
        EngineStage::Fast
    }

    fn base_url(&self) -> &'static str {
        "https://www.google.com"
    }

    fn weight(&self) -> f64 {
        1.85
    }

    async fn search(
        &self,
        ctx: &SearchContext,
        query: &str,
        max_results: usize,
    ) -> Result<Vec<SearchResult>, EngineError> {
        let creds = self.store.get();
        if !creds.is_configured() {
            return Err(EngineError::Standby(
                "Add free Google API Key + CX in Settings to stream Google results".to_string(),
            ));
        }

        let num = max_results.clamp(1, 10).to_string();
        let response = ctx
            .direct_client
            .get(&self.endpoint)
            .query(&[
                ("key", creds.api_key.as_str()),
                ("cx", creds.cse_cx.as_str()),
                ("q", query),
                ("num", num.as_str()),
            ])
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
        self.parse_response(&body, max_results)
    }
}

#[derive(Debug, Deserialize)]
struct GoogleCseResponse {
    #[serde(default)]
    items: Vec<GoogleCseItem>,
}

#[derive(Debug, Deserialize)]
struct GoogleCseItem {
    title: String,
    link: String,
    snippet: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_google_custom_search_json() {
        let json = r#"{
            "items": [
                {
                    "title": "YouTube",
                    "link": "https://www.youtube.com/",
                    "snippet": "Enjoy the videos and music you love."
                },
                {
                    "title": "Google",
                    "link": "https://www.google.com/",
                    "snippet": "Search the world's information."
                }
            ]
        }"#;

        let engine = GoogleCustomSearchEngine::new(GoogleApiStore::in_memory(
            GoogleApiCredentials::default(),
        ));
        let results = engine.parse_response(json, 10).unwrap();
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].url, "https://www.youtube.com/");
        assert_eq!(results[0].engine, "google");
    }
}
