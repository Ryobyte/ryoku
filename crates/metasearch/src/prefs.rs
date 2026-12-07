use crate::ranking::Sites;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

/// User-editable search preferences (Settings → Search), persisted as JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchPrefs {
    /// Engines switched off by the user.
    pub disabled_engines: Vec<String>,
    /// Per-engine time limit. Results stream in, so a slow engine never delays a fast one.
    pub engine_timeout_ms: u64,
    /// Offer "did you mean" suggestions. Sends the query to Google's autocomplete service.
    pub spell_suggestions: bool,
    /// Retry a blocked engine over Tor (slow; takes effect after a restart).
    pub tor_fallback: bool,
    /// Sites to show higher in the results.
    pub preferred_sites: Vec<String>,
    /// Sites never to show.
    pub hidden_sites: Vec<String>,
    /// Version of these settings, for one-time migrations.
    #[serde(default = "first_schema")]
    pub schema: u32,
}

const SCHEMA: u32 = 2;

fn first_schema() -> u32 {
    1
}

impl Default for SearchPrefs {
    fn default() -> Self {
        Self {
            // Mojeek and Qwant answer most visitors with a CAPTCHA or not at all, so they start off.
            disabled_engines: vec!["mojeek".to_string(), "qwant".to_string()],
            engine_timeout_ms: 9_000,
            spell_suggestions: true,
            tor_fallback: false,
            preferred_sites: Vec::new(),
            hidden_sites: Vec::new(),
            schema: SCHEMA,
        }
    }
}

impl SearchPrefs {
    pub fn sanitized(mut self) -> Self {
        self.engine_timeout_ms = self.engine_timeout_ms.clamp(2_000, 15_000);
        if self.schema < SCHEMA {
            let fresh = Self::default();
            self.disabled_engines.extend(fresh.disabled_engines);
            self.engine_timeout_ms = self.engine_timeout_ms.max(fresh.engine_timeout_ms);
            self.schema = SCHEMA;
        }
        for list in [&mut self.preferred_sites, &mut self.hidden_sites] {
            *list = list.iter().filter_map(|s| site_name(s)).collect();
            list.dedup();
            list.truncate(200);
        }
        self.disabled_engines.sort();
        self.disabled_engines.dedup();
        self
    }

    pub fn sites(&self) -> Sites {
        Sites {
            preferred: self.preferred_sites.clone(),
            hidden: self.hidden_sites.clone(),
        }
    }

    pub fn is_enabled(&self, engine: &str) -> bool {
        !self.disabled_engines.iter().any(|e| e == engine)
    }
}

/// `https://www.Example.com/page` and `example.com` are both `example.com`.
fn site_name(text: &str) -> Option<String> {
    let text = text.trim().to_lowercase();
    let host = text.split("://").last()?.split(['/', '?', '#', ':']).next()?;
    let host = host.strip_prefix("www.").unwrap_or(host);
    (host.contains('.') && !host.contains(' ')).then(|| host.to_string())
}

#[derive(Clone)]
pub struct SearchPrefsStore {
    prefs: Arc<RwLock<SearchPrefs>>,
    path: Option<PathBuf>,
}

impl SearchPrefsStore {
    /// `None` keeps preferences in memory only.
    pub fn load(path: Option<PathBuf>) -> Self {
        let prefs = path
            .as_deref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|txt| serde_json::from_str::<SearchPrefs>(&txt).ok())
            .unwrap_or_default()
            .sanitized();
        Self {
            prefs: Arc::new(RwLock::new(prefs)),
            path,
        }
    }

    pub fn get(&self) -> SearchPrefs {
        self.prefs.read().expect("prefs lock").clone()
    }

    pub fn save(&self, prefs: SearchPrefs) -> std::io::Result<SearchPrefs> {
        let clean = prefs.sanitized();
        if let Some(path) = &self.path {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(path, serde_json::to_string_pretty(&clean)?)?;
        }
        *self.prefs.write().expect("prefs lock") = clean.clone();
        Ok(clean)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_settings_migrate_once() {
        let old: SearchPrefs =
            serde_json::from_str(r#"{"disabled_engines":["bing"],"engine_timeout_ms":4000}"#).unwrap();
        let new = old.sanitized();
        assert_eq!(new.disabled_engines, ["bing", "mojeek", "qwant"]);
        assert_eq!(new.engine_timeout_ms, 9_000);

        // Turning an engine back on afterwards must stick.
        let chosen = SearchPrefs { disabled_engines: vec![], ..new };
        let reread: SearchPrefs =
            serde_json::from_str(&serde_json::to_string(&chosen).unwrap()).unwrap();
        assert!(reread.sanitized().disabled_engines.is_empty());
    }
}
