//! The local server behind search, settings and the vault, on its own thread.

use crate::paths::BrowserPaths;
use metasearch::cache::CacheConfig;
use metasearch::tor::TorConfig;
use metasearch::{start_server, MetasearchConfig, ShellHub};
use serde_json::{json, Value};
use std::sync::mpsc;
use std::thread::JoinHandle;
use tokio::sync::oneshot;

/// Chromium sends every `*.localhost` name to this computer. On port 80 it shows without a number.
const HOST: &str = "ryoku.localhost";
/// Always tried in the same order, so search stays the default engine and open tabs survive a
/// restart. Another program may have port 80.
const PORTS: [u16; 3] = [80, 47615, 0];

pub struct Backend {
    pub base_url: String,
    pub hub: ShellHub,
    stop: oneshot::Sender<()>,
    thread: JoinHandle<()>,
}

impl Backend {
    pub fn start(paths: &BrowserPaths) -> Result<Self, String> {
        let mut result = Err(String::new());
        for port in PORTS {
            result = Self::on(paths, port);
            if result.is_ok() {
                break;
            }
        }
        result
    }

    fn on(paths: &BrowserPaths, port: u16) -> Result<Self, String> {
        let config = MetasearchConfig {
            public_host: Some(HOST.to_string()),
            port,
            cache: CacheConfig {
                sqlite_path: Some(paths.metasearch_cache_db.clone()),
                ..Default::default()
            },
            tor: TorConfig {
                state_dir: Some(paths.arti_state_dir.clone()),
                cache_dir: Some(paths.arti_cache_dir.clone()),
                ..Default::default()
            },
            vault_db_path: Some(paths.vault_db.clone()),
            themes_db_path: Some(paths.themes_db.clone()),
            history_db_path: Some(paths.themes_db.with_file_name("history.sqlite")),
            search_prefs_path: Some(paths.appearance_file.with_file_name("search.json")),
            appearance_path: Some(paths.appearance_file.clone()),
            ..Default::default()
        };
        let (ready, started) = mpsc::channel();
        let (stop, stopped) = oneshot::channel::<()>();
        let thread = std::thread::spawn(move || {
            let rt = match tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() {
                Ok(rt) => rt,
                Err(err) => return drop(ready.send(Err(err.to_string()))),
            };
            rt.block_on(async {
                match start_server(config).await {
                    Ok(server) => {
                        let token = server.session_token().to_string();
                        let _ = ready.send(Ok((server.base_url(), token, server.shell_hub())));
                        let _ = stopped.await;
                    }
                    Err(err) => drop(ready.send(Err(err.to_string()))),
                }
            });
            // Open pages may keep connections alive; do not wait for them.
            rt.shutdown_timeout(std::time::Duration::from_millis(500));
        });
        let (base_url, token, hub) = started.recv().map_err(|e| e.to_string())??;
        write_extension(paths, &base_url, &token).map_err(|e| e.to_string())?;
        Ok(Self { base_url, hub, stop, thread })
    }

    pub fn stop(self) {
        let _ = self.stop.send(());
        let _ = self.thread.join();
    }
}

fn write_extension(paths: &BrowserPaths, base: &str, token: &str) -> std::io::Result<()> {
    let dir = &paths.builtin_extension_dir;
    browser_ui::materialize_builtin_extension(dir, base, token)?;
    std::fs::write(
        dir.join("runtime_config.json"),
        json!({ "apiBaseUrl": base, "sessionToken": token, "engine": true }).to_string(),
    )?;
    if cfg!(windows) {
        let file = dir.join("manifest.json");
        let mut manifest: Value = serde_json::from_str(&std::fs::read_to_string(&file)?)?;
        manifest["chrome_settings_overrides"] = json!({ "search_provider": {
            "name": "Ryoku",
            "keyword": "ryoku",
            "search_url": format!("{base}/search?q={{searchTerms}}"),
            "favicon_url": format!("{base}/assets/ryoku.svg"),
            "encoding": "UTF-8",
            "is_default": true,
        }});
        std::fs::write(file, serde_json::to_string_pretty(&manifest)?)?;
    }
    Ok(())
}
