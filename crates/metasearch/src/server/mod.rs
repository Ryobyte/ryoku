pub mod features;
pub mod sse;

use crate::cache::CacheStats;
use crate::config::MetasearchConfig;
use crate::history::HistoryStore;
use crate::models::EngineMeta;
use crate::pipeline::{PipelineError, SearchPipeline};
use crate::shell::ShellHub;
use crate::themes::{ThemeStore, ThemeStoreError};
use crate::tor::TorStatusSnapshot;
use crate::vault::{PasswordVault, VaultError};
use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use rand::RngCore;
use serde::Serialize;
use std::net::SocketAddr;
use thiserror::Error;
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tower_http::cors::{AllowOrigin, Any, CorsLayer};
use tower_http::trace::TraceLayer;
use tracing::info;

#[derive(Debug, Error)]
pub enum ServerError {
    #[error("Failed to initialize search pipeline: {0}")]
    PipelineInit(#[from] PipelineError),

    #[error("Failed to initialize local password vault: {0}")]
    VaultInit(#[from] VaultError),

    #[error("Failed to initialize local website theme store: {0}")]
    ThemeStoreInit(#[from] ThemeStoreError),

    #[error("Failed to bind local TCP listener: {0}")]
    Bind(#[from] std::io::Error),
}

#[derive(Clone)]
pub struct AppState {
    pub pipeline: SearchPipeline,
    pub vault: PasswordVault,
    pub themes: ThemeStore,
    pub shell: ShellHub,
    pub session_token: String,
}

#[derive(Debug, Serialize)]
struct HealthResponse {
    status: &'static str,
    version: &'static str,
    engines: Vec<EngineMeta>,
    tor: TorStatusSnapshot,
    cache: CacheStats,
}

#[derive(Debug, Serialize)]
struct ConfigResponse {
    stage1_timeout_ms: u64,
    stage2_timeout_ms: u64,
    max_results_per_engine: usize,
    engines: Vec<EngineMeta>,
    tor: TorStatusSnapshot,
    cache: CacheStats,
}

#[derive(Debug, Serialize)]
struct ClearCacheResponse {
    cleared: bool,
    cache: CacheStats,
}

/// Handle to a running embedded metasearch & browser-services HTTP server.
pub struct RunningServer {
    addr: SocketAddr,
    session_token: String,
    shell: ShellHub,
    shutdown_tx: Option<oneshot::Sender<()>>,
    handle: JoinHandle<()>,
    public_host: Option<String>,
}

impl RunningServer {
    /// Returns the actual bound socket address (including the OS-assigned ephemeral port).
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Returns the per-session secret token authenticating built-in Vault, Theme & Shell APIs.
    pub fn session_token(&self) -> &str {
        &self.session_token
    }

    /// Returns the shared reactive [`ShellHub`] for the native CEF multi-tab shell.
    pub fn shell_hub(&self) -> ShellHub {
        self.shell.clone()
    }

    /// Returns the base HTTP URL (e.g., `http://127.0.0.1:54321`).
    pub fn base_url(&self) -> String {
        match (&self.public_host, self.addr.port()) {
            (Some(host), 80) => format!("http://{host}"),
            (Some(host), port) => format!("http://{host}:{port}"),
            (None, _) => format!("http://{}", self.addr),
        }
    }

    /// Builds a search page URL for the given omnibox query.
    pub fn search_url(&self, query: &str) -> String {
        format!(
            "{}/search?q={}",
            self.base_url(),
            urlencoding::encode(query)
        )
    }

    /// Gracefully shuts down the embedded HTTP server.
    pub async fn shutdown(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        let _ = self.handle.await;
    }

    /// Waits for the server task to finish (useful in standalone binary mode).
    pub async fn wait(self) {
        let _ = self.handle.await;
    }
}

/// Generates a cryptographically random 256-bit hex session token.
pub fn generate_session_token() -> String {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Builds the Axum [`Router`] for a given [`AppState`].
pub fn build_router_with_state(state: AppState) -> Router {
    // Settings pages embed the session token, so no website may read this server. Only the
    // built-in extension is allowed cross-origin.
    let cors = CorsLayer::new()
        .allow_origin(AllowOrigin::predicate(|origin, _| {
            origin.as_bytes().starts_with(b"chrome-extension://")
        }))
        .allow_methods(Any)
        .allow_headers(Any);

    Router::new()
        .route("/", get(index_page_handler))
        .route("/search", get(search_page_handler))
        .route("/settings", get(settings_page_handler))
        .route("/welcome", get(welcome_page_handler))
        .route("/themes", get(themes_page_handler))
        .route("/vault", get(vault_page_handler))
        .route("/shell/topbar", get(shell_topbar_handler))
        .route("/shell/sidebar", get(shell_sidebar_handler))
        .route("/assets/{*path}", get(static_asset_handler))
        .route("/api/health", get(health_handler))
        .route("/api/config", get(config_handler))
        .route("/api/config/google", get(features::google_config_get_handler))
        .route("/api/config/google", put(features::google_config_put_handler))
        .route("/api/appearance", get(features::appearance_get_handler))
        .route("/api/appearance", put(features::appearance_put_handler))
        .route("/api/shell/state", get(features::shell_state_handler))
        .route("/api/shell/events", get(features::shell_events_handler))
        .route("/api/shell/command", post(features::shell_command_handler))
        .route("/api/cache/stats", get(cache_stats_handler))
        .route("/api/cache/clear", post(cache_clear_handler))
        .route("/api/search", get(sse::search_json_handler))
        .route("/api/search/stream", get(sse::search_stream_handler))
        .route("/api/suggest", get(sse::suggest_handler))
        // Built-in Local Encrypted Password Vault API (token-protected)
        .route("/api/vault/status", get(features::vault_status_handler))
        .route("/api/vault/setup", post(features::vault_setup_handler))
        .route("/api/vault/unlock", post(features::vault_unlock_handler))
        .route("/api/vault/lock", post(features::vault_lock_handler))
        .route("/api/vault/credentials", get(features::vault_list_handler))
        .route("/api/vault/credentials", post(features::vault_upsert_handler))
        .route(
            "/api/vault/credentials/{id}",
            delete(features::vault_delete_handler),
        )
        .route("/api/vault/generate", get(features::vault_generate_handler))
        // Built-in Website Theme / Dark Mode Studio API (token-protected)
        .route("/api/themes", get(features::themes_list_handler))
        .route("/api/themes/for", get(features::themes_for_host_handler))
        .route("/api/themes/rule", put(features::themes_upsert_handler))
        .route("/api/themes/rule", delete(features::themes_delete_handler))
        .route("/api/search/prefs", get(features::prefs_get_handler).put(features::prefs_put_handler))
        .route("/api/history", get(features::history_get_handler).delete(features::history_delete_handler))
        .route("/api/wallpaper", get(wallpaper_handler))
        .route("/api/engines/test", post(features::engines_test_handler))
        .layer(cors)
        .layer(axum::middleware::from_fn(guard))
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

/// Convenience builder creating in-memory Vault & Theme stores for a given pipeline.
pub fn build_router(pipeline: SearchPipeline) -> Router {
    let state = AppState {
        pipeline,
        vault: PasswordVault::open_in_memory().expect("in-memory vault init"),
        themes: ThemeStore::open_in_memory().expect("in-memory themes init"),
        shell: ShellHub::in_memory(),
        session_token: generate_session_token(),
    };
    build_router_with_state(state)
}

/// Starts the embedded metasearch server on `127.0.0.1:<port>` (`0` for ephemeral port).
pub async fn start_server(config: MetasearchConfig) -> Result<RunningServer, ServerError> {
    let pipeline = SearchPipeline::new(config.clone())?;
    let vault = PasswordVault::open(config.vault_db_path.clone())?;
    let themes = ThemeStore::open(config.themes_db_path.clone())?;
    let shell = ShellHub::new(config.appearance_path.clone());
    match HistoryStore::open(config.history_db_path.clone()) {
        Ok(store) => shell.set_history(store),
        Err(err) => tracing::warn!(error = %err, "History is off: its database could not be opened"),
    }
    let session_token = config
        .session_token
        .clone()
        .unwrap_or_else(generate_session_token);

    start_server_with_state(
        config,
        AppState {
            pipeline,
            vault,
            themes,
            shell,
            session_token,
        },
    )
    .await
}

/// Starts the embedded server with a custom [`AppState`].
pub async fn start_server_with_state(
    config: MetasearchConfig,
    state: AppState,
) -> Result<RunningServer, ServerError> {
    let bind_addr = format!("{}:{}", config.bind_host, config.port);
    let listener = TcpListener::bind(&bind_addr).await?;
    let local_addr = listener.local_addr()?;
    let session_token = state.session_token.clone();
    let shell = state.shell.clone();

    let router = build_router_with_state(state);
    if config.public_host.is_some() {
        // Browsers look for `*.localhost` names on both loopback addresses, so hold both.
        match TcpListener::bind(("::1", local_addr.port())).await {
            Ok(v6) => {
                let router = router.clone();
                tokio::spawn(async move { axum::serve(v6, router).await });
            }
            Err(err) if err.kind() == std::io::ErrorKind::AddrInUse => return Err(err.into()),
            Err(_) => {} // no IPv6 here
        }
    }
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();

    info!(address = %local_addr, "Embedded metasearch & browser-services server listening");

    let handle = tokio::spawn(async move {
        let serve = axum::serve(listener, router).with_graceful_shutdown(async {
            let _ = shutdown_rx.await;
        });

        if let Err(err) = serve.await {
            tracing::error!(error = %err, "Embedded HTTP server exited with error");
        }
    });

    Ok(RunningServer {
        addr: local_addr,
        session_token,
        shell,
        shutdown_tx: Some(shutdown_tx),
        handle,
        public_host: config.public_host,
    })
}

/// Rejects requests addressed to any other host name (DNS rebinding) and forbids framing.
async fn guard(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("127.0.0.1");
    let name = host.rsplit_once(':').map_or(host, |(n, _)| n);
    if !["127.0.0.1", "localhost", "ryoku.localhost"].contains(&name) {
        return StatusCode::FORBIDDEN.into_response();
    }
    // Built-in pages carry the session token. Let them load only as a page, never through
    // fetch() from an installed extension that has access to every site.
    let path = req.uri().path();
    let is_page = path.starts_with("/settings") || path == "/welcome" || path.starts_with("/shell/");
    let as_page = req
        .headers()
        .get("sec-fetch-dest")
        .is_none_or(|d| d == "document");
    if is_page && !as_page {
        return StatusCode::FORBIDDEN.into_response();
    }
    // The home page is framed by the built-in new-tab page, and holds nothing private.
    let frameable = path == "/";
    let mut resp = next.run(req).await;
    if !frameable {
        resp.headers_mut().insert(
            header::X_FRAME_OPTIONS,
            axum::http::HeaderValue::from_static("DENY"),
        );
    }
    resp
}

/// The blurred wallpaper. It says something about the user, so only our own pages may load it.
async fn wallpaper_handler(headers: axum::http::HeaderMap) -> Response {
    let ours = headers
        .get("sec-fetch-site")
        .is_none_or(|s| s == "same-origin");
    if !ours {
        return StatusCode::FORBIDDEN.into_response();
    }
    match tokio::task::spawn_blocking(crate::wallpaper::current).await {
        Ok(Some(w)) => (
            [
                (header::CONTENT_TYPE, "image/jpeg"),
                (header::CACHE_CONTROL, "no-cache"),
            ],
            w.jpeg.clone(),
        )
            .into_response(),
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn index_page_handler(State(state): State<AppState>) -> Response {
    if !cfg!(test) {
        state.pipeline.warm_up();
    }
    serve_embedded_html("index.html", None, &state)
}

async fn search_page_handler(State(state): State<AppState>) -> Response {
    serve_embedded_html("search.html", None, &state)
}

async fn settings_page_handler(State(state): State<AppState>) -> Response {
    serve_embedded_html("settings.html", Some(&state.session_token), &state)
}

async fn welcome_page_handler(State(state): State<AppState>) -> Response {
    serve_embedded_html("welcome.html", Some(&state.session_token), &state)
}

async fn themes_page_handler() -> Redirect {
    Redirect::temporary("/settings#themes")
}

async fn vault_page_handler() -> Redirect {
    Redirect::temporary("/settings#passwords")
}

async fn shell_topbar_handler(State(state): State<AppState>) -> Response {
    serve_embedded_html("shell-topbar.html", Some(&state.session_token), &state)
}

async fn shell_sidebar_handler(State(state): State<AppState>) -> Response {
    serve_embedded_html("shell-sidebar.html", Some(&state.session_token), &state)
}

/// Serves an embedded HTML page, optionally injecting the local session token `<meta>` tag
/// for same-origin built-in browser studio pages (`/vault`, `/themes`, `/settings`).
fn serve_embedded_html(path: &str, session_token: Option<&str>, state: &AppState) -> Response {
    match browser_ui::get_asset_str(path) {
        Some(mut html) => {
            // Paint with the user's colors from the first frame.
            let look = state.shell.appearance();
            let bg = if look.is_light() {
                String::new()
            } else {
                format!("--bg:{};", look.surface_preset.bg_hex(&look.custom_bg))
            };
            html = html.replacen(
                r#"data-theme="dark""#,
                &format!(
                    r#"data-theme="{}" style="{bg}--accent:{};--radius:{}px""#,
                    look.theme_mode, look.accent_color, look.corner_radius
                ),
                1,
            );
            // Settings stays free of user CSS, so a mistake there can always be undone.
            if path != "settings.html" && !look.custom_css.is_empty() {
                let css = look.custom_css.replace("</", "<\\/");
                html = html.replacen("</head>", &format!("<style id=\"nr-css\">{css}</style>\n</head>"), 1);
            }
            if let Some(token) = session_token {
                let meta_tag = format!(r#"<meta name="novarust-token" content="{token}" />"#);
                if let Some(idx) = html.find("</head>") {
                    html.insert_str(idx, &format!("  {meta_tag}\n"));
                }
            }
            ([(header::CACHE_CONTROL, "no-store")], Html(html)).into_response()
        }
        None => (StatusCode::NOT_FOUND, "UI asset not found").into_response(),
    }
}

async fn static_asset_handler(Path(path): Path<String>) -> Response {
    let clean_path = path.trim_start_matches('/');
    match browser_ui::get_asset(clean_path) {
        Some(asset) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, asset.mime_type),
                (header::CACHE_CONTROL, "public, max-age=3600".to_string()),
            ],
            asset.bytes,
        )
            .into_response(),
        None => (StatusCode::NOT_FOUND, "Asset not found").into_response(),
    }
}

async fn health_handler(State(state): State<AppState>) -> Json<HealthResponse> {
    let tor = state.pipeline.tor_transport().status().await;
    let cache = state.pipeline.cache().stats().await;
    Json(HealthResponse {
        status: "ok",
        version: env!("CARGO_PKG_VERSION"),
        engines: state.pipeline.registry().all_meta(),
        tor,
        cache,
    })
}

async fn config_handler(State(state): State<AppState>) -> Json<ConfigResponse> {
    let cfg = state.pipeline.config();
    let tor = state.pipeline.tor_transport().status().await;
    let cache = state.pipeline.cache().stats().await;
    Json(ConfigResponse {
        stage1_timeout_ms: cfg.stage1_timeout_ms,
        stage2_timeout_ms: cfg.stage2_timeout_ms,
        max_results_per_engine: cfg.max_results_per_engine,
        engines: state.pipeline.registry().all_meta(),
        tor,
        cache,
    })
}

async fn cache_stats_handler(State(state): State<AppState>) -> Json<CacheStats> {
    Json(state.pipeline.cache().stats().await)
}

async fn cache_clear_handler(State(state): State<AppState>) -> Json<ClearCacheResponse> {
    state.pipeline.cache().clear().await;
    let stats = state.pipeline.cache().stats().await;
    Json(ClearCacheResponse {
        cleared: true,
        cache: stats,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::DualLayerCache;
    use crate::engine::{EngineError, EngineRegistry, SearchContext, SearchEngine};
    use crate::models::{EngineStage, SearchResult};
    use crate::tor::TorTransport;
    use async_trait::async_trait;
    use axum::body::Body;
    use axum::http::{Method, Request};
    use http_body_util::BodyExt;
    use std::sync::Arc;
    use tower::ServiceExt;

    struct StubEngine;

    #[async_trait]
    impl SearchEngine for StubEngine {
        fn name(&self) -> &'static str {
            "stub"
        }
        fn display_name(&self) -> &'static str {
            "Stub Engine"
        }
        fn stage(&self) -> EngineStage {
            EngineStage::Fast
        }
        fn base_url(&self) -> &'static str {
            "https://stub.test"
        }
        async fn search(
            &self,
            _ctx: &SearchContext,
            query: &str,
            _max_results: usize,
        ) -> Result<Vec<SearchResult>, EngineError> {
            Ok(vec![SearchResult::new(
                format!("Result for {query}"),
                "https://stub.test/result",
                "A clean test snippet",
                self.name(),
                EngineStage::Fast,
                0,
                1.0,
            )])
        }
    }

    fn test_router_and_token() -> (Router, String) {
        let mut registry = EngineRegistry::new();
        registry.register(Arc::new(StubEngine));
        let cache = DualLayerCache::open_in_memory(60, 300).unwrap();
        let pipeline = SearchPipeline::with_components(
            MetasearchConfig::default(),
            registry,
            cache,
            TorTransport::disabled(),
        )
        .unwrap();
        let token = "test-session-token-123".to_string();
        let state = AppState {
            pipeline,
            vault: PasswordVault::open_in_memory().unwrap(),
            themes: ThemeStore::open_in_memory().unwrap(),
            shell: ShellHub::in_memory(),
            session_token: token.clone(),
        };
        (build_router_with_state(state), token)
    }

    #[tokio::test]
    async fn serves_embedded_ui_pages_and_assets() {
        let (app, _) = test_router_and_token();

        for path in [
            "/",
            "/search?q=rust",
            "/settings",
            "/assets/css/styles.css",
            "/assets/js/search.js",
            "/assets/js/themes.js",
            "/assets/js/vault.js",
        ] {
            let response = app
                .clone()
                .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "failed for {path}");
        }
    }

    #[tokio::test]
    async fn websites_cannot_read_local_pages_and_appearance_merges() {
        let (app, token) = test_router_and_token();
        let get = |origin: &str, host: &str| {
            Request::builder()
                .uri("/settings")
                .header(header::ORIGIN, origin)
                .header(header::HOST, host)
                .body(Body::empty())
                .unwrap()
        };
        let evil = app.clone().oneshot(get("https://evil.test", "127.0.0.1:9")).await.unwrap();
        assert!(!evil.headers().contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN));
        let rebind = app.clone().oneshot(get("https://evil.test", "evil.test:9")).await.unwrap();
        assert_eq!(rebind.status(), StatusCode::FORBIDDEN);

        let put = Request::builder()
            .method(Method::PUT)
            .uri("/api/appearance")
            .header("x-novarust-token", &token)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(r#"{"theme_mode":"light"}"#))
            .unwrap();
        let resp = app.oneshot(put).await.unwrap();
        let body = resp.into_body().collect().await.unwrap().to_bytes();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["theme_mode"], "light");
        assert_eq!(json["pinned_sites"].as_array().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn vault_and_themes_apis_enforce_session_token_and_persist() {
        let (app, token) = test_router_and_token();

        // Missing token must be rejected with 401 Unauthorized
        let unauth = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/vault/status")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

        // Save Pinterest AMOLED theme rule with valid token
        let save_theme = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::PUT)
                    .uri("/api/themes/rule")
                    .header("x-novarust-token", &token)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "host": "pinterest.com",
                            "enabled": true,
                            "preset": "amoled",
                            "brightness": 96,
                            "contrast": 105,
                            "sepia": 0,
                            "grayscale": 0,
                            "bg_color": "#000000",
                            "text_color": "#ffffff",
                            "accent_color": "#38bdf8",
                            "custom_css": ""
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(save_theme.status(), StatusCode::OK);

        // Query resolved theme for www.pinterest.com
        let get_theme = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/themes/for?host=www.pinterest.com")
                    .header("x-novarust-token", &token)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(get_theme.status(), StatusCode::OK);
        let bytes = get_theme.into_body().collect().await.unwrap().to_bytes();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(json["matched_scope"], "pinterest.com");
        assert_eq!(json["rule"]["preset"], "amoled");

        // Setup vault & save a credential
        let setup = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/vault/setup")
                    .header("x-novarust-token", &token)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"master_password":"my-master-key"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(setup.status(), StatusCode::OK);

        let save_cred = app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/vault/credentials")
                    .header("x-novarust-token", &token)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"origin":"https://www.pinterest.com","title":"Pinterest","username":"me@test.io","password":"Secret123!"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(save_cred.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn health_config_cache_and_json_search_endpoints_work() {
        let (app, _) = test_router_and_token();

        let health = app
            .clone()
            .oneshot(Request::builder().uri("/api/health").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(health.status(), StatusCode::OK);

        let search = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/search?q=rust")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(search.status(), StatusCode::OK);
        let bytes = search.into_body().collect().await.unwrap().to_bytes();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(json["query"], "rust");
        assert_eq!(json["cache_hit"], false);
        assert_eq!(json["results"][0]["title"], "Result for rust");

        // Second request must be a cache hit!
        let cached = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/search?q=rust")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let bytes2 = cached.into_body().collect().await.unwrap().to_bytes();
        let json2: serde_json::Value = serde_json::from_slice(&bytes2).unwrap();
        assert_eq!(json2["cache_hit"], true);
        assert_eq!(json2["cache_layer"], "l1_memory");

        // Clear cache via POST /api/cache/clear
        let clear = app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/cache/clear")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(clear.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn sse_endpoint_streams_valid_events() {
        let (app, _) = test_router_and_token();

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/api/search/stream?q=cef")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let content_type = response
            .headers()
            .get(header::CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(content_type.starts_with("text/event-stream"));

        let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
        let text = String::from_utf8(body_bytes.to_vec()).unwrap();
        assert!(text.contains("event: search"));
        assert!(text.contains(r#""type":"started""#));
        assert!(text.contains(r#""type":"results_snapshot""#));
        assert!(text.contains(r#""type":"finished""#));
    }
}
