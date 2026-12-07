use arti_client::config::TorClientConfigBuilder;
use arti_client::TorClient;
use http_body_util::{BodyExt, Empty};
use hyper::body::Bytes;
use hyper::header::{ACCEPT, ACCEPT_ENCODING, ACCEPT_LANGUAGE, HOST, LOCATION, USER_AGENT};
use hyper::Request;
use hyper_util::rt::TokioIo;
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, RootCertStore};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;
use tokio::sync::RwLock;
use tokio_rustls::TlsConnector;
use tracing::{debug, info, warn};
use url::Url;

/// Routing strategy for Stage 2 anti-bot search engines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TorMode {
    /// Use native Rust `arti-client` once bootstrapped; fall back to local SOCKS5 proxy otherwise.
    ArtiWithSocksFallback,
    /// Require native `arti-client` only.
    ArtiOnly,
    /// Route through a local Tor SOCKS5 proxy only (e.g. `socks5h://127.0.0.1:9050`).
    Socks5Only,
    /// Disable Stage 2 Tor routing completely.
    Disabled,
}

/// Configuration for the Stage 2 Tor transport layer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TorConfig {
    pub mode: TorMode,
    /// Optional local Tor SOCKS5 proxy URL used as fallback (or primary in `Socks5Only` mode).
    pub socks5_proxy_url: Option<String>,
    /// Optional custom directory for Arti state persistence (defaults to OS-native app data dir).
    pub state_dir: Option<PathBuf>,
    /// Optional custom directory for Arti consensus cache (defaults to OS-native cache dir).
    pub cache_dir: Option<PathBuf>,
    /// If true, starts bootstrapping `arti-client` asynchronously on initialization.
    pub eager_bootstrap: bool,
}

impl Default for TorConfig {
    fn default() -> Self {
        Self {
            mode: TorMode::ArtiWithSocksFallback,
            socks5_proxy_url: Some("socks5h://127.0.0.1:9050".to_string()),
            state_dir: None,
            cache_dir: None,
            eager_bootstrap: true,
        }
    }
}

/// Current lifecycle state of the embedded `arti-client` Tor instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ArtiState {
    Disabled,
    Idle,
    Bootstrapping,
    Ready,
    Failed { reason: String },
}

/// Snapshot reported to `/api/health`, `/api/config`, and the Settings UI.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TorStatusSnapshot {
    pub mode: TorMode,
    pub arti: ArtiState,
    pub socks5_proxy_url: Option<String>,
}

#[derive(Debug, Error)]
pub enum TorError {
    #[error("Tor transport is disabled")]
    Disabled,

    #[error("Tor transport not ready yet (Arti bootstrapping and no SOCKS5 fallback succeeded)")]
    NotReady,

    #[error("Invalid target URL: {0}")]
    InvalidUrl(String),

    #[error("Tor stream connection failed: {0}")]
    ArtiConnect(String),

    #[error("TLS handshake over Tor failed: {0}")]
    Tls(String),

    #[error("HTTP request over Tor failed: {0}")]
    Http(String),

    #[error("SOCKS5 proxy request failed: {0}")]
    Socks5(#[from] reqwest::Error),

    #[error("Upstream returned HTTP status {0}")]
    HttpStatus(u16),

    #[error("Rate limited or blocked by upstream engine (HTTP {0})")]
    RateLimited(u16),

    #[error("Tor request timed out")]
    Timeout,
}

type PreferredArtiClient = TorClient<tor_rtcompat::PreferredRuntime>;

struct TorInner {
    config: TorConfig,
    arti_client: RwLock<Option<Arc<PreferredArtiClient>>>,
    arti_state: RwLock<ArtiState>,
    socks5_client: Option<reqwest::Client>,
    tls_connector: TlsConnector,
}

/// Unified Tor HTTP transport backed by native Rust `arti-client` with optional SOCKS5 fallback.
#[derive(Clone)]
pub struct TorTransport {
    inner: Arc<TorInner>,
}

impl TorTransport {
    /// Initializes the Tor transport and optionally kicks off background Arti bootstrapping.
    pub fn new(config: TorConfig, user_agent: &str) -> Self {
        // Ensure a process-wide Rustls CryptoProvider is installed so `arti-client`'s internal
        // `futures-rustls` never panics when both `ring` and `aws-lc-rs` features exist in workspace.
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();

        let socks5_client = if config.mode != TorMode::Disabled && config.mode != TorMode::ArtiOnly
        {
            config
                .socks5_proxy_url
                .as_deref()
                .and_then(|proxy_url| build_socks5_client(proxy_url, user_agent).ok())
        } else {
            None
        };

        let initial_state = match config.mode {
            TorMode::Disabled | TorMode::Socks5Only => ArtiState::Disabled,
            TorMode::ArtiWithSocksFallback | TorMode::ArtiOnly => {
                if config.eager_bootstrap {
                    ArtiState::Bootstrapping
                } else {
                    ArtiState::Idle
                }
            }
        };

        let inner = Arc::new(TorInner {
            config: config.clone(),
            arti_client: RwLock::new(None),
            arti_state: RwLock::new(initial_state),
            socks5_client,
            tls_connector: build_rustls_connector(),
        });

        let transport = Self { inner };

        if matches!(
            config.mode,
            TorMode::ArtiWithSocksFallback | TorMode::ArtiOnly
        ) && config.eager_bootstrap
        {
            transport.spawn_arti_bootstrap();
        }

        transport
    }

    /// Creates a disabled Tor transport (useful for fast offline unit tests).
    pub fn disabled() -> Self {
        Self::new(
            TorConfig {
                mode: TorMode::Disabled,
                socks5_proxy_url: None,
                state_dir: None,
                cache_dir: None,
                eager_bootstrap: false,
            },
            "RustBrowserTest/0.1",
        )
    }

    /// Returns true if Stage 2 Tor routing is enabled.
    pub fn is_enabled(&self) -> bool {
        self.inner.config.mode != TorMode::Disabled
    }

    /// Returns a serializable snapshot of the Tor transport's live status.
    pub async fn status(&self) -> TorStatusSnapshot {
        let arti = self.inner.arti_state.read().await.clone();
        TorStatusSnapshot {
            mode: self.inner.config.mode,
            arti,
            socks5_proxy_url: self.inner.config.socks5_proxy_url.clone(),
        }
    }

    /// Spawns asynchronous Arti Tor client bootstrap in the background.
    fn spawn_arti_bootstrap(&self) {
        let inner = self.inner.clone();
        tokio::spawn(async move {
            let (state_dir, cache_dir) = resolve_arti_dirs(&inner.config);
            if let Err(err) = std::fs::create_dir_all(&state_dir) {
                warn!(error = %err, dir = %state_dir.display(), "Failed to create Arti state dir");
            }
            if let Err(err) = std::fs::create_dir_all(&cache_dir) {
                warn!(error = %err, dir = %cache_dir.display(), "Failed to create Arti cache dir");
            }

            let tor_cfg = match TorClientConfigBuilder::from_directories(&state_dir, &cache_dir)
                .build()
            {
                Ok(cfg) => cfg,
                Err(err) => {
                    warn!(error = %err, "Failed to build Arti TorClientConfig");
                    *inner.arti_state.write().await = ArtiState::Failed {
                        reason: err.to_string(),
                    };
                    return;
                }
            };

            info!(
                state_dir = %state_dir.display(),
                "Bootstrapping embedded Arti Tor client in background..."
            );

            match TorClient::create_bootstrapped(tor_cfg).await {
                Ok(client) => {
                    info!("Embedded Arti Tor client bootstrapped and ready");
                    *inner.arti_client.write().await = Some(client);
                    *inner.arti_state.write().await = ArtiState::Ready;
                }
                Err(err) => {
                    warn!(error = %err, "Arti Tor bootstrap failed; SOCKS5 fallback will be used if configured");
                    *inner.arti_state.write().await = ArtiState::Failed {
                        reason: err.to_string(),
                    };
                }
            }
        });
    }

    /// Performs an HTTP(S) GET request routed over Tor (native Arti first, then SOCKS5 fallback),
    /// strictly bounded by `timeout`.
    pub async fn get_text(
        &self,
        url: &str,
        user_agent: &str,
        timeout: Duration,
    ) -> Result<String, TorError> {
        if self.inner.config.mode == TorMode::Disabled {
            return Err(TorError::Disabled);
        }

        tokio::time::timeout(timeout, self.get_text_inner(url, user_agent))
            .await
            .map_err(|_| TorError::Timeout)?
    }

    async fn get_text_inner(&self, url: &str, user_agent: &str) -> Result<String, TorError> {
        match self.inner.config.mode {
            TorMode::Disabled => Err(TorError::Disabled),
            TorMode::Socks5Only => self.fetch_via_socks5(url).await,
            TorMode::ArtiOnly => {
                let client = self
                    .inner
                    .arti_client
                    .read()
                    .await
                    .clone()
                    .ok_or(TorError::NotReady)?;
                self.fetch_via_arti(&client, url, user_agent).await
            }
            TorMode::ArtiWithSocksFallback => {
                if let Some(client) = self.inner.arti_client.read().await.clone() {
                    match self.fetch_via_arti(&client, url, user_agent).await {
                        Ok(body) => return Ok(body),
                        Err(err) => {
                            debug!(error = %err, "Arti request failed, attempting SOCKS5 fallback");
                            if self.inner.socks5_client.is_some() {
                                return self.fetch_via_socks5(url).await;
                            }
                            return Err(err);
                        }
                    }
                }

                // Arti is still bootstrapping or failed — try local SOCKS5 Tor proxy if reachable,
                // otherwise report NotReady (Standby) cleanly instead of a noisy connection-refused error.
                if self.inner.socks5_client.is_some() {
                    match self.fetch_via_socks5(url).await {
                        Ok(body) => Ok(body),
                        Err(TorError::Socks5(err)) if err.is_connect() => Err(TorError::NotReady),
                        Err(err) => Err(err),
                    }
                } else {
                    Err(TorError::NotReady)
                }
            }
        }
    }

    async fn fetch_via_socks5(&self, url: &str) -> Result<String, TorError> {
        // Fast loopback reachability check (150ms) so missing local Tor daemons don't stall 2s on Windows.
        if let Some(proxy_str) = self.inner.config.socks5_proxy_url.as_deref() {
            if let Ok(parsed_proxy) = Url::parse(proxy_str) {
                if let (Some(host), Some(port)) = (parsed_proxy.host_str(), parsed_proxy.port()) {
                    let probe = tokio::time::timeout(
                        Duration::from_millis(150),
                        tokio::net::TcpStream::connect((host, port)),
                    )
                    .await;
                    if !matches!(probe, Ok(Ok(_))) {
                        return Err(TorError::NotReady);
                    }
                }
            }
        }

        let client = self
            .inner
            .socks5_client
            .as_ref()
            .ok_or(TorError::NotReady)?;

        let response = client
            .get(url)
            .header(
                reqwest::header::ACCEPT,
                "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
            )
            .header(reqwest::header::ACCEPT_LANGUAGE, "en-US,en;q=0.9")
            .send()
            .await?;

        let status = response.status().as_u16();
        if status == 429 || status == 403 {
            return Err(TorError::RateLimited(status));
        }
        if !(200..300).contains(&status) {
            return Err(TorError::HttpStatus(status));
        }

        Ok(response.text().await?)
    }

    /// Executes an HTTP/1.1 GET request over an `arti-client` Tor circuit with TLS (`tokio-rustls`).
    async fn fetch_via_arti(
        &self,
        client: &PreferredArtiClient,
        initial_url: &str,
        user_agent: &str,
    ) -> Result<String, TorError> {
        let mut current_url =
            Url::parse(initial_url).map_err(|e| TorError::InvalidUrl(e.to_string()))?;

        // Follow up to 3 redirects cleanly over Tor.
        for _ in 0..=3 {
            let scheme = current_url.scheme();
            if scheme != "https" && scheme != "http" {
                return Err(TorError::InvalidUrl(format!("unsupported scheme: {scheme}")));
            }

            let host = current_url
                .host_str()
                .ok_or_else(|| TorError::InvalidUrl("missing host".to_string()))?
                .to_string();
            let port = current_url
                .port_or_known_default()
                .ok_or_else(|| TorError::InvalidUrl("unknown port".to_string()))?;

            let data_stream = client
                .connect((host.as_str(), port))
                .await
                .map_err(|e| TorError::ArtiConnect(e.to_string()))?;

            let mut path_and_query = current_url.path().to_string();
            if path_and_query.is_empty() {
                path_and_query.push('/');
            }
            if let Some(q) = current_url.query() {
                path_and_query.push('?');
                path_and_query.push_str(q);
            }

            let req = Request::builder()
                .method("GET")
                .uri(&path_and_query)
                .header(HOST, &host)
                .header(USER_AGENT, user_agent)
                .header(
                    ACCEPT,
                    "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
                )
                .header(ACCEPT_LANGUAGE, "en-US,en;q=0.9")
                .header(ACCEPT_ENCODING, "identity")
                .body(Empty::<Bytes>::new())
                .map_err(|e| TorError::Http(e.to_string()))?;

            let response = if scheme == "https" {
                let server_name = ServerName::try_from(host.clone())
                    .map_err(|e| TorError::Tls(e.to_string()))?;
                let tls_stream = self
                    .inner
                    .tls_connector
                    .connect(server_name, data_stream)
                    .await
                    .map_err(|e| TorError::Tls(e.to_string()))?;
                send_http1_request(tls_stream, req).await?
            } else {
                send_http1_request(data_stream, req).await?
            };

            let status = response.status().as_u16();
            if (300..400).contains(&status) {
                if let Some(loc) = response.headers().get(LOCATION).and_then(|v| v.to_str().ok()) {
                    current_url = current_url
                        .join(loc)
                        .map_err(|e| TorError::InvalidUrl(e.to_string()))?;
                    continue;
                }
            }

            if status == 429 || status == 403 {
                return Err(TorError::RateLimited(status));
            }
            if !(200..300).contains(&status) {
                return Err(TorError::HttpStatus(status));
            }

            let body_bytes = response
                .into_body()
                .collect()
                .await
                .map_err(|e| TorError::Http(e.to_string()))?
                .to_bytes();

            return Ok(String::from_utf8_lossy(&body_bytes).into_owned());
        }

        Err(TorError::Http("too many redirects".to_string()))
    }
}

async fn send_http1_request<S>(
    stream: S,
    req: Request<Empty<Bytes>>,
) -> Result<hyper::Response<hyper::body::Incoming>, TorError>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io)
        .await
        .map_err(|e| TorError::Http(e.to_string()))?;

    tokio::spawn(async move {
        if let Err(err) = conn.await {
            debug!(error = %err, "Tor HTTP/1.1 connection closed");
        }
    });

    sender
        .send_request(req)
        .await
        .map_err(|e| TorError::Http(e.to_string()))
}

fn build_socks5_client(proxy_url: &str, user_agent: &str) -> Result<reqwest::Client, reqwest::Error> {
    let proxy = reqwest::Proxy::all(proxy_url)?;
    reqwest::Client::builder()
        .proxy(proxy)
        .user_agent(user_agent)
        .connect_timeout(Duration::from_secs(3))
        .redirect(reqwest::redirect::Policy::limited(4))
        .build()
}

fn build_rustls_connector() -> TlsConnector {
    let mut root_store = RootCertStore::empty();
    root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());

    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let tls_config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("default TLS protocol versions must be valid")
        .with_root_certificates(root_store)
        .with_no_client_auth();

    TlsConnector::from(Arc::new(tls_config))
}

fn resolve_arti_dirs(config: &TorConfig) -> (PathBuf, PathBuf) {
    let default_base = directories::ProjectDirs::from("io", "novarust", "browser");

    let state_dir = config.state_dir.clone().unwrap_or_else(|| {
        default_base
            .as_ref()
            .map(|d| d.data_local_dir().join("arti").join("state"))
            .unwrap_or_else(|| std::env::temp_dir().join("novarust-arti-state"))
    });

    let cache_dir = config.cache_dir.clone().unwrap_or_else(|| {
        default_base
            .as_ref()
            .map(|d| d.cache_dir().join("arti").join("cache"))
            .unwrap_or_else(|| std::env::temp_dir().join("novarust-arti-cache"))
    });

    (state_dir, cache_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn disabled_tor_transport_reports_disabled_cleanly() {
        let transport = TorTransport::disabled();
        assert!(!transport.is_enabled());
        let status = transport.status().await;
        assert_eq!(status.mode, TorMode::Disabled);
        assert_eq!(status.arti, ArtiState::Disabled);

        let err = transport
            .get_text("https://example.com", "test-ua", Duration::from_secs(1))
            .await
            .unwrap_err();
        assert!(matches!(err, TorError::Disabled));
    }

    #[tokio::test]
    async fn arti_only_without_bootstrap_returns_not_ready() {
        let transport = TorTransport::new(
            TorConfig {
                mode: TorMode::ArtiOnly,
                socks5_proxy_url: None,
                state_dir: None,
                cache_dir: None,
                eager_bootstrap: false,
            },
            "test-ua",
        );
        let status = transport.status().await;
        assert_eq!(status.arti, ArtiState::Idle);

        let err = transport
            .get_text("https://example.com", "test-ua", Duration::from_secs(1))
            .await
            .unwrap_err();
        assert!(matches!(err, TorError::NotReady));
    }
}
