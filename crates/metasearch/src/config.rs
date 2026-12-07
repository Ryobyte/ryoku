use crate::cache::CacheConfig;
use crate::tor::TorConfig;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::Duration;

/// Runtime configuration for the embedded metasearch engine and HTTP server.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetasearchConfig {
    /// Localhost bind address (always loopback for security).
    pub bind_host: String,
    /// Name that browsers use for this server, such as `ryoku.localhost`, in place of the address.
    pub public_host: Option<String>,
    /// TCP port to bind. `0` selects an OS-assigned ephemeral port.
    pub port: u16,
    /// Maximum number of results requested per search engine.
    pub max_results_per_engine: usize,
    /// Per-engine timeout in milliseconds for Stage 1 (Fast Direct) engines.
    pub stage1_timeout_ms: u64,
    /// Strict per-engine timeout in milliseconds for Stage 2 (Tor) engines (default 3.5s).
    pub stage2_timeout_ms: u64,
    /// HTTP User-Agent string used for engine requests.
    pub user_agent: String,
    /// Names of enabled Stage 1 (Fast Direct) engines.
    pub enabled_stage1_engines: Vec<String>,
    /// Names of enabled Stage 2 (Tor-routed) engines.
    pub enabled_stage2_engines: Vec<String>,
    /// Dual-layer (L1 moka + L2 SQLite) cache configuration.
    pub cache: CacheConfig,
    /// Tor transport configuration (`arti-client` + SOCKS5 fallback).
    pub tor: TorConfig,
    /// Optional custom path for the local encrypted password vault SQLite DB.
    pub vault_db_path: Option<PathBuf>,
    /// Optional custom path for the local per-site theme store SQLite DB.
    pub themes_db_path: Option<PathBuf>,
    /// Optional custom path for browser appearance & layout settings JSON.
    pub appearance_path: Option<PathBuf>,
    /// Optional path for the history and bookmarks database (in-memory when `None`).
    pub history_db_path: Option<PathBuf>,
    /// Optional path for search preferences JSON (in-memory when `None`).
    pub search_prefs_path: Option<PathBuf>,
    /// Optional explicit session token (if `None`, a fresh 256-bit random token is generated).
    pub session_token: Option<String>,
}

impl Default for MetasearchConfig {
    fn default() -> Self {
        Self {
            bind_host: "127.0.0.1".to_string(),
            public_host: None,
            port: 0,
            max_results_per_engine: 10,
            stage1_timeout_ms: 2_600,
            stage2_timeout_ms: 2_000,
            user_agent: concat!(
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) ",
                "AppleWebKit/537.36 (KHTML, like Gecko) ",
                "Chrome/158.0.0.0 Safari/537.36"
            )
            .to_string(),
            enabled_stage1_engines: vec![
                "google".to_string(),
                "startpage".to_string(),
                "mojeek".to_string(),
                "qwant".to_string(),
                "bing".to_string(),
                "brave".to_string(),
                "duckduckgo".to_string(),
                "wikipedia".to_string(),
            ],
            enabled_stage2_engines: Vec::new(),
            cache: CacheConfig::default(),
            tor: TorConfig::default(),
            vault_db_path: None,
            themes_db_path: None,
            appearance_path: None,
            history_db_path: None,
            search_prefs_path: None,
            session_token: None,
        }
    }
}

impl MetasearchConfig {
    /// Returns the Stage 1 timeout as a [`Duration`].
    pub fn stage1_timeout(&self) -> Duration {
        Duration::from_millis(self.stage1_timeout_ms)
    }

    /// Returns the strict Stage 2 (Tor) timeout as a [`Duration`].
    pub fn stage2_timeout(&self) -> Duration {
        Duration::from_millis(self.stage2_timeout_ms)
    }
}
