pub mod cache;
pub mod config;
pub mod engine;
pub mod history;
pub mod models;
pub mod pipeline;
pub mod prefs;
pub mod ranking;
pub mod server;
pub mod shell;
pub mod spellcheck;
pub mod themes;
pub mod tor;
pub mod vault;
pub mod wallpaper;

pub use cache::{CacheConfig, CacheError, CacheStats, DualLayerCache};
pub use config::MetasearchConfig;
pub use engine::{EngineError, EngineRegistry, SearchContext, SearchEngine};
pub use models::{
    CacheLayer, EngineMeta, EngineStage, EngineState, EngineStatus, SearchEvent, SearchResponse,
    SearchResult,
};
pub use pipeline::{PipelineError, SearchPipeline};
pub use server::{
    build_router, build_router_with_state, generate_session_token, start_server,
    start_server_with_state, AppState, RunningServer, ServerError,
};
pub use shell::{BrowserAppearance, DownloadSummary, PermissionSummary, SavedTab, Session, ShellCommand, ShellHub, ShellSnapshot, SurfacePreset, TabPlacement, TabSummary};
pub use themes::{ResolvedSiteTheme, SiteThemeRule, ThemePreset, ThemeStore, ThemeStoreError};
pub use tor::{ArtiState, TorConfig, TorError, TorMode, TorStatusSnapshot, TorTransport};
pub use vault::{
    CredentialEntry, PasswordVault, UpsertCredentialRequest, VaultError, VaultStatus,
};
