use crate::history::HistoryStore;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use tokio::sync::broadcast;

/// Controls where open browser tabs are displayed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TabPlacement {
    /// Modern Arc/Zen-style vertical tabs panel on the left side.
    Left,
    /// Classic Google Chrome-style horizontal tab strip on top of the search bar.
    Top,
    /// Vertical tabs panel on the right side.
    Right,
}

impl Default for TabPlacement {
    fn default() -> Self {
        Self::Left
    }
}

/// Built-in dark/black surface color presets for the browser chrome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfacePreset {
    Obsidian,
    Amoled,
    Midnight,
    Graphite,
    Custom,
}

impl Default for SurfacePreset {
    fn default() -> Self {
        Self::Obsidian
    }
}

impl SurfacePreset {
    pub fn bg_hex(&self, custom: &str) -> String {
        match self {
            Self::Obsidian => "#07070a".to_string(),
            Self::Amoled => "#000000".to_string(),
            Self::Midnight => "#090f1d".to_string(),
            Self::Graphite => "#13151a".to_string(),
            Self::Custom => {
                if custom.starts_with('#') && custom.len() == 7 {
                    custom.to_string()
                } else {
                    "#07070a".to_string()
                }
            }
        }
    }
}

/// A site pinned to the top of the tab sidebar.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PinnedSite {
    pub title: String,
    pub url: String,
    #[serde(default)]
    pub favicon: String,
}

/// A named group of tabs, like a Zen workspace.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Workspace {
    pub id: u32,
    pub name: String,
    /// Accent color while this workspace is open; empty uses the browser's accent.
    #[serde(default)]
    pub color: String,
}

/// Persistent user-customizable appearance & layout configuration for the browser chrome.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BrowserAppearance {
    #[serde(default)]
    pub tab_placement: TabPlacement,
    #[serde(default = "default_sidebar_width")]
    pub sidebar_width: i32,
    #[serde(default)]
    pub sidebar_collapsed: bool,
    #[serde(default)]
    pub surface_preset: SurfacePreset,
    #[serde(default = "default_bg")]
    pub custom_bg: String,
    #[serde(default = "default_accent")]
    pub accent_color: String,
    #[serde(default = "default_radius")]
    pub corner_radius: i32,
    #[serde(default)]
    pub compact_mode: bool,
    #[serde(default = "default_search_provider")]
    pub default_search_provider: String,
    /// `"dark"` or `"light"`.
    #[serde(default = "default_theme_mode")]
    pub theme_mode: String,
    /// Blurred desktop wallpaper behind the sidebar.
    #[serde(default)]
    pub glass: bool,
    /// Opacity of the whole window, in percent.
    #[serde(default = "full")]
    pub window_opacity: i32,
    /// Home page: `"simple"`, `"sites"` (pinned sites) or `"clock"` (clock and pinned sites).
    #[serde(default = "simple")]
    pub home_style: String,
    /// Show the blurred wallpaper behind the home page.
    #[serde(default)]
    pub home_wallpaper: bool,
    /// Minutes before a tab out of use is put to sleep; 0 for never.
    #[serde(default = "default_sleep")]
    pub sleep_minutes: u32,
    /// The welcome page's answer about Helium's online services, until the next start applies it.
    #[serde(default)]
    pub services: Option<bool>,
    /// Version of the default look, for a one-time switch to a new one.
    #[serde(default)]
    pub look: u32,
    /// One window: Chrome's toolbar and extension buttons beside the NovaRust sidebar.
    #[serde(default = "yes")]
    pub merged_window: bool,
    /// `"sidebar"` puts the address bar above the tabs; `"top"` keeps a toolbar over the page.
    #[serde(default = "default_toolbar")]
    pub toolbar: String,
    /// Empty space around the page, in pixels.
    #[serde(default = "default_gap")]
    pub frame_gap: i32,
    /// Second color of the sidebar gradient; empty for a plain sidebar.
    #[serde(default)]
    pub sidebar_tint: String,
    /// User CSS for the sidebar, home and results pages.
    #[serde(default)]
    pub custom_css: String,
    #[serde(default = "yes")]
    pub restore_session: bool,
    #[serde(default = "default_workspaces")]
    pub workspaces: Vec<Workspace>,
    #[serde(default = "default_pins")]
    pub pinned_sites: Vec<PinnedSite>,
}

fn default_toolbar() -> String {
    "sidebar".to_string()
}

fn default_gap() -> i32 {
    8
}

fn full() -> i32 {
    100
}

fn simple() -> String {
    "simple".to_string()
}

fn yes() -> bool {
    true
}

fn default_workspaces() -> Vec<Workspace> {
    vec![Workspace {
        id: 1,
        name: "Main".to_string(),
        color: String::new(),
    }]
}

fn default_theme_mode() -> String {
    "dark".to_string()
}

fn default_pins() -> Vec<PinnedSite> {
    [("Google", "https://www.google.com"), ("YouTube", "https://www.youtube.com"), ("Pinterest", "https://www.pinterest.com")]
        .map(|(title, url)| PinnedSite {
            title: title.to_string(),
            url: format!("{url}/"),
            favicon: format!("{url}/favicon.ico"),
        })
        .to_vec()
}

/// Blends `percent` of `b` into `a`.
pub fn mix(a: &str, b: &str, percent: u32) -> String {
    let parse = |h: &str| u32::from_str_radix(h.trim_start_matches('#'), 16).unwrap_or(0);
    let (a, b) = (parse(a), parse(b));
    let channel = |shift: u32| {
        let (x, y) = ((a >> shift) & 0xFF, (b >> shift) & 0xFF);
        ((x * (100 - percent) + y * percent) / 100) << shift
    };
    format!("#{:06x}", channel(16) | channel(8) | channel(0))
}

fn is_hex_color(s: &str) -> bool {
    s.len() == 7 && s.starts_with('#') && s[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

fn default_sidebar_width() -> i32 {
    244
}
fn default_bg() -> String {
    "#07070a".to_string()
}
fn default_accent() -> String {
    "#38bdf8".to_string()
}
fn default_radius() -> i32 {
    10
}
fn default_search_provider() -> String {
    "metasearch".to_string()
}

impl Default for BrowserAppearance {
    fn default() -> Self {
        Self {
            tab_placement: TabPlacement::Left,
            sidebar_width: default_sidebar_width(),
            sidebar_collapsed: false,
            surface_preset: SurfacePreset::Custom,
            custom_bg: "#171615".to_string(),
            accent_color: "#f0917a".to_string(),
            corner_radius: default_radius(),
            compact_mode: false,
            default_search_provider: default_search_provider(),
            theme_mode: default_theme_mode(),
            glass: false,
            window_opacity: 100,
            home_style: simple(),
            home_wallpaper: false,
            sleep_minutes: default_sleep(),
            services: None,
            look: 2,
            merged_window: true,
            toolbar: default_toolbar(),
            frame_gap: default_gap(),
            sidebar_tint: String::new(),
            custom_css: String::new(),
            restore_session: true,
            workspaces: default_workspaces(),
            pinned_sites: default_pins(),
        }
    }
}

fn default_sleep() -> u32 {
    30
}

impl BrowserAppearance {
    pub fn sanitized(mut self) -> Self {
        if self.sleep_minutes > 0 {
            self.sleep_minutes = self.sleep_minutes.clamp(5, 24 * 60);
        }
        self.sidebar_width = self.sidebar_width.clamp(180, 340);
        self.corner_radius = self.corner_radius.clamp(4, 16);
        if self.default_search_provider != "google" {
            self.default_search_provider = "metasearch".to_string();
        }
        if self.look < 1 {
            self.look = 1;
            self.surface_preset = SurfacePreset::Custom;
            self.custom_bg = "#171615".to_string();
            self.accent_color = "#f0917a".to_string();
            self.sidebar_tint.clear();
            self.theme_mode = default_theme_mode();
        }
        if self.look < 2 {
            // "Top" used to hide the sidebar without showing tabs on top.
            self.look = 2;
            self.tab_placement = TabPlacement::Left;
            self.sidebar_collapsed = false;
        }
        self.window_opacity = self.window_opacity.clamp(70, 100);
        if !matches!(self.home_style.as_str(), "sites" | "clock") {
            self.home_style = simple();
        }
        if self.toolbar != "top" {
            self.toolbar = default_toolbar();
        }
        self.frame_gap = self.frame_gap.clamp(0, 16);
        if !is_hex_color(&self.sidebar_tint) {
            self.sidebar_tint.clear();
        }
        if self.custom_css.len() > 50_000 {
            self.custom_css.clear();
        }
        self.workspaces.retain(|w| w.id > 0);
        self.workspaces.truncate(9);
        for w in &mut self.workspaces {
            if !is_hex_color(&w.color) {
                w.color.clear();
            }
        }
        if self.workspaces.is_empty() {
            self.workspaces = default_workspaces();
        }
        if self.theme_mode != "light" {
            self.theme_mode = default_theme_mode();
        }
        self.pinned_sites
            .retain(|p| p.url.starts_with("https://") || p.url.starts_with("http://"));
        self.pinned_sites.truncate(12);
        if !is_hex_color(&self.accent_color) {
            self.accent_color = default_accent();
        }
        if !is_hex_color(&self.custom_bg) {
            self.custom_bg = default_bg();
        }
        self
    }

    /// Background of our own pages.
    pub fn page_hex(&self) -> String {
        if self.is_light() {
            "#ffffff".to_string()
        } else {
            self.surface_preset.bg_hex(&self.custom_bg)
        }
    }

    /// Color of the toolbar and sidebar.
    pub fn chrome_hex(&self) -> String {
        let glass = self.glass.then(crate::wallpaper::current).flatten();
        if self.is_light() {
            let tint = glass.map_or(self.accent_color.clone(), |w| w.color.clone());
            return mix("#eceef1", &tint, 7);
        }
        let base = match glass {
            Some(w) => mix(&w.color, "#000000", 62),
            None if self.sidebar_tint.is_empty() => self.page_hex(),
            None => mix(&self.page_hex(), &self.sidebar_tint, 26),
        };
        mix(&base, "#ffffff", 6)
    }

    pub fn is_light(&self) -> bool {
        self.theme_mode == "light"
    }

    /// Computes the resolved ARGB 32-bit color for CEF native window backgrounds (`0xAARRGGBB`).
    pub fn resolved_argb(&self) -> u32 {
        if self.is_light() {
            return 0xFFF3_F4F6;
        }
        let hex = self.surface_preset.bg_hex(&self.custom_bg);
        let stripped = hex.trim_start_matches('#');
        let rgb = u32::from_str_radix(stripped, 16).unwrap_or(0x07070A);
        0xFF00_0000 | rgb
    }

    /// Preferred pixel height for the top bar BrowserView depending on tab placement & density.
    pub fn topbar_height(&self) -> i32 {
        match (self.tab_placement, self.compact_mode) {
            (TabPlacement::Top, false) => 92,
            (TabPlacement::Top, true) => 82,
            (_, false) => 54,
            (_, true) => 46,
        }
    }

    /// Effective sidebar width (0 when in Top-tabs mode or collapsed).
    pub fn effective_sidebar_width(&self) -> i32 {
        if self.tab_placement == TabPlacement::Top || self.sidebar_collapsed {
            0
        } else {
            self.sidebar_width
        }
    }
}

/// Summary of an open browser tab synchronized to the Top Bar & Left/Right Tabs Panel.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TabSummary {
    pub id: u64,
    pub title: String,
    pub url: String,
    #[serde(default)]
    pub favicon: String,
    #[serde(default)]
    pub workspace: u32,
    #[serde(default)]
    pub bookmarked: bool,
    #[serde(default)]
    pub muted: bool,
    pub is_loading: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DownloadSummary {
    pub id: u32,
    pub name: String,
    pub path: String,
    /// 0–100, or -1 when the size is unknown.
    pub percent: i32,
    /// `"active"`, `"done"` or `"failed"`.
    pub state: String,
}

/// A site asking for the camera, location and so on.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PermissionSummary {
    pub id: u64,
    pub origin: String,
    pub wants: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SavedTab {
    pub url: String,
    pub title: String,
    pub favicon: String,
    pub workspace: u32,
}

/// Open tabs, saved so that the next start can bring them back.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Session {
    pub tabs: Vec<SavedTab>,
    pub active: usize,
}

/// Complete live snapshot streamed to all browser chrome panels via SSE (`/api/shell/events`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShellSnapshot {
    pub tabs: Vec<TabSummary>,
    pub active_tab_id: u64,
    pub appearance: BrowserAppearance,
    #[serde(default)]
    pub active_workspace: u32,
    /// Color of Chrome's toolbar in one-window mode, so the sidebar can match it.
    #[serde(default)]
    pub chrome_color: String,
    /// Running on Helium (`crates/ryoku`).
    #[serde(default)]
    pub engine: bool,
    /// Running in one-window mode.
    #[serde(default)]
    pub merged: bool,
    #[serde(default)]
    pub downloads: Vec<DownloadSummary>,
    #[serde(default)]
    pub permissions: Vec<PermissionSummary>,
}

/// Command sent from the HTML/JS Browser Shell (Top Bar, Left Panel, Settings) to the CEF UI thread.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ShellCommand {
    Navigate { input: String },
    NewTab { url: Option<String> },
    ActivateTab { id: u64 },
    CloseTab { id: u64 },
    CloseOtherTabs { id: u64 },
    DuplicateTab { id: u64 },
    /// Moves a tab in front of another one, or to the end.
    MoveTab { id: u64, before: Option<u64> },
    MoveTabToWorkspace { id: u64, workspace: u32 },
    SwitchWorkspace { id: u32 },
    /// Switches to the nth tab of the workspace; `None` for the last.
    SelectTab { index: Option<usize> },
    ToggleMute { id: u64 },
    ToggleBookmark,
    ToggleFullscreen,
    /// Shows the find box in the sidebar.
    OpenFind,
    Find { text: String, forward: bool, again: bool },
    StopFind,
    /// -1 zooms out, 1 zooms in, 0 resets.
    Zoom { step: i32 },
    Print,
    DevTools,
    AnswerPermission { id: u64, allow: bool },
    /// Opens a finished download, or its folder.
    OpenDownload { id: u32, folder: bool },
    CancelDownload { id: u32 },
    ClearDownloads,
    ReopenTab,
    /// Switches to the next (or previous) tab, wrapping around.
    CycleTab { back: bool },
    FocusOmnibox,
    /// Closes the browser and opens it again.
    Restart,
    /// Offers the browser to Windows as a default, and opens the Windows page where it is chosen.
    MakeDefault,
    /// Sent by the built-in extension: which tab Chrome shows, counted by age.
    ChromeActive { rank: usize, count: usize },
    /// Moves the window with the mouse (one-window mode has no title bar over the sidebar).
    DragWindow,
    /// Opens a full Chrome window (web store, extension icons) on the same profile.
    OpenChromeWindow { url: String },
    GoBack,
    GoForward,
    Reload,
    GoHome,
    ToggleSidebar,
    OpenPath { path: String },
    UpdateAppearance { appearance: BrowserAppearance },
}

type CommandHandler = Arc<dyn Fn(ShellCommand) + Send + Sync>;

/// Shared reactive state & command bus bridging the local Axum HTTP/SSE server
/// and the native CEF multi-tab window manager.
#[derive(Clone)]
pub struct ShellHub {
    snapshot: Arc<RwLock<ShellSnapshot>>,
    events_tx: broadcast::Sender<ShellSnapshot>,
    command_handler: Arc<RwLock<Option<CommandHandler>>>,
    appearance_path: Option<PathBuf>,
    history: Arc<RwLock<Option<HistoryStore>>>,
}

impl ShellHub {
    pub fn new(appearance_path: Option<PathBuf>) -> Self {
        let resolved_path = appearance_path.or_else(default_appearance_path);
        let appearance = resolved_path
            .as_deref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|txt| serde_json::from_str::<BrowserAppearance>(&txt).ok())
            .unwrap_or_default()
            .sanitized();

        let (events_tx, _) = broadcast::channel(64);
        let snapshot = ShellSnapshot {
            tabs: Vec::new(),
            active_tab_id: 0,
            appearance,
            active_workspace: 1,
            engine: false,
            merged: false,
            chrome_color: String::new(),
            downloads: Vec::new(),
            permissions: Vec::new(),
        };

        Self {
            snapshot: Arc::new(RwLock::new(snapshot)),
            events_tx,
            command_handler: Arc::new(RwLock::new(None)),
            appearance_path: resolved_path,
            history: Arc::default(),
        }
    }

    pub fn in_memory() -> Self {
        let (events_tx, _) = broadcast::channel(64);
        Self {
            snapshot: Arc::new(RwLock::new(ShellSnapshot {
                tabs: Vec::new(),
                active_tab_id: 0,
                appearance: BrowserAppearance::default(),
                active_workspace: 1,
            engine: false,
            merged: false,
            chrome_color: String::new(),
                downloads: Vec::new(),
                permissions: Vec::new(),
            })),
            events_tx,
            command_handler: Arc::new(RwLock::new(None)),
            appearance_path: None,
            history: Arc::default(),
        }
    }

    /// Registers the CEF UI-thread dispatcher invoked whenever the UI sends a [`ShellCommand`].
    pub fn set_command_handler<F>(&self, handler: F)
    where
        F: Fn(ShellCommand) + Send + Sync + 'static,
    {
        *self.command_handler.write().expect("handler lock") = Some(Arc::new(handler));
    }

    /// Dispatches a command to the CEF window controller (if attached).
    pub fn dispatch(&self, cmd: ShellCommand) {
        if let ShellCommand::UpdateAppearance { ref appearance } = cmd {
            let _ = self.save_appearance(appearance.clone());
        }

        if let Some(handler) = self.command_handler.read().expect("handler lock").clone() {
            handler(cmd);
        }
    }

    pub fn set_history(&self, store: HistoryStore) {
        *self.history.write().expect("history lock") = Some(store);
    }

    pub fn history(&self) -> Option<HistoryStore> {
        self.history.read().expect("history lock").clone()
    }

    fn session_path(&self) -> Option<PathBuf> {
        self.appearance_path
            .as_ref()
            .map(|p| p.with_file_name("session.json"))
    }

    pub fn load_session(&self) -> Session {
        self.session_path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn save_session(&self, session: &Session) {
        // Write then rename, so a crash never leaves half a file.
        if let (Some(path), Ok(json)) = (self.session_path(), serde_json::to_string(session)) {
            let tmp = path.with_extension("tmp");
            if std::fs::write(&tmp, json).is_ok() {
                let _ = std::fs::rename(tmp, path);
            }
        }
    }

    /// Applies a change to the snapshot and broadcasts it.
    pub fn update(&self, change: impl FnOnce(&mut ShellSnapshot)) {
        let snap = {
            let mut guard = self.snapshot.write().expect("snapshot lock");
            change(&mut guard);
            guard.clone()
        };
        let _ = self.events_tx.send(snap);
    }

    /// Updates the current tabs list and active tab ID, broadcasting to all connected shell panels.
    pub fn set_tabs(&self, tabs: Vec<TabSummary>, active_tab_id: u64) {
        let snap = {
            let mut guard = self.snapshot.write().expect("snapshot lock");
            guard.tabs = tabs;
            guard.active_tab_id = active_tab_id;
            guard.clone()
        };
        let _ = self.events_tx.send(snap);
    }

    /// Saves updated browser appearance settings to disk and broadcasts to all UI panels.
    pub fn save_appearance(&self, appearance: BrowserAppearance) -> std::io::Result<BrowserAppearance> {
        let clean = appearance.sanitized();
        if let Some(ref path) = self.appearance_path {
            save_json(path, &clean)?;
        }
        let snap = {
            let mut guard = self.snapshot.write().expect("snapshot lock");
            guard.appearance = clean.clone();
            guard.clone()
        };
        let _ = self.events_tx.send(snap);
        Ok(clean)
    }

    pub fn appearance(&self) -> BrowserAppearance {
        self.snapshot.read().expect("snapshot lock").appearance.clone()
    }

    pub fn snapshot(&self) -> ShellSnapshot {
        self.snapshot.read().expect("snapshot lock").clone()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<ShellSnapshot> {
        self.events_tx.subscribe()
    }
}

fn save_json(path: &Path, appearance: &BrowserAppearance) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(appearance)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
    std::fs::write(path, json)
}

fn default_appearance_path() -> Option<PathBuf> {
    directories::ProjectDirs::from("io", "novarust", "browser")
        .map(|d| d.config_dir().join("appearance.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appearance_computes_topbar_and_sidebar_geometry_cleanly() {
        let mut app = BrowserAppearance::default();
        assert_eq!(app.tab_placement, TabPlacement::Left);
        assert_eq!(app.topbar_height(), 54);
        assert_eq!(app.effective_sidebar_width(), 244);

        // Google / Chrome-like Top Tabs hides vertical sidebar and expands top bar
        app.tab_placement = TabPlacement::Top;
        assert_eq!(app.topbar_height(), 92);
        assert_eq!(app.effective_sidebar_width(), 0);
        assert_eq!(app.resolved_argb(), 0xFF17_1615);
    }
}
