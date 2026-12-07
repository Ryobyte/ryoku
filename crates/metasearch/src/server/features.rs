use crate::engine::google::GoogleApiCredentials;
use crate::prefs::SearchPrefs;
use crate::server::AppState;
use crate::shell::{BrowserAppearance, ShellCommand};
use crate::themes::{ResolvedSiteTheme, SiteThemeRule, ThemePreset, ThemePresetMeta};
use crate::vault::{CredentialEntry, PasswordVault, UpsertCredentialRequest, VaultError, VaultStatus};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures::stream::Stream;
use serde::{Deserialize, Serialize};
use std::convert::Infallible;
use std::time::Duration;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;

pub const SESSION_TOKEN_HEADER: &str = "x-novarust-token";

fn verify_token(state: &AppState, headers: &HeaderMap) -> Result<(), Response> {
    let provided = headers
        .get(SESSION_TOKEN_HEADER)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();

    if provided == state.session_token {
        Ok(())
    } else {
        Err((
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "error": "Missing or invalid X-NovaRust-Token header" })),
        )
            .into_response())
    }
}

fn vault_err_response(err: VaultError) -> Response {
    let status = match err {
        VaultError::Locked => StatusCode::LOCKED,
        VaultError::InvalidMasterPassword => StatusCode::UNAUTHORIZED,
        VaultError::AlreadyInitialized => StatusCode::CONFLICT,
        VaultError::NotInitialized => StatusCode::PRECONDITION_REQUIRED,
        VaultError::WeakMasterPassword | VaultError::InvalidInput(_) => StatusCode::BAD_REQUEST,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (status, Json(serde_json::json!({ "error": err.to_string() }))).into_response()
}

// ============================================================================
// Built-in Local Encrypted Password Vault API (/api/vault/*)
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct MasterPasswordRequest {
    pub master_password: String,
}

#[derive(Debug, Deserialize)]
pub struct SiteQuery {
    #[serde(default)]
    pub host: String,
}

#[derive(Debug, Deserialize)]
pub struct GeneratePasswordQuery {
    #[serde(default = "default_pw_len")]
    pub length: usize,
    #[serde(default = "default_true")]
    pub symbols: bool,
}

fn default_pw_len() -> usize {
    20
}
fn default_true() -> bool {
    true
}

pub async fn vault_status_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = verify_token(&state, &headers) {
        return resp;
    }
    match state.vault.status() {
        Ok(st) => Json::<VaultStatus>(st).into_response(),
        Err(err) => vault_err_response(err),
    }
}

pub async fn vault_setup_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<MasterPasswordRequest>,
) -> Response {
    if let Err(resp) = verify_token(&state, &headers) {
        return resp;
    }
    let vault = state.vault.clone();
    let res = tokio::task::spawn_blocking(move || vault.setup(&body.master_password)).await;
    match res {
        Ok(Ok(st)) => Json(st).into_response(),
        Ok(Err(err)) => vault_err_response(err),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

pub async fn vault_unlock_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<MasterPasswordRequest>,
) -> Response {
    if let Err(resp) = verify_token(&state, &headers) {
        return resp;
    }
    let vault = state.vault.clone();
    let res = tokio::task::spawn_blocking(move || vault.unlock(&body.master_password)).await;
    match res {
        Ok(Ok(st)) => Json(st).into_response(),
        Ok(Err(err)) => vault_err_response(err),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

pub async fn vault_lock_handler(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(resp) = verify_token(&state, &headers) {
        return resp;
    }
    match state.vault.lock() {
        Ok(st) => Json(st).into_response(),
        Err(err) => vault_err_response(err),
    }
}

pub async fn vault_list_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<SiteQuery>,
) -> Response {
    if let Err(resp) = verify_token(&state, &headers) {
        return resp;
    }
    let result = if query.host.trim().is_empty() {
        state.vault.list()
    } else {
        state.vault.lookup_for_site(&query.host)
    };
    match result {
        Ok(entries) => Json::<Vec<CredentialEntry>>(entries).into_response(),
        Err(err) => vault_err_response(err),
    }
}

pub async fn vault_upsert_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<UpsertCredentialRequest>,
) -> Response {
    if let Err(resp) = verify_token(&state, &headers) {
        return resp;
    }
    match state.vault.upsert(body) {
        Ok(entry) => (StatusCode::OK, Json(entry)).into_response(),
        Err(err) => vault_err_response(err),
    }
}

pub async fn vault_delete_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(resp) = verify_token(&state, &headers) {
        return resp;
    }
    match state.vault.delete(&id) {
        Ok(deleted) => Json(serde_json::json!({ "deleted": deleted })).into_response(),
        Err(err) => vault_err_response(err),
    }
}

pub async fn vault_generate_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<GeneratePasswordQuery>,
) -> Response {
    if let Err(resp) = verify_token(&state, &headers) {
        return resp;
    }
    let password = PasswordVault::generate_password(query.length, query.symbols);
    Json(serde_json::json!({ "password": password })).into_response()
}

// ============================================================================
// Built-in Website Theme / Dark Mode Studio API (/api/themes/*)
// ============================================================================

#[derive(Debug, Serialize)]
struct ThemesListResponse {
    presets: Vec<ThemePresetMeta>,
    rules: Vec<SiteThemeRule>,
}

pub async fn themes_list_handler(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(resp) = verify_token(&state, &headers) {
        return resp;
    }
    match state.themes.list_rules() {
        Ok(rules) => Json(ThemesListResponse {
            presets: ThemePreset::all_metadata(),
            rules,
        })
        .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

pub async fn themes_for_host_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<SiteQuery>,
) -> Response {
    if let Err(resp) = verify_token(&state, &headers) {
        return resp;
    }
    match state.themes.resolve_for_host(&query.host) {
        Ok(resolved) => Json::<ResolvedSiteTheme>(resolved).into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

pub async fn themes_upsert_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(rule): Json<SiteThemeRule>,
) -> Response {
    if let Err(resp) = verify_token(&state, &headers) {
        return resp;
    }
    match state.themes.upsert_rule(rule) {
        Ok(saved) => Json(saved).into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

pub async fn themes_delete_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<SiteQuery>,
) -> Response {
    if let Err(resp) = verify_token(&state, &headers) {
        return resp;
    }
    match state.themes.delete_rule(&query.host) {
        Ok(deleted) => Json(serde_json::json!({ "deleted": deleted })).into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

// ============================================================================
// Google Custom Search API Credentials Endpoint (/api/config/google)
// ============================================================================

pub async fn google_config_get_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = verify_token(&state, &headers) {
        return resp;
    }
    let creds = state.pipeline.google_store().get();
    Json(serde_json::json!({
        "configured": creds.is_configured(),
        "cse_cx": creds.cse_cx,
        "has_api_key": !creds.api_key.is_empty()
    }))
    .into_response()
}

pub async fn google_config_put_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<GoogleApiCredentials>,
) -> Response {
    if let Err(resp) = verify_token(&state, &headers) {
        return resp;
    }
    match state.pipeline.google_store().save(body) {
        Ok(()) => {
            // Clear search cache so subsequent searches immediately include Google results
            state.pipeline.cache().clear().await;
            let creds = state.pipeline.google_store().get();
            Json(serde_json::json!({
                "saved": true,
                "configured": creds.is_configured(),
                "cse_cx": creds.cse_cx
            }))
            .into_response()
        }
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

// ============================================================================
// Browser Shell & Appearance Customization API (/api/shell/* & /api/appearance)
// ============================================================================

pub async fn appearance_get_handler(State(state): State<AppState>) -> Json<BrowserAppearance> {
    Json(state.shell.appearance())
}

pub async fn appearance_put_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(patch): Json<serde_json::Map<String, serde_json::Value>>,
) -> Response {
    if let Err(resp) = verify_token(&state, &headers) {
        return resp;
    }
    // Merge into the live settings, so Settings and the sidebar never overwrite each other.
    let merged = serde_json::to_value(state.shell.appearance()).and_then(|mut current| {
        if let Some(obj) = current.as_object_mut() {
            obj.extend(patch);
        }
        serde_json::from_value::<BrowserAppearance>(current)
    });
    let clean = match merged {
        Ok(a) => a.sanitized(),
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": err.to_string() })),
            )
                .into_response()
        }
    };
    state.shell.dispatch(ShellCommand::UpdateAppearance {
        appearance: clean.clone(),
    });
    Json(clean).into_response()
}

pub async fn shell_state_handler(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(resp) = verify_token(&state, &headers) {
        return resp;
    }
    Json(state.shell.snapshot()).into_response()
}

pub async fn shell_command_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(cmd): Json<ShellCommand>,
) -> Response {
    if let Err(resp) = verify_token(&state, &headers) {
        return resp;
    }
    state.shell.dispatch(cmd);
    Json(serde_json::json!({ "ok": true })).into_response()
}

pub async fn prefs_get_handler(State(state): State<AppState>) -> Json<SearchPrefs> {
    Json(state.pipeline.prefs().get())
}

pub async fn prefs_put_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(prefs): Json<SearchPrefs>,
) -> Response {
    if let Err(resp) = verify_token(&state, &headers) {
        return resp;
    }
    match state.pipeline.prefs().save(prefs) {
        Ok(saved) => {
            state.pipeline.cache().clear().await;
            Json(saved).into_response()
        }
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize)]
pub struct HistoryQuery {
    #[serde(default)]
    pub q: String,
    #[serde(default)]
    pub bookmarks: bool,
    pub limit: Option<usize>,
    pub url: Option<String>,
}

fn no_history() -> Response {
    StatusCode::SERVICE_UNAVAILABLE.into_response()
}

pub async fn history_get_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<HistoryQuery>,
) -> Response {
    if let Err(resp) = verify_token(&state, &headers) {
        return resp;
    }
    let Some(store) = state.shell.history() else {
        return no_history();
    };
    match store.search(&q.q, q.bookmarks, q.limit.unwrap_or(100).min(500)) {
        Ok(list) => Json(list).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// `DELETE /api/history[?url=…]` forgets one page or all of them;
/// with `bookmarks=true` it removes the bookmark instead.
pub async fn history_delete_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<HistoryQuery>,
) -> Response {
    if let Err(resp) = verify_token(&state, &headers) {
        return resp;
    }
    let Some(store) = state.shell.history() else {
        return no_history();
    };
    let done = match (&q.url, q.bookmarks) {
        (Some(url), true) => store.set_bookmark(url, "", false),
        (None, true) => return StatusCode::BAD_REQUEST.into_response(),
        (url, false) => store.forget(url.as_deref()),
    };
    match done {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// `POST /api/engines/test` — live check of every engine, bypassing cache and suspensions.
pub async fn engines_test_handler(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(resp) = verify_token(&state, &headers) {
        return resp;
    }
    Json(state.pipeline.test_engines("weather forecast").await).into_response()
}

#[derive(Debug, Deserialize)]
pub struct TokenQuery {
    #[serde(default)]
    pub token: String,
}

/// `GET /api/shell/events?token=<session_token>`
/// Streams real-time tab & appearance updates to the Top Bar and Left/Right Tabs Panel.
pub async fn shell_events_handler(
    State(state): State<AppState>,
    Query(query): Query<TokenQuery>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, StatusCode> {
    if query.token != state.session_token {
        return Err(StatusCode::UNAUTHORIZED);
    }

    let initial = state.shell.snapshot();
    let rx = state.shell.subscribe();

    let initial_stream = futures::stream::once(async move {
        let json = serde_json::to_string(&initial).unwrap_or_default();
        Ok::<Event, Infallible>(Event::default().event("shell").data(json))
    });

    let live_stream = BroadcastStream::new(rx).filter_map(|item| match item {
        Ok(snap) => {
            let json = serde_json::to_string(&snap).unwrap_or_default();
            Some(Ok::<Event, Infallible>(Event::default().event("shell").data(json)))
        }
        Err(_) => None,
    });

    Ok(Sse::new(initial_stream.chain(live_stream)).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("keep-alive"),
    ))
}
