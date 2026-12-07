use crate::paths::BrowserPaths;
use crate::profile::sync_chrome_profile_preferences;
use metasearch::cache::CacheConfig;
use metasearch::tor::TorConfig;
use metasearch::{start_server, MetasearchConfig, ShellHub};
use std::sync::mpsc;
use std::thread::JoinHandle;
use thiserror::Error;
use tokio::sync::oneshot;
use tracing::{error, info};

#[derive(Debug, Error)]
pub enum BackendError {
    #[error("Failed to create browser directories: {0}")]
    Io(#[from] std::io::Error),

    #[error("Failed to start embedded metasearch server: {0}")]
    Startup(String),
}

/// Manages the lifecycle of the embedded Rust Metasearch, Tor, Dual-Layer Cache,
/// Local Encrypted Password Vault, Built-in Theme Studio, and Browser Shell Hub on a background Tokio thread.
pub struct EmbeddedBackend {
    base_url: String,
    session_token: String,
    shell_hub: ShellHub,
    shutdown_tx: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl EmbeddedBackend {
    /// Starts the embedded server on an OS-assigned ephemeral `127.0.0.1` port,
    /// materializes the Built-in Companion Extension, and syncs Chrome Runtime Preferences.
    pub fn start(paths: &BrowserPaths) -> Result<Self, BackendError> {
        paths.ensure_dirs_exist()?;

        let config = MetasearchConfig {
            bind_host: "127.0.0.1".to_string(),
            port: 0, // Ephemeral available loopback port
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

        let (ready_tx, ready_rx) = mpsc::channel::<Result<(String, String, ShellHub), String>>();
        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();

        let thread = std::thread::Builder::new()
            .name("novarust-metasearch".to_string())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .thread_name("novarust-tokio")
                    .build()
                {
                    Ok(rt) => rt,
                    Err(err) => {
                        let _ = ready_tx.send(Err(err.to_string()));
                        return;
                    }
                };

                rt.block_on(async move {
                    match start_server(config).await {
                        Ok(server) => {
                            let base_url = server.base_url();
                            let token = server.session_token().to_string();
                            let hub = server.shell_hub();
                            let _ = ready_tx.send(Ok((base_url, token, hub)));

                            // Block until CEF exits and requests graceful shutdown.
                            let _ = shutdown_rx.await;
                            info!("Shutting down embedded metasearch & browser-services server");
                            server.shutdown().await;
                        }
                        Err(err) => {
                            error!(error = %err, "Embedded server failed to start");
                            let _ = ready_tx.send(Err(err.to_string()));
                        }
                    }
                });
            })
            .map_err(|e| BackendError::Startup(e.to_string()))?;

        let (base_url, session_token, shell_hub) = ready_rx
            .recv()
            .map_err(|_| BackendError::Startup("Backend thread exited unexpectedly".to_string()))?
            .map_err(BackendError::Startup)?;

        // Materialize the Built-in Companion Extension (Themes + Local Vault) with live port & token.
        browser_ui::materialize_builtin_extension(
            &paths.builtin_extension_dir,
            &base_url,
            &session_token,
        )?;

        // Sync Chrome Runtime Preferences so homepage + Omnibox route directly to our live port.
        let vertical = shell_hub.appearance().tab_placement != metasearch::TabPlacement::Top;
        let look = shell_hub.appearance();
        sync_chrome_profile_preferences(&paths.cef_profile_dir, &base_url, vertical, look.is_light())?;
        crate::theme::write(&paths.theme_dir(), &look)?;

        info!(
            url = %base_url,
            extension_dir = %paths.builtin_extension_dir.display(),
            "Embedded backend and built-in companion extension ready"
        );

        Ok(Self {
            base_url,
            session_token,
            shell_hub,
            shutdown_tx: Some(shutdown_tx),
            thread: Some(thread),
        })
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn session_token(&self) -> &str {
        &self.session_token
    }

    pub fn shell_hub(&self) -> ShellHub {
        self.shell_hub.clone()
    }

    /// Gracefully stops the embedded Tokio server and joins the background thread.
    pub fn shutdown(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for EmbeddedBackend {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}
