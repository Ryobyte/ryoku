use crate::models::{CacheLayer, EngineStatus, SearchResult};
use moka::future::Cache;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use thiserror::Error;
use tracing::{debug, warn};

/// Configuration for the dual-layer (L1 moka + L2 SQLite) search cache.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CacheConfig {
    pub enabled: bool,
    /// Maximum entries kept in the in-memory L1 moka cache.
    pub l1_max_capacity: u64,
    /// Time-to-live in seconds for L1 memory entries.
    pub l1_ttl_secs: u64,
    /// Time-to-live in seconds for L2 persistent SQLite entries.
    pub l2_ttl_secs: u64,
    /// Path to SQLite database file (`None` resolves to OS-native cache directory).
    pub sqlite_path: Option<PathBuf>,
}

impl Default for CacheConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            l1_max_capacity: 512,
            l1_ttl_secs: 300,
            l2_ttl_secs: 3_600,
            sqlite_path: None,
        }
    }
}

#[derive(Debug, Error)]
pub enum CacheError {
    #[error("Failed to create cache directory: {0}")]
    Io(#[from] std::io::Error),

    #[error("SQLite cache error: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

/// Serialized payload stored in both L1 and L2 caches.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedSearchEntry {
    pub query: String,
    pub results: Vec<SearchResult>,
    pub engines: Vec<EngineStatus>,
    pub cached_at_epoch: i64,
    #[serde(default)]
    pub expires_at_epoch: i64,
}

/// Result returned on a cache hit.
#[derive(Debug, Clone)]
pub struct CacheLookupHit {
    pub layer: CacheLayer,
    pub entry: CachedSearchEntry,
}

/// Runtime statistics for the dual-layer cache.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CacheStats {
    pub enabled: bool,
    pub l1_entries: u64,
    pub l2_entries: u64,
    pub l1_ttl_secs: u64,
    pub l2_ttl_secs: u64,
    pub sqlite_path: String,
}

/// Dual-layer cache combining sub-millisecond L1 `moka` memory caching
/// with persistent L2 `SQLite` (`rusqlite`) storage.
#[derive(Clone)]
pub struct DualLayerCache {
    config: CacheConfig,
    l1: Cache<String, CachedSearchEntry>,
    l2: Option<Arc<Mutex<Connection>>>,
    db_path_label: String,
}

impl DualLayerCache {
    /// Opens or initializes the L1 + L2 cache according to [`CacheConfig`].
    pub fn open(config: CacheConfig) -> Result<Self, CacheError> {
        let l1 = Cache::builder()
            .max_capacity(config.l1_max_capacity)
            .time_to_live(Duration::from_secs(config.l1_ttl_secs.max(1)))
            .build();

        if !config.enabled {
            return Ok(Self {
                config,
                l1,
                l2: None,
                db_path_label: "disabled".to_string(),
            });
        }

        let db_path = match &config.sqlite_path {
            Some(path) => path.clone(),
            None => default_sqlite_cache_path(),
        };

        let db_path_label = db_path.display().to_string();
        let conn = open_sqlite_connection(&db_path)?;

        Ok(Self {
            config,
            l1,
            l2: Some(Arc::new(Mutex::new(conn))),
            db_path_label,
        })
    }

    /// Creates an in-memory L1 + in-memory SQLite L2 cache (ideal for unit tests).
    pub fn open_in_memory(l1_ttl_secs: u64, l2_ttl_secs: u64) -> Result<Self, CacheError> {
        let config = CacheConfig {
            enabled: true,
            l1_max_capacity: 256,
            l1_ttl_secs,
            l2_ttl_secs,
            sqlite_path: Some(PathBuf::from(":memory:")),
        };
        let l1 = Cache::builder()
            .max_capacity(config.l1_max_capacity)
            .time_to_live(Duration::from_secs(config.l1_ttl_secs.max(1)))
            .build();

        let conn = Connection::open_in_memory()?;
        init_schema(&conn)?;

        Ok(Self {
            config,
            l1,
            l2: Some(Arc::new(Mutex::new(conn))),
            db_path_label: ":memory:".to_string(),
        })
    }

    /// Normalizes a query string into a versioned canonical cache key.
    pub fn normalize_key(query: &str) -> String {
        let normalized = query
            .split_whitespace()
            .map(|w| w.to_lowercase())
            .collect::<Vec<_>>()
            .join(" ");
        if normalized.is_empty() {
            String::new()
        } else {
            format!("v4:{normalized}")
        }
    }

    /// Looks up a query in L1 memory first, then L2 SQLite. Promotes L2 hits into L1.
    pub async fn get(&self, query: &str) -> Option<CacheLookupHit> {
        if !self.config.enabled {
            return None;
        }

        let key = Self::normalize_key(query);
        if key.is_empty() {
            return None;
        }

        // L1: In-memory sub-millisecond check
        let fresh = self.l1.get(&key).await.filter(|e| e.expires_at_epoch > unix_epoch_secs());
        if let Some(entry) = fresh {
            debug!(query = %key, "Cache HIT (L1 moka)");
            return Some(CacheLookupHit {
                layer: CacheLayer::L1Memory,
                entry,
            });
        }

        // L2: Persistent SQLite check
        let l2 = self.l2.as_ref()?.clone();
        let key_clone = key.clone();
        let now = unix_epoch_secs();

        let l2_hit = tokio::task::spawn_blocking(move || -> Option<CachedSearchEntry> {
            let conn = l2.lock().ok()?;
            let payload: Option<String> = conn
                .query_row(
                    "SELECT payload_json FROM search_cache WHERE query_key = ?1 AND expires_at > ?2",
                    params![key_clone, now],
                    |row| row.get(0),
                )
                .optional()
                .ok()
                .flatten();

            payload.and_then(|json| serde_json::from_str::<CachedSearchEntry>(&json).ok())
        })
        .await
        .ok()
        .flatten();

        if let Some(entry) = l2_hit {
            debug!(query = %key, "Cache HIT (L2 SQLite) — promoting to L1");
            self.l1.insert(key, entry.clone()).await;
            return Some(CacheLookupHit {
                layer: CacheLayer::L2Sqlite,
                entry,
            });
        }

        None
    }

    /// Stores search results in both L1 memory and L2 persistent SQLite.
    pub async fn put(&self, query: &str, results: Vec<SearchResult>, engines: Vec<EngineStatus>) {
        self.put_for(query, results, engines, self.config.l2_ttl_secs)
            .await
    }

    /// Like [`Self::put`], with an explicit lifetime (incomplete results are kept only briefly).
    pub async fn put_for(
        &self,
        query: &str,
        results: Vec<SearchResult>,
        engines: Vec<EngineStatus>,
        ttl_secs: u64,
    ) {
        if !self.config.enabled || results.is_empty() {
            return;
        }

        let key = Self::normalize_key(query);
        if key.is_empty() {
            return;
        }

        let now = unix_epoch_secs();
        let entry = CachedSearchEntry {
            query: query.trim().to_string(),
            results,
            engines,
            cached_at_epoch: now,
            expires_at_epoch: now.saturating_add(ttl_secs as i64),
        };

        self.l1.insert(key.clone(), entry.clone()).await;

        if let Some(l2) = self.l2.as_ref().cloned() {
            let expires_at = entry.expires_at_epoch;
            let serialized = match serde_json::to_string(&entry) {
                Ok(s) => s,
                Err(err) => {
                    warn!(error = %err, "Failed to serialize cache entry for L2 SQLite");
                    return;
                }
            };

            let _ = tokio::task::spawn_blocking(move || {
                if let Ok(conn) = l2.lock() {
                    let _ = conn.execute(
                        "INSERT INTO search_cache (query_key, payload_json, created_at, expires_at)
                         VALUES (?1, ?2, ?3, ?4)
                         ON CONFLICT(query_key) DO UPDATE SET
                           payload_json = excluded.payload_json,
                           created_at = excluded.created_at,
                           expires_at = excluded.expires_at",
                        params![key, serialized, now, expires_at],
                    );
                    // Opportunistically prune expired entries
                    let _ = conn.execute(
                        "DELETE FROM search_cache WHERE expires_at <= ?1",
                        params![now],
                    );
                }
            })
            .await;
        }
    }

    /// Evicts only L1 memory (useful for testing L2 fallback behavior).
    pub async fn invalidate_l1(&self) {
        self.l1.invalidate_all();
        self.l1.run_pending_tasks().await;
    }

    /// Clears all entries from both L1 memory and L2 SQLite.
    pub async fn clear(&self) {
        self.l1.invalidate_all();
        self.l1.run_pending_tasks().await;

        if let Some(l2) = self.l2.as_ref().cloned() {
            let _ = tokio::task::spawn_blocking(move || {
                if let Ok(conn) = l2.lock() {
                    let _ = conn.execute("DELETE FROM search_cache", []);
                }
            })
            .await;
        }
    }

    /// Returns current L1 and L2 entry counts and configuration.
    pub async fn stats(&self) -> CacheStats {
        self.l1.run_pending_tasks().await;
        let l1_entries = self.l1.entry_count();
        let now = unix_epoch_secs();

        let l2_entries = if let Some(l2) = self.l2.as_ref().cloned() {
            tokio::task::spawn_blocking(move || -> u64 {
                let Ok(conn) = l2.lock() else {
                    return 0;
                };
                conn.query_row(
                    "SELECT COUNT(*) FROM search_cache WHERE expires_at > ?1",
                    params![now],
                    |row| row.get::<_, i64>(0),
                )
                .map(|v| v.max(0) as u64)
                .unwrap_or(0)
            })
            .await
            .unwrap_or(0)
        } else {
            0
        };

        CacheStats {
            enabled: self.config.enabled,
            l1_entries,
            l2_entries,
            l1_ttl_secs: self.config.l1_ttl_secs,
            l2_ttl_secs: self.config.l2_ttl_secs,
            sqlite_path: self.db_path_label.clone(),
        }
    }
}

fn default_sqlite_cache_path() -> PathBuf {
    if let Some(dirs) = directories::ProjectDirs::from("io", "novarust", "browser") {
        dirs.cache_dir().join("metasearch_cache.sqlite")
    } else {
        std::env::temp_dir()
            .join("novarust-browser")
            .join("metasearch_cache.sqlite")
    }
}

fn open_sqlite_connection(path: &Path) -> Result<Connection, CacheError> {
    if path == Path::new(":memory:") {
        let conn = Connection::open_in_memory()?;
        init_schema(&conn)?;
        return Ok(conn);
    }

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let conn = Connection::open(path)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    init_schema(&conn)?;
    Ok(conn)
}

fn init_schema(conn: &Connection) -> Result<(), rusqlite::Error> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS search_cache (
            query_key TEXT PRIMARY KEY,
            payload_json TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            expires_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_search_cache_expires ON search_cache (expires_at);",
    )
}

fn unix_epoch_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{EngineStage, EngineState};

    fn sample_results() -> Vec<SearchResult> {
        vec![SearchResult::new(
            "Rust Programming Language",
            "https://www.rust-lang.org/",
            "Reliable and efficient software",
            "brave",
            EngineStage::Fast,
            0,
            1.25,
        )]
    }

    fn sample_statuses() -> Vec<EngineStatus> {
        vec![EngineStatus {
            engine: "brave".to_string(),
            display_name: "Brave Search".to_string(),
            stage: EngineStage::Fast,
            state: EngineState::Completed,
            result_count: 1,
            latency_ms: 85,
            message: None,
        }]
    }

    #[tokio::test]
    async fn l1_hit_and_l2_promotion_work_end_to_end() {
        let cache = DualLayerCache::open_in_memory(60, 300).unwrap();

        assert!(cache.get("Rust Language").await.is_none());

        cache
            .put("  Rust   Language ", sample_results(), sample_statuses())
            .await;

        // First read hits L1 (normalized key match)
        let hit1 = cache.get("rust language").await.expect("L1 hit expected");
        assert_eq!(hit1.layer, CacheLayer::L1Memory);
        assert_eq!(hit1.entry.results.len(), 1);

        // Evict L1 only -> next read must hit L2 SQLite and promote back into L1
        cache.invalidate_l1().await;
        let hit2 = cache.get("RUST language").await.expect("L2 hit expected");
        assert_eq!(hit2.layer, CacheLayer::L2Sqlite);

        // Now promoted back into L1
        let hit3 = cache.get("rust language").await.expect("Promoted L1 hit expected");
        assert_eq!(hit3.layer, CacheLayer::L1Memory);

        let stats = cache.stats().await;
        assert_eq!(stats.l1_entries, 1);
        assert_eq!(stats.l2_entries, 1);

        // Clear wipes both layers
        cache.clear().await;
        assert!(cache.get("rust language").await.is_none());
    }
}
