use crate::omnibox;
use cef::*;
use metasearch::{
    BrowserAppearance, DownloadSummary, PermissionSummary, SavedTab, Session, ShellCommand, ShellHub,
    TabPlacement, TabSummary,
};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use tracing::{debug, info};

/// Runtime configuration passed into the CEF application callbacks.
#[derive(Clone)]
pub struct CefAppConfig {
    /// Base URL of the embedded local metasearch & browser-services server (`http://127.0.0.1:<port>`).
    pub metasearch_base_url: String,
    /// Initial URL opened in the first tab.
    pub initial_url: String,
    /// Unpacked Chrome extensions loaded automatically (includes Built-in Theme Studio + Local Vault).
    pub extension_dirs: Vec<PathBuf>,
    /// Shared reactive state & command bus connecting Settings and native browser chrome.
    pub shell_hub: ShellHub,
}

// ============================================================================
// Color & Palette Helpers (Live Pitch-Black Customizable Theme)
// ============================================================================

struct ChromePalette {
    surface: u32,
    topbar: u32,
    input: u32,
    button: u32,
    active_tab: u32,
    accent: u32,
    text_primary: u32,
    text_muted: u32,
    text_danger: u32,
}

pub(crate) fn parse_hex_argb(hex: &str, fallback: u32) -> u32 {
    let stripped = hex.trim().trim_start_matches('#');
    if stripped.len() == 6 {
        if let Ok(rgb) = u32::from_str_radix(stripped, 16) {
            return 0xFF00_0000 | rgb;
        }
    }
    fallback
}

fn lighten_argb(color: u32, delta: u8) -> u32 {
    let r = (((color >> 16) & 0xFF) as u8).saturating_add(delta) as u32;
    let g = (((color >> 8) & 0xFF) as u8).saturating_add(delta) as u32;
    let b = ((color & 0xFF) as u8).saturating_add(delta) as u32;
    0xFF00_0000 | (r << 16) | (g << 8) | b
}

impl ChromePalette {
    fn from_appearance(app: &BrowserAppearance) -> Self {
        let surface = app.resolved_argb();
        let accent = parse_hex_argb(&app.accent_color, 0xFF38_BDF8);
        let light = app.is_light();
        let raised = if light { 0xFFFF_FFFF } else { lighten_argb(surface, 18) };
        Self {
            surface,
            topbar: surface,
            input: raised,
            button: surface,
            active_tab: raised,
            accent,
            text_primary: if light { 0xFF_1A_1D_23 } else { 0xFF_EC_EE_F2 },
            text_muted: if light { 0xFF_5B_63_70 } else { 0xFF_9A_A3_B2 },
            text_danger: 0xFF_F8_71_71,
        }
    }
}

fn truncate_label(raw: &str, max_chars: usize) -> String {
    let clean = raw.trim();
    if clean.is_empty() {
        return "New Tab".to_string();
    }
    let count = clean.chars().count();
    if count <= max_chars {
        clean.to_string()
    } else {
        let mut out: String = clean.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

/// What the address bar shows: the query for our own search page, a short name for built-in
/// pages, and nothing for the home page.
fn format_display_url(url: &str, base_url: &str) -> String {
    let Some(rest) = url.strip_prefix(base_url) else {
        return url.to_string();
    };
    if rest.is_empty() || rest == "/" {
        return String::new();
    }
    if rest.starts_with("/search?") {
        if let Ok(parsed) = url::Url::parse(url) {
            if let Some((_, q)) = parsed.query_pairs().find(|(k, _)| k == "q") {
                return q.into_owned();
            }
        }
    }
    format!("ryoku://{}", rest.trim_start_matches('/'))
}

/// Turns address-bar input into an address; `None` for empty input.
pub(crate) fn resolve_target(raw: &str, base_url: &str, hub: &ShellHub) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
        let target = if let Some(rest) = trimmed
            .strip_prefix("ryoku://")
            .or_else(|| trimmed.strip_prefix("novarust://")) {
            let path = if rest.starts_with('/') {
                rest.to_string()
            } else {
                format!("/{rest}")
            };
            format!("{}{}", base_url, path)
        } else if let Some(rest) = trimmed
            .strip_prefix("!g ")
            .or_else(|| trimmed.strip_prefix("!G "))
        {
            format!(
                "https://www.google.com/search?q={}",
                urlencoding::encode(rest.trim())
            )
        } else {
            let appearance = hub.appearance();
            match omnibox::classify_input(trimmed) {
                omnibox::OmniboxTarget::Url(u) => u,
                omnibox::OmniboxTarget::SearchQuery(q) => {
                    if appearance.default_search_provider == "google" {
                        format!(
                            "https://www.google.com/search?q={}",
                            urlencoding::encode(&q)
                        )
                    } else {
                        omnibox::resolve_input(&q, base_url)
                    }
                }
            }
        };

    Some(target)
}

fn style_button(
    btn: &LabelButton,
    bg: u32,
    fg: u32,
    hover_fg: u32,
    font: &str,
    min_size: Option<Size>,
    alignment: HorizontalAlignment,
    tooltip: Option<&str>,
) {
    btn.set_background_color(bg);
    btn.set_enabled_text_colors(fg);
    btn.set_text_color(ButtonState::NORMAL, fg);
    btn.set_text_color(ButtonState::HOVERED, hover_fg);
    btn.set_text_color(ButtonState::PRESSED, hover_fg);
    btn.set_text_color(ButtonState::DISABLED, 0xFF_47_55_69);
    btn.set_font_list(Some(&CefString::from(font)));
    btn.set_horizontal_alignment(alignment);
    btn.set_ink_drop_enabled(1);
    if let Some(sz) = min_size {
        btn.set_minimum_size(Some(&sz));
    }
    if let Some(tip) = tooltip {
        btn.set_tooltip_text(Some(&CefString::from(tip)));
    }
}

// ============================================================================
// Non-Reentrant UI Event Bus (Eliminates RefCell Borrow Panics 100%)
// ============================================================================

#[derive(Clone)]
pub(crate) enum UiEvent {
    /// A tab opened or closed in a Chrome window.
    ChromeTabsChanged,
    Command(ShellCommand),
    SubmitOmnibox,
    TabAddress {
        tab_id: u64,
        url: String,
    },
    TabFavicon {
        tab_id: u64,
        favicon: String,
    },
    Fullscreen(bool),
    TabTitle {
        tab_id: u64,
        title: String,
    },
    TabLoading {
        tab_id: u64,
        is_loading: bool,
        can_back: bool,
        can_fwd: bool,
    },
}

static RESTART: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether to start again once the browser has closed.
pub fn restart_requested() -> bool {
    RESTART.load(Ordering::SeqCst)
}

pub(crate) fn request_restart() {
    RESTART.store(true, Ordering::SeqCst);
}

static PENDING_EVENTS: Mutex<VecDeque<UiEvent>> = Mutex::new(VecDeque::new());

thread_local! {
    static SHELL_CTRL: RefCell<Option<ShellController>> = const { RefCell::new(None) };
    static DRAINING_EVENTS: Cell<bool> = const { Cell::new(false) };
}

pub(crate) fn enqueue_ui_event(event: UiEvent) {
    if let Ok(mut q) = PENDING_EVENTS.lock() {
        q.push_back(event);
    }
    let mut task = DrainEventsTask::new();
    post_task(ThreadId::UI, Some(&mut task));
}

/// Schedules a [`ShellCommand`] from any background thread onto CEF's UI thread safely.
pub fn enqueue_shell_command(cmd: ShellCommand) {
    enqueue_ui_event(UiEvent::Command(cmd));
}

wrap_task! {
    struct DrainEventsTask {}

    impl Task {
        fn execute(&self) {
            if DRAINING_EVENTS.get() {
                return;
            }
            DRAINING_EVENTS.set(true);

            loop {
                let next_event = PENDING_EVENTS.lock().ok().and_then(|mut q| q.pop_front());
                let Some(ev) = next_event else {
                    break;
                };
                if crate::merged::process(&ev) {
                    continue;
                }
                // Works with or without the NovaRust window.
                if let UiEvent::Command(ShellCommand::OpenChromeWindow { ref url }) = ev {
                    open_chrome_window(url);
                    continue;
                }

                let mut busy = false;
                SHELL_CTRL.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(ref mut ctrl) = *guard {
                            ctrl.process_event(ev);
                        }
                    } else if let Ok(mut q) = PENDING_EVENTS.lock() {
                        q.push_front(ev);
                        busy = true;
                    }
                });
                // Try again from a fresh task rather than spinning here.
                if busy {
                    break;
                }
            }

            DRAINING_EVENTS.set(false);

            let has_more = PENDING_EVENTS
                .lock()
                .map(|q| !q.is_empty())
                .unwrap_or(false);
            if has_more {
                let mut task = DrainEventsTask::new();
                post_task(ThreadId::UI, Some(&mut task));
            }
        }
    }
}

// ============================================================================
// Native CEF Views Delegates (Pure BoxLayout + FillLayout, ZERO set_bounds!)
// ============================================================================

#[derive(Clone)]
enum ButtonAction {
    ToggleSidebar,
    GoBack,
    GoForward,
    Reload,
    NewTab(Option<String>),
    OpenPath(String),
    ActivateTab(u64),
    CloseTab(u64),
}

wrap_button_delegate! {
    struct ActionButtonDelegate {
        action: ButtonAction,
    }

    impl ViewDelegate {}

    impl ButtonDelegate {
        fn on_button_pressed(&self, _button: Option<&mut Button>) {
            match &self.action {
                ButtonAction::ToggleSidebar => {
                    enqueue_ui_event(UiEvent::Command(ShellCommand::ToggleSidebar));
                }
                ButtonAction::GoBack => {
                    enqueue_ui_event(UiEvent::Command(ShellCommand::GoBack));
                }
                ButtonAction::GoForward => {
                    enqueue_ui_event(UiEvent::Command(ShellCommand::GoForward));
                }
                ButtonAction::Reload => {
                    enqueue_ui_event(UiEvent::Command(ShellCommand::Reload));
                }
                ButtonAction::NewTab(url) => {
                    enqueue_ui_event(UiEvent::Command(ShellCommand::NewTab {
                        url: url.clone(),
                    }));
                }
                ButtonAction::OpenPath(path) => {
                    enqueue_ui_event(UiEvent::Command(ShellCommand::OpenPath {
                        path: path.clone(),
                    }));
                }
                ButtonAction::ActivateTab(id) => {
                    enqueue_ui_event(UiEvent::Command(ShellCommand::ActivateTab { id: *id }));
                }
                ButtonAction::CloseTab(id) => {
                    enqueue_ui_event(UiEvent::Command(ShellCommand::CloseTab { id: *id }));
                }
            }
        }
    }
}

fn make_action_button(label: &str, action: ButtonAction) -> LabelButton {
    let mut del = ActionButtonDelegate::new(action);
    label_button_create(Some(&mut del), Some(&CefString::from(label)))
        .expect("LabelButton must create")
}

/// Maps a key press to a browser shortcut.
pub(crate) fn shortcut_for(ev: &KeyEvent) -> Option<ShellCommand> {
    const SHIFT: u32 = 1 << 1;
    const CTRL: u32 = 1 << 2;
    const ALT: u32 = 1 << 3;
    let (shift, ctrl, alt) = (
        ev.modifiers & SHIFT != 0,
        ev.modifiers & CTRL != 0,
        ev.modifiers & ALT != 0,
    );
    let key = ev.windows_key_code;
    // Ctrl+Alt is AltGr on many keyboards, so it must reach the page as text input.
    match (ctrl, shift, alt) {
        (true, false, false) => match key {
            0x54 => Some(ShellCommand::NewTab { url: None }), // T
            0x57 => Some(ShellCommand::CloseTab { id: 0 }),   // W
            0x4C => Some(ShellCommand::FocusOmnibox),         // L
            0x52 => Some(ShellCommand::Reload),               // R
            0x44 => Some(ShellCommand::ToggleBookmark),       // D
            0x46 => Some(ShellCommand::OpenFind),             // F
            0x50 => Some(ShellCommand::Print),                // P
            0x48 => Some(ShellCommand::OpenPath {
                path: "/settings#history".to_string(),
            }), // H
            0x4A => Some(ShellCommand::OpenPath {
                path: "/settings#downloads".to_string(),
            }), // J
            0xBB | 0x6B => Some(ShellCommand::Zoom { step: 1 }),
            0xBD | 0x6D => Some(ShellCommand::Zoom { step: -1 }),
            0x30 | 0x60 => Some(ShellCommand::Zoom { step: 0 }),
            0x31..=0x38 => Some(ShellCommand::SelectTab {
                index: Some((key - 0x31) as usize),
            }),
            0x39 => Some(ShellCommand::SelectTab { index: None }),
            0x09 => Some(ShellCommand::CycleTab { back: false }),
            0xBC => Some(ShellCommand::OpenPath {
                path: "/settings".to_string(),
            }), // ,
            _ => None,
        },
        (true, true, false) => match key {
            0x54 => Some(ShellCommand::ReopenTab),     // T
            0x53 => Some(ShellCommand::ToggleSidebar), // S
            0x49 => Some(ShellCommand::DevTools),      // I
            0xBB => Some(ShellCommand::Zoom { step: 1 }),
            0x09 => Some(ShellCommand::CycleTab { back: true }),
            _ => None,
        },
        (false, false, true) => match key {
            0x25 => Some(ShellCommand::GoBack),
            0x27 => Some(ShellCommand::GoForward),
            _ => None,
        },
        (false, false, false) => match key {
            0x74 => Some(ShellCommand::Reload),           // F5
            0x7A => Some(ShellCommand::ToggleFullscreen), // F11
            0x7B => Some(ShellCommand::DevTools),         // F12
            _ => None,
        },
        _ => None,
    }
}

#[cfg(target_os = "windows")]
pub(crate) type OsEvent = cef::sys::MSG;
#[cfg(target_os = "linux")]
pub(crate) type OsEvent = cef::sys::XEvent;
#[cfg(target_os = "macos")]
pub(crate) type OsEvent = u8;

wrap_keyboard_handler! {
    struct ShortcutHandler;

    impl KeyboardHandler {
        fn on_pre_key_event(
            &self,
            _browser: Option<&mut Browser>,
            event: Option<&KeyEvent>,
            _os_event: Option<&mut OsEvent>,
            _is_keyboard_shortcut: Option<&mut ::std::os::raw::c_int>,
        ) -> ::std::os::raw::c_int {
            let Some(ev) = event else {
                return 0;
            };
            if ev.type_ != KeyEventType::RAWKEYDOWN {
                return 0;
            }
            match shortcut_for(ev) {
                Some(cmd) => {
                    enqueue_shell_command(cmd);
                    1
                }
                None => 0,
            }
        }
    }
}

wrap_textfield_delegate! {
    struct OmniboxTextfieldDelegate {}

    impl ViewDelegate {}

    impl TextfieldDelegate {
        fn on_key_event(
            &self,
            textfield: Option<&mut Textfield>,
            event: Option<&KeyEvent>,
        ) -> ::std::os::raw::c_int {
            let Some(ev) = event else {
                return 0;
            };
            if ev.type_ == KeyEventType::RAWKEYDOWN || ev.type_ == KeyEventType::KEYDOWN {
                if let Some(cmd) = shortcut_for(ev) {
                    enqueue_shell_command(cmd);
                    return 1;
                }
            }
            let is_enter = ev.windows_key_code == 13 || ev.character == 13;
            if !is_enter {
                return 0;
            }
            if ev.type_ == KeyEventType::RAWKEYDOWN || ev.type_ == KeyEventType::KEYDOWN {
                if let Some(tf) = textfield {
                    let input = CefString::from(&tf.text()).to_string();
                    enqueue_ui_event(UiEvent::Command(ShellCommand::Navigate { input }));
                } else {
                    enqueue_ui_event(UiEvent::SubmitOmnibox);
                }
                return 1;
            }
            if ev.type_ == KeyEventType::CHAR {
                return 1;
            }
            0
        }
    }
}

wrap_panel_delegate! {
    struct PlainPanelDelegate {}

    impl ViewDelegate {}

    impl PanelDelegate {}
}

// Panel delegate that reports live preferred/min/max dimensions to Chromium's native `BoxLayout`,
// eliminating manual `set_bounds()` calls and completely preventing layout feedback loops/flicker.
wrap_panel_delegate! {
    struct FixedSizePanelDelegate {
        pref_w: Arc<AtomicI32>,
        pref_h: Arc<AtomicI32>,
        max_w: Arc<AtomicI32>,
        max_h: Arc<AtomicI32>,
    }

    impl ViewDelegate {
        fn preferred_size(&self, _view: Option<&mut View>) -> Size {
            Size {
                width: self.pref_w.load(Ordering::Relaxed).max(1),
                height: self.pref_h.load(Ordering::Relaxed).max(1),
            }
        }

        fn minimum_size(&self, _view: Option<&mut View>) -> Size {
            Size {
                width: self.pref_w.load(Ordering::Relaxed).min(200).max(1),
                height: self.pref_h.load(Ordering::Relaxed).min(48).max(1),
            }
        }

        fn maximum_size(&self, _view: Option<&mut View>) -> Size {
            Size {
                width: self.max_w.load(Ordering::Relaxed).max(1),
                height: self.max_h.load(Ordering::Relaxed).max(1),
            }
        }
    }

    impl PanelDelegate {}
}

// ============================================================================
// UI-Thread Multi-Tab & Pure Native BoxLayout Shell Controller
// ============================================================================

struct TabEntry {
    id: u64,
    /// Created when the tab is first shown, so restored tabs cost nothing until used.
    view: Option<BrowserView>,
    workspace: u32,
    muted: bool,
    title: String,
    url: String,
    favicon: String,
    is_loading: bool,
    can_go_back: bool,
    can_go_forward: bool,
}

struct ShellController {
    base_url: String,
    shell_hub: ShellHub,
    window: Window,
    root_panel: Panel,
    body_panel: Panel,
    content_frame: Panel,
    content_panel: Panel,

    // Live atomic preferred dimensions read by Chromium's BoxLayout
    top_tabs_h: Arc<AtomicI32>,
    topbar_h: Arc<AtomicI32>,
    sidebar_w: Arc<AtomicI32>,

    // Native Horizontal Top Tab Strip (shown in Google/Chrome-like Top Tabs mode)
    top_tabs_panel: Panel,

    // Native Top Search & Navigation Bar
    topbar_panel: Panel,
    sidebar_toggle_btn: LabelButton,
    back_btn: LabelButton,
    fwd_btn: LabelButton,
    reload_btn: LabelButton,
    omnibox: Textfield,
    settings_btn: LabelButton,

    // Vertical tabs: an HTML page (`/shell/sidebar`) hosted in its own BrowserView
    sidebar_panel: Panel,
    sidebar_view: Option<BrowserView>,

    // Multi-Tab Web Content State (only 1 BrowserView visible inside FillLayout content_panel)
    tabs: Vec<TabEntry>,
    active_tab_id: u64,
    next_tab_id: u64,
    last_window_title: String,
    last_omnibox_text: String,
    closed_urls: Vec<String>,
    active_workspace: u32,
    last_in_workspace: HashMap<u32, u64>,
    bookmarks: HashSet<String>,
    fullscreen: bool,
    last_session: Session,
}

impl ShellController {
    fn sync_hub(&mut self) {
        let summaries: Vec<TabSummary> = self
            .tabs
            .iter()
            .map(|t| TabSummary {
                id: t.id,
                title: t.title.clone(),
                url: t.url.clone(),
                favicon: t.favicon.clone(),
                workspace: t.workspace,
                bookmarked: self.bookmarks.contains(&t.url),
                muted: t.muted,
                is_loading: t.is_loading,
                can_go_back: t.can_go_back,
                can_go_forward: t.can_go_forward,
            })
            .collect();

        if let Some(active) = self.tabs.iter().find(|t| t.id == self.active_tab_id) {
            let win_title = if active.title.is_empty() {
                "Ryoku".to_string()
            } else if active.title.contains("Ryoku") {
                active.title.clone()
            } else {
                format!("{} — Ryoku", active.title)
            };
            if win_title != self.last_window_title {
                self.last_window_title = win_title.clone();
                self.window
                    .set_title(Some(&CefString::from(win_title.as_str())));
            }
        }

        let session = Session {
            tabs: self
                .tabs
                .iter()
                .map(|t| SavedTab {
                    // Built-in pages move to a new port on every start.
                    url: match t.url.strip_prefix(&self.base_url) {
                        Some(path) => format!("novarust:{path}"),
                        None => t.url.clone(),
                    },
                    title: t.title.clone(),
                    favicon: t.favicon.clone(),
                    workspace: t.workspace,
                })
                .collect(),
            active: self
                .tabs
                .iter()
                .position(|t| t.id == self.active_tab_id)
                .unwrap_or(0),
        };
        if session != self.last_session {
            self.shell_hub.save_session(&session);
            self.last_session = session;
        }

        let (active, workspace) = (self.active_tab_id, self.active_workspace);
        self.shell_hub.update(|snap| {
            snap.tabs = summaries;
            snap.active_tab_id = active;
            snap.active_workspace = workspace;
        });
    }

    fn sync_nav_controls(&mut self, force_omnibox: bool) {
        let Some(active) = self.tabs.iter().find(|t| t.id == self.active_tab_id) else {
            return;
        };

        self.back_btn.set_enabled(i32::from(active.can_go_back));
        self.fwd_btn.set_enabled(i32::from(active.can_go_forward));
        let reload_txt = if active.is_loading { "✕" } else { "↻" };
        self.reload_btn.set_text(Some(&CefString::from(reload_txt)));

        if force_omnibox || self.omnibox.has_focus() == 0 {
            let display = format_display_url(&active.url, &self.base_url);
            if force_omnibox || display != self.last_omnibox_text {
                self.last_omnibox_text = display.clone();
                self.omnibox
                    .set_text(Some(&CefString::from(display.as_str())));
                let palette = ChromePalette::from_appearance(&self.shell_hub.appearance());
                self.omnibox.apply_text_color(palette.text_primary, None);
            }
        }
    }

    fn sync_active_tab_visibility(&self) {
        for tab in &self.tabs {
            let Some(ref view) = tab.view else {
                continue;
            };
            let tv = View::from(view);
            let should_show = i32::from(tab.id == self.active_tab_id);
            if tv.is_visible() != should_show {
                tv.set_visible(should_show);
            }
        }
        self.content_panel.invalidate_layout();
        self.content_panel.layout();
    }

    /// Rebuilds the horizontal tab strip. The sidebar updates itself from the shell event stream.
    fn rebuild_tab_widgets(&mut self) {
        let appearance = self.shell_hub.appearance();
        let palette = ChromePalette::from_appearance(&appearance);
        if appearance.tab_placement != TabPlacement::Top {
            return;
        }
        self.top_tabs_panel.remove_all_child_views();
        let top_h = if appearance.compact_mode { 28 } else { 30 };
        let top_settings = BoxLayoutSettings {
            size: std::mem::size_of::<BoxLayoutSettings>(),
            horizontal: 1,
            between_child_spacing: 5,
            inside_border_insets: Insets {
                top: 4,
                left: 8,
                bottom: 4,
                right: 8,
            },
            cross_axis_alignment: AxisAlignment::STRETCH,
            ..Default::default()
        };
        let top_layout = self.top_tabs_panel.set_to_box_layout(Some(&top_settings));
        self.top_tabs_panel.set_background_color(palette.surface);

        for tab in self.tabs.iter().filter(|t| t.workspace == self.active_workspace) {
            let is_active = tab.id == self.active_tab_id;
            let mut pill_del = PlainPanelDelegate::new();
            let pill = panel_create(Some(&mut pill_del)).expect("top tab pill");
            let pill_bg = if is_active {
                palette.active_tab
            } else {
                palette.button
            };
            pill.set_background_color(pill_bg);
            let pill_settings = BoxLayoutSettings {
                size: std::mem::size_of::<BoxLayoutSettings>(),
                horizontal: 1,
                between_child_spacing: 2,
                inside_border_insets: Insets {
                    top: 0,
                    left: 6,
                    bottom: 0,
                    right: 2,
                },
                cross_axis_alignment: AxisAlignment::STRETCH,
                ..Default::default()
            };
            let pill_layout = pill.set_to_box_layout(Some(&pill_settings));

            let label = truncate_label(&tab.title, 24);
            let tbtn = make_action_button(&label, ButtonAction::ActivateTab(tab.id));
            style_button(
                &tbtn,
                pill_bg,
                if is_active {
                    palette.text_primary
                } else {
                    palette.text_muted
                },
                palette.text_primary,
                "Segoe UI, Arial, 12px",
                Some(Size {
                    width: 80,
                    height: top_h,
                }),
                HorizontalAlignment::LEFT,
                Some(&tab.url),
            );

            let cbtn = make_action_button("×", ButtonAction::CloseTab(tab.id));
            style_button(
                &cbtn,
                pill_bg,
                palette.text_muted,
                palette.text_danger,
                "Segoe UI, Arial, 12px",
                Some(Size {
                    width: 24,
                    height: top_h,
                }),
                HorizontalAlignment::CENTER,
                Some("Close tab"),
            );

            let mut tv = View::from(&tbtn);
            let mut cv = View::from(&cbtn);
            pill.add_child_view(Some(&mut tv));
            pill.add_child_view(Some(&mut cv));
            if let Some(ref pl) = pill_layout {
                pl.set_flex_for_view(Some(&mut tv), 1);
            }

            let mut pv = View::from(&pill);
            self.top_tabs_panel.add_child_view(Some(&mut pv));
            if let Some(ref tl) = top_layout {
                tl.set_flex_for_view(Some(&mut pv), 1);
            }
        }

        let top_new_btn = make_action_button("+", ButtonAction::NewTab(None));
        style_button(
            &top_new_btn,
            palette.button,
            palette.text_muted,
            palette.text_primary,
            "Segoe UI, Arial, 14px",
            Some(Size {
                width: 32,
                height: top_h,
            }),
            HorizontalAlignment::CENTER,
            Some("New Tab"),
        );
        let mut tnv = View::from(&top_new_btn);
        self.top_tabs_panel.add_child_view(Some(&mut tnv));

        self.top_tabs_panel.invalidate_layout();
        self.top_tabs_panel.layout();
    }

    fn apply_palette(&self, appearance: &BrowserAppearance) {
        let p = ChromePalette::from_appearance(appearance);
        let compact = appearance.compact_mode;
        let btn_h = if compact { 28 } else { 32 };
        let icon_font = "Segoe UI, Arial, 14px";
        self.window.set_background_color(p.surface);
        self.root_panel.set_background_color(p.surface);
        self.body_panel.set_background_color(p.surface);
        self.content_frame.set_background_color(p.surface);
        self.content_panel.set_background_color(p.surface);
        self.top_tabs_panel.set_background_color(p.surface);
        self.topbar_panel.set_background_color(p.topbar);
        self.sidebar_panel.set_background_color(p.surface);

        style_button(
            &self.sidebar_toggle_btn,
            p.button,
            p.text_primary,
            p.accent,
            icon_font,
            Some(Size {
                width: 34,
                height: btn_h,
            }),
            HorizontalAlignment::CENTER,
            Some("Show or hide tabs (Ctrl+Shift+S)"),
        );
        for (btn, tip) in [
            (&self.back_btn, "Back"),
            (&self.fwd_btn, "Forward"),
            (&self.reload_btn, "Reload / Stop"),
            (&self.settings_btn, "Settings (Ctrl+,)"),
        ] {
            style_button(
                btn,
                p.button,
                p.text_muted,
                p.accent,
                icon_font,
                Some(Size {
                    width: 32,
                    height: btn_h,
                }),
                HorizontalAlignment::CENTER,
                Some(tip),
            );
        }

        self.omnibox.set_background_color(p.input);
        self.omnibox.apply_text_color(p.text_primary, None);
        self.omnibox
            .set_font_list(Some(&CefString::from("Segoe UI, Arial, 13px")));
        let placeholder = if appearance.default_search_provider == "google" {
            "Search Google or enter address"
        } else {
            "Search or enter address"
        };
        self.omnibox
            .set_placeholder_text(Some(&CefString::from(placeholder)));

    }

    /// Updates BoxLayout visibility, sidebar side (Left / Right / Top), and dimensions in one atomic pass.
    fn apply_layout_mode(&self, appearance: &BrowserAppearance) {
        let is_top_tabs = appearance.tab_placement == TabPlacement::Top && !self.fullscreen;
        let show_sidebar = appearance.tab_placement != TabPlacement::Top
            && !appearance.sidebar_collapsed
            && !self.fullscreen;
        let show_topbar =
            !self.fullscreen && (is_top_tabs || !show_sidebar || appearance.toolbar == "top");

        let strip_h = if appearance.compact_mode { 34 } else { 38 };
        let bar_h = if appearance.compact_mode { 42 } else { 48 };
        let side_w = appearance.sidebar_width.clamp(180, 340);

        self.top_tabs_h.store(strip_h, Ordering::Relaxed);
        self.topbar_h.store(bar_h, Ordering::Relaxed);
        self.sidebar_w.store(side_w, Ordering::Relaxed);

        let gap = if self.fullscreen { 0 } else { appearance.frame_gap };
        let right = appearance.tab_placement == TabPlacement::Right;
        let frame = BoxLayoutSettings {
            size: std::mem::size_of::<BoxLayoutSettings>(),
            horizontal: 0,
            inside_border_insets: Insets {
                top: if show_topbar { 0 } else { gap },
                left: if show_sidebar && !right { 0 } else { gap },
                bottom: gap,
                right: if show_sidebar && right { 0 } else { gap },
            },
            cross_axis_alignment: AxisAlignment::STRETCH,
            ..Default::default()
        };
        if let Some(layout) = self.content_frame.set_to_box_layout(Some(&frame)) {
            let mut v = View::from(&self.content_panel);
            layout.set_flex_for_view(Some(&mut v), 1);
        }

        View::from(&self.topbar_panel).set_visible(i32::from(show_topbar));
        View::from(&self.top_tabs_panel).set_visible(i32::from(is_top_tabs));
        View::from(&self.sidebar_toggle_btn).set_visible(i32::from(!is_top_tabs));

        let mut sidebar_v = View::from(&self.sidebar_panel);
        sidebar_v.set_visible(i32::from(show_sidebar));
        if show_sidebar {
            let target_idx = if appearance.tab_placement == TabPlacement::Right {
                1
            } else {
                0
            };
            self.body_panel
                .reorder_child_view(Some(&mut sidebar_v), target_idx);
        }

        self.top_tabs_panel.invalidate_layout();
        self.topbar_panel.invalidate_layout();
        self.sidebar_panel.invalidate_layout();
        self.content_frame.invalidate_layout();
        self.body_panel.invalidate_layout();
        self.root_panel.invalidate_layout();
        self.window.layout();
    }

    fn add_tab_entry(&mut self, url: String, title: String, favicon: String, workspace: u32) -> u64 {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        self.tabs.push(TabEntry {
            id,
            view: None,
            workspace,
            muted: false,
            title,
            url,
            favicon,
            is_loading: false,
            can_go_back: false,
            can_go_forward: false,
        });
        id
    }

    fn create_tab(&mut self, url: String) {
        let id = self.add_tab_entry(url, "New Tab".to_string(), String::new(), self.active_workspace);
        self.activate_tab(id);
    }

    /// Reopens the tabs of the last session. Returns false if there were none.
    fn restore_session(&mut self) -> bool {
        let saved = self.shell_hub.load_session();
        let spaces = self.shell_hub.appearance().workspaces;
        let mut active = None;
        for (i, tab) in saved.tabs.into_iter().enumerate() {
            let url = match tab.url.strip_prefix("novarust:") {
                Some(path) => format!("{}{path}", self.base_url),
                None if tab.url.starts_with("http://") || tab.url.starts_with("https://") => tab.url,
                None => continue,
            };
            let workspace = if spaces.iter().any(|w| w.id == tab.workspace) {
                tab.workspace
            } else {
                spaces[0].id
            };
            let id = self.add_tab_entry(url, tab.title, tab.favicon, workspace);
            if i == saved.active || active.is_none() {
                active = Some(id);
            }
        }
        match active {
            Some(id) => {
                self.activate_tab(id);
                true
            }
            None => false,
        }
    }

    /// Creates the page of a tab that has none yet.
    fn ensure_view(&mut self, id: u64) {
        let Some(pos) = self.tabs.iter().position(|t| t.id == id && t.view.is_none()) else {
            return;
        };
        let mut client = TabWebClient::new(id, Arc::new(self.base_url.clone()));
        let mut settings = BrowserSettings::default();
        settings.background_color = self.shell_hub.appearance().resolved_argb();
        let mut delegate = AlloyBrowserViewDelegate::new();
        let view = browser_view_create(
            Some(&mut client),
            Some(&CefString::from(self.tabs[pos].url.as_str())),
            Some(&settings),
            None,
            None,
            Some(&mut delegate),
        );
        if let Some(ref bv) = view {
            let mut v = View::from(bv);
            self.content_panel.add_child_view(Some(&mut v));
        }
        self.tabs[pos].is_loading = view.is_some();
        self.tabs[pos].view = view;
    }

    fn activate_tab(&mut self, id: u64) {
        let Some(workspace) = self.tabs.iter().find(|t| t.id == id).map(|t| t.workspace) else {
            return;
        };
        self.ensure_view(id);
        self.active_tab_id = id;
        self.active_workspace = workspace;
        self.last_in_workspace.insert(workspace, id);
        self.load_bookmarks();
        self.sync_active_tab_visibility();
        if let Some(view) = self.tabs.iter().find(|t| t.id == id).and_then(|t| t.view.as_ref()) {
            View::from(view).request_focus();
        }
        self.rebuild_tab_widgets();
        self.sync_nav_controls(true);
        self.sync_hub();
    }

    fn load_bookmarks(&mut self) {
        if let Some(list) = self
            .shell_hub
            .history()
            .and_then(|h| h.search("", true, 10_000).ok())
        {
            self.bookmarks = list.into_iter().map(|e| e.url).collect();
        }
    }

    /// Tabs of the open workspace, in order.
    fn workspace_tabs(&self) -> Vec<u64> {
        self.tabs
            .iter()
            .filter(|t| t.workspace == self.active_workspace)
            .map(|t| t.id)
            .collect()
    }

    fn switch_workspace(&mut self, workspace: u32) {
        let spaces = self.shell_hub.appearance().workspaces;
        if !spaces.iter().any(|w| w.id == workspace) {
            return;
        }
        self.active_workspace = workspace;
        let tabs = self.workspace_tabs();
        let last = self.last_in_workspace.get(&workspace).copied();
        match last.filter(|id| tabs.contains(id)).or(tabs.first().copied()) {
            Some(id) => self.activate_tab(id),
            None => self.create_tab(format!("{}/", self.base_url)),
        }
    }

    /// Moves tabs of deleted workspaces into the first one.
    fn rehome_tabs(&mut self, appearance: &BrowserAppearance) {
        let known = |id: u32| appearance.workspaces.iter().any(|w| w.id == id);
        let first = appearance.workspaces.first().map_or(1, |w| w.id);
        for tab in &mut self.tabs {
            if !known(tab.workspace) {
                tab.workspace = first;
            }
        }
        if !known(self.active_workspace) {
            self.active_workspace = first;
        }
    }

    /// Closes a tab; id 0 means the active one.
    fn close_tab(&mut self, id: u64) {
        let id = if id == 0 { self.active_tab_id } else { id };
        let Some(pos) = self.tabs.iter().position(|t| t.id == id) else {
            return;
        };
        let place = self.workspace_tabs().iter().position(|t| *t == id);

        let removed = self.tabs.remove(pos);
        self.closed_urls.push(removed.url.clone());
        if self.closed_urls.len() > 25 {
            self.closed_urls.remove(0);
        }
        if let Some(ref bv) = removed.view {
            let mut view = View::from(bv);
            self.content_panel.remove_child_view(Some(&mut view));
            if let Some(host) = bv.browser().and_then(|b| b.host()) {
                host.close_browser(1);
            }
        }

        if self.active_tab_id != id {
            self.rebuild_tab_widgets();
            self.sync_hub();
            return;
        }
        let rest = self.workspace_tabs();
        match place.and_then(|p| rest.get(p).or(rest.last())) {
            Some(next) => self.activate_tab(*next),
            None => self.create_tab(format!("{}/", self.base_url)),
        }
    }

    fn run_in_sidebar(&self, code: &str) {
        let Some(ref view) = self.sidebar_view else {
            return;
        };
        View::from(view).request_focus();
        if let Some(frame) = view.browser().and_then(|b| b.main_frame()) {
            frame.execute_java_script(Some(&CefString::from(code)), None, 0);
        }
    }

    fn set_fullscreen(&mut self, on: bool) {
        if self.fullscreen == on {
            return;
        }
        self.fullscreen = on;
        self.window.set_fullscreen(i32::from(on));
        self.apply_layout_mode(&self.shell_hub.appearance());
    }

    fn active_browser(&self) -> Option<Browser> {
        self.tabs
            .iter()
            .find(|t| t.id == self.active_tab_id)
            .and_then(|t| t.view.as_ref())
            .and_then(|v| v.browser())
    }

    fn navigate_active(&mut self, raw_input: &str) {
        let Some(url) = resolve_target(raw_input, &self.base_url, &self.shell_hub) else {
            return;
        };
        if let Some(frame) = self.active_browser().and_then(|b| b.main_frame()) {
            frame.load_url(Some(&CefString::from(url.as_str())));
        }
    }

    fn apply_appearance_live(&mut self, appearance: &BrowserAppearance) {
        self.apply_palette(appearance);
        self.rebuild_tab_widgets();
        self.apply_layout_mode(appearance);
        self.sync_hub();
    }

    fn handle_command(&mut self, cmd: ShellCommand) {
        match cmd {
            ShellCommand::Navigate { input } => self.navigate_active(&input),
            ShellCommand::NewTab { url } => {
                let target = url.unwrap_or_else(|| format!("{}/", self.base_url));
                self.create_tab(target);
            }
            ShellCommand::ActivateTab { id } => self.activate_tab(id),
            ShellCommand::CloseTab { id } => self.close_tab(id),
            ShellCommand::CloseOtherTabs { id } => {
                if self.tabs.iter().any(|t| t.id == id) {
                    self.activate_tab(id);
                    let mut others = self.workspace_tabs();
                    others.retain(|t| *t != id);
                    for other in others {
                        self.close_tab(other);
                    }
                }
            }
            ShellCommand::DuplicateTab { id } => {
                let url = self.tabs.iter().find(|t| t.id == id).map(|t| t.url.clone());
                if let Some(url) = url {
                    self.create_tab(url);
                }
            }
            ShellCommand::MoveTab { id, before } => {
                if let Some(from) = self.tabs.iter().position(|t| t.id == id) {
                    let tab = self.tabs.remove(from);
                    let to = before
                        .and_then(|b| self.tabs.iter().position(|t| t.id == b))
                        .unwrap_or(self.tabs.len());
                    self.tabs.insert(to, tab);
                    self.rebuild_tab_widgets();
                    self.sync_hub();
                }
            }
            ShellCommand::MoveTabToWorkspace { id, workspace } => {
                let known = self.shell_hub.appearance().workspaces.iter().any(|w| w.id == workspace);
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id && known) {
                    let from = std::mem::replace(&mut tab.workspace, workspace);
                    self.last_in_workspace.insert(workspace, id);
                    if id == self.active_tab_id {
                        self.last_in_workspace.remove(&from);
                        self.switch_workspace(from);
                    } else {
                        self.rebuild_tab_widgets();
                        self.sync_hub();
                    }
                }
            }
            ShellCommand::SwitchWorkspace { id } => self.switch_workspace(id),
            ShellCommand::SelectTab { index } => {
                let tabs = self.workspace_tabs();
                let pick = index.map_or(tabs.last(), |i| tabs.get(i));
                if let Some(id) = pick {
                    self.activate_tab(*id);
                }
            }
            ShellCommand::ToggleMute { id } => {
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) {
                    let host = tab.view.as_ref().and_then(|v| v.browser()).and_then(|b| b.host());
                    if let Some(host) = host {
                        tab.muted = !tab.muted;
                        host.set_audio_muted(i32::from(tab.muted));
                        self.sync_hub();
                    }
                }
            }
            ShellCommand::ToggleBookmark => {
                let page = self
                    .tabs
                    .iter()
                    .find(|t| t.id == self.active_tab_id)
                    .filter(|t| !t.url.starts_with(&self.base_url));
                if let (Some(tab), Some(store)) = (page, self.shell_hub.history()) {
                    let on = !self.bookmarks.contains(&tab.url);
                    let _ = store.set_bookmark(&tab.url, &tab.title, on);
                    self.load_bookmarks();
                    self.sync_hub();
                }
            }
            ShellCommand::ToggleFullscreen => self.set_fullscreen(!self.fullscreen),
            ShellCommand::OpenFind => {
                let mut app = self.shell_hub.appearance();
                if app.sidebar_collapsed {
                    app.sidebar_collapsed = false;
                    let _ = self.shell_hub.save_appearance(app.clone());
                    self.apply_appearance_live(&app);
                }
                self.run_in_sidebar("window.openFind && openFind()");
            }
            ShellCommand::Find { text, forward, again } => {
                if let Some(host) = self.active_browser().and_then(|b| b.host()) {
                    let text = CefString::from(text.as_str());
                    host.find(Some(&text), i32::from(forward), 0, i32::from(again));
                }
            }
            ShellCommand::StopFind => {
                if let Some(host) = self.active_browser().and_then(|b| b.host()) {
                    host.stop_finding(1);
                }
            }
            ShellCommand::Zoom { step } => {
                if let Some(host) = self.active_browser().and_then(|b| b.host()) {
                    host.zoom(match step {
                        1 => ZoomCommand::IN,
                        -1 => ZoomCommand::OUT,
                        _ => ZoomCommand::RESET,
                    });
                }
            }
            ShellCommand::Print => {
                if let Some(host) = self.active_browser().and_then(|b| b.host()) {
                    host.print();
                }
            }
            ShellCommand::DevTools => {
                if let Some(host) = self.active_browser().and_then(|b| b.host()) {
                    host.show_dev_tools(None, None, None, None);
                }
            }
            ShellCommand::AnswerPermission { id, allow } => answer_permission(id, allow),
            ShellCommand::OpenDownload { id, folder } => {
                let item = self.shell_hub.snapshot().downloads.into_iter().find(|d| d.id == id);
                if let Some(d) = item.filter(|d| d.state == "done") {
                    open_path(&d.path, folder);
                }
            }
            ShellCommand::CancelDownload { id } => {
                let callback = DOWNLOADS.with(|d| d.borrow_mut().remove(&id));
                if let Some(cb) = callback {
                    cb.cancel();
                }
            }
            ShellCommand::ClearDownloads => {
                self.shell_hub.update(|s| s.downloads.retain(|d| d.state == "active"));
            }
            ShellCommand::ReopenTab => {
                if let Some(url) = self.closed_urls.pop() {
                    self.create_tab(url);
                }
            }
            ShellCommand::CycleTab { back } => {
                let tabs = self.workspace_tabs();
                if let Some(pos) = tabs.iter().position(|id| *id == self.active_tab_id) {
                    let step = if back { tabs.len() - 1 } else { 1 };
                    self.activate_tab(tabs[(pos + step) % tabs.len()]);
                }
            }
            // Handled before dispatch, in `DrainEventsTask`.
            ShellCommand::OpenChromeWindow { .. } => {}
            // The NovaRust window has a title bar of its own.
            ShellCommand::Restart => {
                request_restart();
                self.window.close();
            }
            ShellCommand::DragWindow | ShellCommand::ChromeActive { .. } => {}
            ShellCommand::FocusOmnibox => {
                let app = self.shell_hub.appearance();
                let in_sidebar = app.tab_placement != TabPlacement::Top
                    && !app.sidebar_collapsed
                    && app.toolbar != "top";
                if in_sidebar && !self.fullscreen {
                    self.run_in_sidebar("window.focusUrl && focusUrl()");
                    return;
                }
                self.omnibox.request_focus();
                self.omnibox.select_all(0);
            }
            ShellCommand::GoBack => {
                if let Some(b) = self.active_browser() {
                    b.go_back();
                }
            }
            ShellCommand::GoForward => {
                if let Some(b) = self.active_browser() {
                    b.go_forward();
                }
            }
            ShellCommand::Reload => {
                if let Some(b) = self.active_browser() {
                    if b.is_loading() != 0 {
                        b.stop_load();
                    } else {
                        b.reload();
                    }
                }
            }
            ShellCommand::GoHome => {
                let home = format!("{}/", self.base_url);
                self.navigate_active(&home);
            }
            ShellCommand::ToggleSidebar => {
                let mut app = self.shell_hub.appearance();
                app.sidebar_collapsed = !app.sidebar_collapsed;
                let _ = self.shell_hub.save_appearance(app.clone());
                self.apply_appearance_live(&app);
            }
            ShellCommand::OpenPath { path } => {
                let url = if path.starts_with("http://")
                    || path.starts_with("https://")
                    || path.starts_with("chrome://")
                {
                    path
                } else {
                    format!("{}{}", self.base_url, path)
                };
                if let Some(existing) = self.tabs.iter().find(|t| t.url == url) {
                    let id = existing.id;
                    self.activate_tab(id);
                } else {
                    self.create_tab(url);
                }
            }
            ShellCommand::UpdateAppearance { appearance } => {
                self.rehome_tabs(&appearance);
                self.apply_appearance_live(&appearance);
            }
        }
    }

    fn process_event(&mut self, ev: UiEvent) {
        match ev {
            UiEvent::ChromeTabsChanged => {}
            UiEvent::Command(cmd) => self.handle_command(cmd),
            UiEvent::SubmitOmnibox => {
                let input = CefString::from(&self.omnibox.text()).to_string();
                self.navigate_active(&input);
            }
            UiEvent::Fullscreen(on) => self.set_fullscreen(on),
            UiEvent::TabFavicon { tab_id, favicon } => {
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                    if tab.favicon != favicon {
                        tab.favicon = favicon;
                        self.sync_hub();
                    }
                }
            }
            UiEvent::TabAddress { tab_id, url } => {
                let mut changed = false;
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                    if tab.url != url {
                        let site = |u: &str| u.split('/').nth(2).map(str::to_string);
                        if site(&tab.url) != site(&url) {
                            tab.favicon.clear();
                        }
                        if !url.starts_with(&self.base_url) {
                            if let Some(h) = self.shell_hub.history() {
                                h.visit(&url, "");
                            }
                        }
                        tab.url = url;
                        changed = true;
                    }
                }
                if changed {
                    if tab_id == self.active_tab_id {
                        self.sync_nav_controls(false);
                    }
                    self.sync_hub();
                }
            }
            UiEvent::TabTitle { tab_id, title } => {
                let mut changed = false;
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                    if tab.title != title {
                        if !tab.url.starts_with(&self.base_url) {
                            if let Some(h) = self.shell_hub.history() {
                                h.visit(&tab.url, &title);
                            }
                        }
                        tab.title = title;
                        changed = true;
                    }
                }
                if changed {
                    self.rebuild_tab_widgets();
                    self.sync_hub();
                }
            }
            UiEvent::TabLoading {
                tab_id,
                is_loading,
                can_back,
                can_fwd,
            } => {
                let mut changed = false;
                let mut loading_flipped = false;
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                    if tab.is_loading != is_loading
                        || tab.can_go_back != can_back
                        || tab.can_go_forward != can_fwd
                    {
                        loading_flipped = tab.is_loading != is_loading;
                        tab.is_loading = is_loading;
                        tab.can_go_back = can_back;
                        tab.can_go_forward = can_fwd;
                        changed = true;
                    }
                }
                if changed {
                    if tab_id == self.active_tab_id {
                        self.sync_nav_controls(false);
                    }
                    if loading_flipped {
                        self.rebuild_tab_widgets();
                    }
                    self.sync_hub();
                }
            }
        }
    }
}

// ============================================================================
// Web Tab Handlers (Request, Display, Load, LifeSpan)
// ============================================================================

wrap_request_handler! {
    struct NovaRequestHandler {
        metasearch_base_url: Arc<String>,
    }

    impl RequestHandler {
        fn on_before_browse(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            request: Option<&mut Request>,
            _user_gesture: ::std::os::raw::c_int,
            _is_redirect: ::std::os::raw::c_int,
        ) -> ::std::os::raw::c_int {
            if let Some(req) = request {
                let raw_url = CefString::from(&req.url()).to_string();
                if let Some(query) = omnibox::extract_chrome_omnibox_fallback_query(&raw_url) {
                    let target = omnibox::resolve_input(&query, &self.metasearch_base_url);
                    debug!(query = %query, target = %target, "Redirecting fallback omnibox query to metasearch");
                    if let Some(f) = frame {
                        f.load_url(Some(&CefString::from(target.as_str())));
                        return 1;
                    }
                }
            }
            0
        }
    }
}

wrap_display_handler! {
    struct TabDisplayHandler {
        tab_id: u64,
    }

    impl DisplayHandler {
        fn on_address_change(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            url: Option<&CefString>,
        ) {
            let is_main = frame.map(|f| f.is_main() != 0).unwrap_or(true);
            if !is_main {
                return;
            }
            if let Some(u) = url {
                enqueue_ui_event(UiEvent::TabAddress {
                    tab_id: self.tab_id,
                    url: u.to_string(),
                });
            }
        }

        fn on_fullscreen_mode_change(
            &self,
            _browser: Option<&mut Browser>,
            fullscreen: ::std::os::raw::c_int,
        ) {
            enqueue_ui_event(UiEvent::Fullscreen(fullscreen != 0));
        }

        fn on_favicon_urlchange(
            &self,
            _browser: Option<&mut Browser>,
            icon_urls: Option<&mut CefStringList>,
        ) {
            let first = icon_urls.and_then(|l| std::mem::take(l).into_iter().next());
            if let Some(favicon) = first {
                enqueue_ui_event(UiEvent::TabFavicon {
                    tab_id: self.tab_id,
                    favicon,
                });
            }
        }

        fn on_title_change(&self, _browser: Option<&mut Browser>, title: Option<&CefString>) {
            if let Some(t) = title {
                enqueue_ui_event(UiEvent::TabTitle {
                    tab_id: self.tab_id,
                    title: t.to_string(),
                });
            }
        }
    }
}

wrap_load_handler! {
    struct TabLoadHandler {
        tab_id: u64,
    }

    impl LoadHandler {
        fn on_loading_state_change(
            &self,
            _browser: Option<&mut Browser>,
            is_loading: ::std::os::raw::c_int,
            can_go_back: ::std::os::raw::c_int,
            can_go_forward: ::std::os::raw::c_int,
        ) {
            enqueue_ui_event(UiEvent::TabLoading {
                tab_id: self.tab_id,
                is_loading: is_loading != 0,
                can_back: can_go_back != 0,
                can_fwd: can_go_forward != 0,
            });
        }
    }
}

wrap_life_span_handler! {
    struct TabLifeSpanHandler;

    impl LifeSpanHandler {
        fn on_before_popup(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _popup_id: ::std::os::raw::c_int,
            target_url: Option<&CefString>,
            _target_frame_name: Option<&CefString>,
            target_disposition: WindowOpenDisposition,
            user_gesture: ::std::os::raw::c_int,
            _popup_features: Option<&PopupFeatures>,
            _window_info: Option<&mut WindowInfo>,
            client: Option<&mut Option<Client>>,
            _settings: Option<&mut BrowserSettings>,
            _extra_info: Option<&mut Option<DictionaryValue>>,
            _no_javascript_access: Option<&mut ::std::os::raw::c_int>,
        ) -> ::std::os::raw::c_int {
            // Popups the user did not ask for (ads) are blocked.
            if user_gesture == 0 {
                return 1;
            }
            // Sign-in windows talk to the page that opened them, so they must be real popups.
            if target_disposition == WindowOpenDisposition::NEW_POPUP {
                if let Some(slot) = client {
                    *slot = Some(chrome_client());
                }
                return 0;
            }
            if let Some(u) = target_url {
                let url_str = u.to_string();
                if !url_str.is_empty() {
                    enqueue_shell_command(ShellCommand::NewTab {
                        url: Some(url_str),
                    });
                    return 1;
                }
            }
            0
        }
    }
}

wrap_client! {
    struct TabWebClient {
        tab_id: u64,
        metasearch_base_url: Arc<String>,
    }

    impl Client {
        fn request_handler(&self) -> Option<RequestHandler> {
            Some(NovaRequestHandler::new(self.metasearch_base_url.clone()))
        }

        fn display_handler(&self) -> Option<DisplayHandler> {
            Some(TabDisplayHandler::new(self.tab_id))
        }

        fn load_handler(&self) -> Option<LoadHandler> {
            Some(TabLoadHandler::new(self.tab_id))
        }

        fn life_span_handler(&self) -> Option<LifeSpanHandler> {
            Some(TabLifeSpanHandler::new())
        }

        fn download_handler(&self) -> Option<DownloadHandler> {
            Some(SaveHandler::new())
        }

        fn permission_handler(&self) -> Option<PermissionHandler> {
            Some(AskHandler::new())
        }

        fn context_menu_handler(&self) -> Option<ContextMenuHandler> {
            Some(PageMenu::new(self.metasearch_base_url.clone()))
        }

        fn keyboard_handler(&self) -> Option<KeyboardHandler> {
            Some(ShortcutHandler::new())
        }
    }
}

// ============================================================================
// Downloads, site permissions and the page menu
// ============================================================================

enum PermissionCallback {
    Media(MediaAccessCallback, u32),
    Prompt(PermissionPromptCallback, u64),
}

thread_local! {
    static HUB: RefCell<Option<ShellHub>> = const { RefCell::new(None) };
    static DOWNLOADS: RefCell<HashMap<u32, DownloadItemCallback>> = RefCell::new(HashMap::new());
    static PERMISSIONS: RefCell<HashMap<u64, (PermissionCallback, String)>> =
        RefCell::new(HashMap::new());
    /// Answers given since the browser started, by site and request.
    static ANSWERS: RefCell<HashMap<String, bool>> = RefCell::new(HashMap::new());
    static NEXT_PERMISSION: Cell<u64> = const { Cell::new(1) };
}

pub(crate) fn hub() -> Option<ShellHub> {
    HUB.with(|h| h.borrow().clone())
}

/// A path in the Downloads folder that does not exist yet.
fn download_path(suggested: &str) -> Option<PathBuf> {
    let dir = directories::UserDirs::new()?.download_dir()?.to_path_buf();
    let name = std::path::Path::new(suggested)
        .file_name()
        .map_or_else(|| "download".into(), |n| n.to_os_string());
    let first = dir.join(&name);
    if !first.exists() {
        return Some(first);
    }
    let stem = first.file_stem()?.to_string_lossy().into_owned();
    let ext = first
        .extension()
        .map_or(String::new(), |e| format!(".{}", e.to_string_lossy()));
    (1..1000)
        .map(|n| dir.join(format!("{stem} ({n}){ext}")))
        .find(|p| !p.exists())
}

/// Opens a downloaded file with its usual app, or shows it in its folder.
fn open_path(path: &str, folder: bool) {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        let mut cmd = std::process::Command::new("explorer.exe");
        if folder {
            cmd.raw_arg(format!("/select,\"{path}\""));
        } else {
            cmd.arg(path);
        }
        let _ = cmd.spawn();
    }
    #[cfg(not(target_os = "windows"))]
    {
        let p = std::path::Path::new(path);
        let target = if folder { p.parent().unwrap_or(p) } else { p };
        let _ = std::process::Command::new("xdg-open").arg(target).spawn();
    }
}

wrap_download_handler! {
    struct SaveHandler;

    impl DownloadHandler {
        fn can_download(
            &self,
            _browser: Option<&mut Browser>,
            _url: Option<&CefString>,
            _request_method: Option<&CefString>,
        ) -> ::std::os::raw::c_int {
            1
        }

        fn on_before_download(
            &self,
            _browser: Option<&mut Browser>,
            _download_item: Option<&mut DownloadItem>,
            suggested_name: Option<&CefString>,
            callback: Option<&mut BeforeDownloadCallback>,
        ) -> ::std::os::raw::c_int {
            let Some(cb) = callback else {
                return 0;
            };
            let name = suggested_name.map(|n| n.to_string()).unwrap_or_default();
            match download_path(&name) {
                Some(path) => {
                    let path = path.to_string_lossy();
                    cb.cont(Some(&CefString::from(path.as_ref())), 0);
                }
                // No Downloads folder: ask where to save.
                None => cb.cont(Some(&CefString::from(name.as_str())), 1),
            }
            1
        }

        fn on_download_updated(
            &self,
            _browser: Option<&mut Browser>,
            download_item: Option<&mut DownloadItem>,
            callback: Option<&mut DownloadItemCallback>,
        ) {
            let (Some(item), Some(hub)) = (download_item, hub()) else {
                return;
            };
            let path = CefString::from(&item.full_path()).to_string();
            if path.is_empty() {
                return; // Not started yet.
            }
            let id = item.id();
            let state = if item.is_complete() != 0 {
                "done"
            } else if item.is_canceled() != 0 || item.is_interrupted() != 0 {
                "failed"
            } else {
                "active"
            };
            DOWNLOADS.with(|d| {
                if state != "active" {
                    d.borrow_mut().remove(&id);
                } else if let Some(cb) = callback {
                    d.borrow_mut().insert(id, cb.clone());
                }
            });
            let now = DownloadSummary {
                id,
                name: std::path::Path::new(&path)
                    .file_name()
                    .map_or_else(|| path.clone(), |n| n.to_string_lossy().into_owned()),
                path,
                percent: item.percent_complete(),
                state: state.to_string(),
            };
            // This fires many times a second; only pass on visible changes.
            if hub.snapshot().downloads.iter().any(|d| *d == now) {
                return;
            }
            hub.update(|s| match s.downloads.iter_mut().find(|d| d.id == id) {
                Some(d) => *d = now,
                None => s.downloads.insert(0, now),
            });
        }
    }
}

/// Asks in the sidebar. Returns false when there is no sidebar to ask in.
fn ask_permission(origin: &str, wants: &str, callback: PermissionCallback) -> bool {
    let key = format!("{origin} {wants}");
    let Some(hub) = hub() else {
        return false;
    };
    if let Some(allow) = ANSWERS.with(|a| a.borrow().get(&key).copied()) {
        resolve_permission(callback, allow);
        return true;
    }
    let app = hub.appearance();
    if app.tab_placement == TabPlacement::Top {
        return false;
    }
    if app.sidebar_collapsed {
        enqueue_shell_command(ShellCommand::ToggleSidebar);
    }
    let id = NEXT_PERMISSION.get();
    NEXT_PERMISSION.set(id + 1);
    PERMISSIONS.with(|p| p.borrow_mut().insert(id, (callback, key)));
    let summary = PermissionSummary {
        id,
        origin: origin.trim_end_matches('/').to_string(),
        wants: wants.to_string(),
    };
    hub.update(|s| s.permissions.push(summary));
    true
}

fn resolve_permission(callback: PermissionCallback, allow: bool) {
    match callback {
        PermissionCallback::Media(cb, mask) if allow => cb.cont(mask),
        PermissionCallback::Media(cb, _) => cb.cancel(),
        PermissionCallback::Prompt(cb, _) => cb.cont(if allow {
            PermissionRequestResult::ACCEPT
        } else {
            PermissionRequestResult::DENY
        }),
    }
}

fn answer_permission(id: u64, allow: bool) {
    let entry = PERMISSIONS.with(|p| p.borrow_mut().remove(&id));
    if let Some(hub) = hub() {
        hub.update(|s| s.permissions.retain(|p| p.id != id));
    }
    if let Some((callback, key)) = entry {
        ANSWERS.with(|a| a.borrow_mut().insert(key, allow));
        resolve_permission(callback, allow);
    }
}

/// Joins the names of the requested permissions, by bit.
fn describe(mask: u32, names: &[(u32, &str)]) -> String {
    let list: Vec<&str> = names
        .iter()
        .filter(|(bit, _)| mask & bit != 0)
        .map(|(_, name)| *name)
        .collect();
    if list.is_empty() {
        "use a device feature".to_string()
    } else {
        list.join(" and ")
    }
}

wrap_permission_handler! {
    struct AskHandler;

    impl PermissionHandler {
        fn on_request_media_access_permission(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            requesting_origin: Option<&CefString>,
            requested_permissions: u32,
            callback: Option<&mut MediaAccessCallback>,
        ) -> ::std::os::raw::c_int {
            let (Some(origin), Some(cb)) = (requesting_origin, callback) else {
                return 0;
            };
            let wants = describe(
                requested_permissions,
                &[
                    (1, "use your microphone"),
                    (2, "use your camera"),
                    (4 | 8, "record your screen"),
                ],
            );
            let cb = PermissionCallback::Media(cb.clone(), requested_permissions);
            i32::from(ask_permission(&origin.to_string(), &wants, cb))
        }

        fn on_show_permission_prompt(
            &self,
            _browser: Option<&mut Browser>,
            prompt_id: u64,
            requesting_origin: Option<&CefString>,
            requested_permissions: u32,
            callback: Option<&mut PermissionPromptCallback>,
        ) -> ::std::os::raw::c_int {
            let (Some(origin), Some(cb)) = (requesting_origin, callback) else {
                return 0;
            };
            let wants = describe(
                requested_permissions,
                &[
                    (4, "use your camera"),
                    (16, "read your clipboard"),
                    (256, "know your location"),
                    (4_096, "use your microphone"),
                    (16_384, "download several files"),
                    (32_768, "send notifications"),
                    (67_108_864, "reach devices on your network"),
                ],
            );
            let cb = PermissionCallback::Prompt(cb.clone(), prompt_id);
            i32::from(ask_permission(&origin.to_string(), &wants, cb))
        }

        fn on_dismiss_permission_prompt(
            &self,
            _browser: Option<&mut Browser>,
            prompt_id: u64,
            _result: PermissionRequestResult,
        ) {
            let gone: Vec<u64> = PERMISSIONS.with(|p| {
                let mut map = p.borrow_mut();
                let ids: Vec<u64> = map
                    .iter()
                    .filter(|(_, (cb, _))| matches!(cb, PermissionCallback::Prompt(_, pid) if *pid == prompt_id))
                    .map(|(id, _)| *id)
                    .collect();
                ids.iter().for_each(|id| {
                    map.remove(id);
                });
                ids
            });
            if let Some(hub) = hub().filter(|_| !gone.is_empty()) {
                hub.update(|s| s.permissions.retain(|p| !gone.contains(&p.id)));
            }
        }
    }
}

const MENU_OPEN_LINK: i32 = 26_500;
const MENU_COPY_LINK: i32 = 26_501;
const MENU_OPEN_IMAGE: i32 = 26_502;
const MENU_SAVE_IMAGE: i32 = 26_503;
const MENU_SEARCH: i32 = 26_504;
const MENU_INSPECT: i32 = 26_505;

wrap_context_menu_handler! {
    struct PageMenu {
        base_url: Arc<String>,
    }

    impl ContextMenuHandler {
        fn on_before_context_menu(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            params: Option<&mut ContextMenuParams>,
            model: Option<&mut MenuModel>,
        ) {
            let (Some(p), Some(m)) = (params, model) else {
                return;
            };
            let add = |id: i32, text: &str| {
                m.add_item(id, Some(&CefString::from(text)));
            };
            m.add_separator();
            if !CefString::from(&p.link_url()).to_string().is_empty() {
                add(MENU_OPEN_LINK, "Open link in new tab");
                add(MENU_COPY_LINK, "Copy link address");
            }
            if p.has_image_contents() != 0 {
                add(MENU_OPEN_IMAGE, "Open image in new tab");
                add(MENU_SAVE_IMAGE, "Save image");
            }
            let selected = CefString::from(&p.selection_text()).to_string();
            if !selected.trim().is_empty() {
                let text = truncate_label(&selected, 24).replace('&', "&&");
                add(MENU_SEARCH, &format!("Search for \u{201c}{text}\u{201d}"));
            }
            add(MENU_INSPECT, "Inspect");
        }

        fn on_context_menu_command(
            &self,
            browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            params: Option<&mut ContextMenuParams>,
            command_id: ::std::os::raw::c_int,
            _event_flags: EventFlags,
        ) -> ::std::os::raw::c_int {
            let Some(p) = params else {
                return 0;
            };
            let new_tab = |url: String| enqueue_shell_command(ShellCommand::NewTab { url: Some(url) });
            match command_id {
                MENU_OPEN_LINK => new_tab(CefString::from(&p.link_url()).to_string()),
                MENU_COPY_LINK => {
                    let link = CefString::from(&p.link_url()).to_string();
                    if let Ok(mut clipboard) = arboard::Clipboard::new() {
                        let _ = clipboard.set_text(link);
                    }
                }
                MENU_OPEN_IMAGE => new_tab(CefString::from(&p.source_url()).to_string()),
                MENU_SAVE_IMAGE => {
                    if let Some(host) = browser.and_then(|b| b.host()) {
                        let url = CefString::from(&p.source_url()).to_string();
                        host.start_download(Some(&CefString::from(url.as_str())));
                    }
                }
                MENU_SEARCH => {
                    let text = CefString::from(&p.selection_text()).to_string();
                    let query = urlencoding::encode(text.trim()).into_owned();
                    new_tab(format!("{}/search?q={query}", self.base_url));
                }
                MENU_INSPECT => {
                    if let Some(host) = browser.and_then(|b| b.host()) {
                        let at = Point { x: p.xcoord(), y: p.ycoord() };
                        host.show_dev_tools(None, None, None, Some(&at));
                    }
                }
                _ => return 0,
            }
            1
        }
    }
}

// ============================================================================
// Full Chrome windows: the same profile with Chrome's own interface, which is what
// the web store and extension buttons need. CEF allows only one Chrome-style view per
// window, so the multi-tab NovaRust window itself has to stay Alloy style.
// ============================================================================

thread_local! {
    pub(crate) static CHROME_TABS: RefCell<Vec<Browser>> = const { RefCell::new(Vec::new()) };
    static QUIT_WHEN_EMPTY: Cell<bool> = const { Cell::new(false) };
    static CHROME_BASE_URL: RefCell<Arc<String>> = RefCell::new(Arc::new(String::new()));
}

fn chrome_client() -> Client {
    ChromeClient::new(CHROME_BASE_URL.with(|b| b.borrow().clone()))
}

pub(crate) fn open_chrome_window(url: &str) {
    let mut client = chrome_client();
    #[allow(unused_mut)]
    let mut info = WindowInfo {
        runtime_style: RuntimeStyle::CHROME,
        bounds: Rect { x: 110, y: 70, width: 1280, height: 840 },
        window_name: CefString::from("Ryoku"),
        ..Default::default()
    };
    #[cfg(target_os = "windows")]
    {
        // WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN | WS_CLIPSIBLINGS | WS_VISIBLE
        info.style = 0x00CF_0000 | 0x0200_0000 | 0x0400_0000 | 0x1000_0000;
    }
    let ok = browser_host_create_browser(
        Some(&info),
        Some(&mut client),
        Some(&CefString::from(url)),
        Some(&BrowserSettings::default()),
        None,
        None,
    );
    if ok == 0 {
        tracing::error!(url, "Chrome window could not be created");
    }
}

/// Ends the app, closing any Chrome windows first.
fn quit_app() {
    let open = CHROME_TABS.with(|t| t.borrow().clone());
    if open.is_empty() {
        quit_message_loop();
        return;
    }
    QUIT_WHEN_EMPTY.set(true);
    for browser in open {
        if let Some(host) = browser.host() {
            host.close_browser(1);
        }
    }
}

wrap_life_span_handler! {
    struct ChromeLifeSpan;

    impl LifeSpanHandler {
        fn on_after_created(&self, browser: Option<&mut Browser>) {
            if let Some(b) = browser {
                CHROME_TABS.with(|t| t.borrow_mut().push(b.clone()));
                enqueue_ui_event(UiEvent::ChromeTabsChanged);
            }
        }

        fn on_before_close(&self, browser: Option<&mut Browser>) {
            let Some(b) = browser else {
                return;
            };
            let id = b.identifier();
            let empty = CHROME_TABS.with(|t| {
                let mut tabs = t.borrow_mut();
                tabs.retain(|x| x.identifier() != id);
                tabs.is_empty()
            });
            if empty && crate::merged::active() {
                crate::merged::finish();
            } else if empty && QUIT_WHEN_EMPTY.get() {
                quit_message_loop();
            } else {
                enqueue_ui_event(UiEvent::ChromeTabsChanged);
            }
        }
    }
}

// One client serves all tabs of a Chrome window, so events carry the id of their browser.
wrap_display_handler! {
    struct ChromeDisplay;

    impl DisplayHandler {
        fn on_address_change(
            &self,
            browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            url: Option<&CefString>,
        ) {
            if let (Some(b), Some(u), true) = (browser, url, frame.is_some_and(|f| f.is_main() != 0)) {
                enqueue_ui_event(UiEvent::TabAddress {
                    tab_id: b.identifier() as u64,
                    url: u.to_string(),
                });
            }
        }

        fn on_title_change(&self, browser: Option<&mut Browser>, title: Option<&CefString>) {
            if let (Some(b), Some(t)) = (browser, title) {
                enqueue_ui_event(UiEvent::TabTitle {
                    tab_id: b.identifier() as u64,
                    title: t.to_string(),
                });
            }
        }

        fn on_favicon_urlchange(
            &self,
            browser: Option<&mut Browser>,
            icon_urls: Option<&mut CefStringList>,
        ) {
            let first = icon_urls.and_then(|l| std::mem::take(l).into_iter().next());
            if let (Some(b), Some(favicon)) = (browser, first) {
                enqueue_ui_event(UiEvent::TabFavicon {
                    tab_id: b.identifier() as u64,
                    favicon,
                });
            }
        }
    }
}

wrap_load_handler! {
    struct ChromeLoad;

    impl LoadHandler {
        fn on_loading_state_change(
            &self,
            browser: Option<&mut Browser>,
            is_loading: ::std::os::raw::c_int,
            can_go_back: ::std::os::raw::c_int,
            can_go_forward: ::std::os::raw::c_int,
        ) {
            if let Some(b) = browser {
                enqueue_ui_event(UiEvent::TabLoading {
                    tab_id: b.identifier() as u64,
                    is_loading: is_loading != 0,
                    can_back: can_go_back != 0,
                    can_fwd: can_go_forward != 0,
                });
            }
        }
    }
}

wrap_client! {
    struct ChromeClient {
        metasearch_base_url: Arc<String>,
    }

    impl Client {
        fn request_handler(&self) -> Option<RequestHandler> {
            Some(NovaRequestHandler::new(self.metasearch_base_url.clone()))
        }

        fn life_span_handler(&self) -> Option<LifeSpanHandler> {
            Some(ChromeLifeSpan::new())
        }

        fn display_handler(&self) -> Option<DisplayHandler> {
            crate::merged::active().then(ChromeDisplay::new)
        }

        fn load_handler(&self) -> Option<LoadHandler> {
            crate::merged::active().then(ChromeLoad::new)
        }

        fn keyboard_handler(&self) -> Option<KeyboardHandler> {
            crate::merged::active().then(crate::merged::MergedKeys::new)
        }
    }
}

wrap_context_menu_handler! {
    struct NoContextMenu;

    impl ContextMenuHandler {
        fn on_before_context_menu(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _params: Option<&mut ContextMenuParams>,
            model: Option<&mut MenuModel>,
        ) {
            if let Some(m) = model {
                m.clear();
            }
        }
    }
}

// Client for the sidebar page: it draws its own menu and shares the browser shortcuts.
wrap_client! {
    pub(crate) struct SidebarClient;

    impl Client {
        fn context_menu_handler(&self) -> Option<ContextMenuHandler> {
            Some(NoContextMenu::new())
        }

        fn life_span_handler(&self) -> Option<LifeSpanHandler> {
            Some(crate::merged::SidebarLifeSpan::new())
        }

        fn keyboard_handler(&self) -> Option<KeyboardHandler> {
            Some(ShortcutHandler::new())
        }
    }
}

wrap_browser_view_delegate! {
    struct AlloyBrowserViewDelegate {}

    impl ViewDelegate {}

    impl BrowserViewDelegate {
        fn browser_runtime_style(&self) -> RuntimeStyle {
            RuntimeStyle::ALLOY
        }

        fn delegate_for_popup_browser_view(
            &self,
            _browser_view: Option<&mut BrowserView>,
            _settings: Option<&BrowserSettings>,
            _client: Option<&mut Client>,
            is_devtools: ::std::os::raw::c_int,
        ) -> Option<BrowserViewDelegate> {
            (is_devtools == 0).then(AlloyBrowserViewDelegate::new)
        }
    }
}

// ============================================================================
// Top-Level Modern Window Delegate (Pure Native BoxLayout + FillLayout Shell)
// ============================================================================

wrap_window_delegate! {
    struct NovaWindowDelegate {
        config: Arc<CefAppConfig>,
    }

    impl ViewDelegate {}

    impl PanelDelegate {}

    impl WindowDelegate {
        fn on_window_created(&self, window: Option<&mut Window>) {
            let Some(window) = window else {
                return;
            };

            let appearance = self.config.shell_hub.appearance();
            let bg = appearance.resolved_argb();
            window.set_background_color(bg);
            window.set_title(Some(&CefString::from("Ryoku")));
            let _ = window.set_to_fill_layout();

            let top_tabs_h = Arc::new(AtomicI32::new(if appearance.compact_mode { 34 } else { 38 }));
            let topbar_h = Arc::new(AtomicI32::new(if appearance.compact_mode { 42 } else { 48 }));
            let sidebar_w = Arc::new(AtomicI32::new(appearance.sidebar_width.clamp(180, 340)));

            // Root vertical container: [TopTabStrip] + [TopBar] + [Body (flex=1)]
            let mut root_del = PlainPanelDelegate::new();
            let root_panel = panel_create(Some(&mut root_del)).expect("root Panel must create");
            root_panel.set_background_color(bg);
            let root_settings = BoxLayoutSettings {
                size: std::mem::size_of::<BoxLayoutSettings>(),
                horizontal: 0,
                between_child_spacing: 0,
                cross_axis_alignment: AxisAlignment::STRETCH,
                ..Default::default()
            };
            let root_layout = root_panel.set_to_box_layout(Some(&root_settings));

            // 1. Optional Horizontal Top Tab Strip Panel (for Google/Chrome-like Top Tabs mode)
            let mut top_tabs_del = FixedSizePanelDelegate::new(
                Arc::new(AtomicI32::new(400)),
                top_tabs_h.clone(),
                Arc::new(AtomicI32::new(10000)),
                top_tabs_h.clone(),
            );
            let top_tabs_panel =
                panel_create(Some(&mut top_tabs_del)).expect("top_tabs_panel must create");

            // 2. Native Top Search & Navigation Bar Panel
            let mut topbar_del = FixedSizePanelDelegate::new(
                Arc::new(AtomicI32::new(400)),
                topbar_h.clone(),
                Arc::new(AtomicI32::new(10000)),
                topbar_h.clone(),
            );
            let topbar_panel =
                panel_create(Some(&mut topbar_del)).expect("topbar_panel must create");
            let topbar_settings = BoxLayoutSettings {
                size: std::mem::size_of::<BoxLayoutSettings>(),
                horizontal: 1,
                between_child_spacing: 6,
                inside_border_insets: Insets {
                    top: 7,
                    left: 10,
                    bottom: 7,
                    right: 10,
                },
                cross_axis_alignment: AxisAlignment::STRETCH,
                ..Default::default()
            };
            let topbar_layout = topbar_panel.set_to_box_layout(Some(&topbar_settings));

            let sidebar_toggle_btn = make_action_button("◧", ButtonAction::ToggleSidebar);
            let back_btn = make_action_button("←", ButtonAction::GoBack);
            let fwd_btn = make_action_button("→", ButtonAction::GoForward);
            let reload_btn = make_action_button("↻", ButtonAction::Reload);

            let mut omnibox_del = OmniboxTextfieldDelegate::new();
            let omnibox =
                textfield_create(Some(&mut omnibox_del)).expect("omnibox Textfield must create");

            let settings_btn =
                make_action_button("⚙", ButtonAction::OpenPath("/settings".to_string()));

            for mut v in [
                View::from(&sidebar_toggle_btn),
                View::from(&back_btn),
                View::from(&fwd_btn),
                View::from(&reload_btn),
                View::from(&omnibox),
                View::from(&settings_btn),
            ] {
                topbar_panel.add_child_view(Some(&mut v));
            }
            if let Some(ref tl) = topbar_layout {
                let mut omni_v = View::from(&omnibox);
                tl.set_flex_for_view(Some(&mut omni_v), 1);
            }

            // 3. Body Horizontal Container: [Sidebar (fixed width)] + [Content (flex=1)]
            let mut body_del = PlainPanelDelegate::new();
            let body_panel = panel_create(Some(&mut body_del)).expect("body_panel must create");
            let body_settings = BoxLayoutSettings {
                size: std::mem::size_of::<BoxLayoutSettings>(),
                horizontal: 1,
                between_child_spacing: 0,
                cross_axis_alignment: AxisAlignment::STRETCH,
                ..Default::default()
            };
            let body_layout = body_panel.set_to_box_layout(Some(&body_settings));

            // 3a. Native Left / Right Vertical Tabs Panel
            let mut side_del = FixedSizePanelDelegate::new(
                sidebar_w.clone(),
                Arc::new(AtomicI32::new(400)),
                sidebar_w.clone(),
                Arc::new(AtomicI32::new(10000)),
            );
            let sidebar_panel =
                panel_create(Some(&mut side_del)).expect("sidebar_panel must create");
            let _ = sidebar_panel.set_to_fill_layout();
            let sidebar_view = {
                let mut client = SidebarClient::new();
                let url = format!("{}/shell/sidebar", self.config.metasearch_base_url);
                let mut settings = BrowserSettings::default();
                settings.background_color = bg;
                let mut delegate = AlloyBrowserViewDelegate::new();
                browser_view_create(
                    Some(&mut client),
                    Some(&CefString::from(url.as_str())),
                    Some(&settings),
                    None,
                    None,
                    Some(&mut delegate),
                )
            };
            if let Some(ref sv) = sidebar_view {
                let mut v = View::from(sv);
                sidebar_panel.add_child_view(Some(&mut v));
            }

            // 3b. Web Content FillLayout Panel (hosts real tab BrowserViews, only 1 visible at a time)
            let mut content_del = PlainPanelDelegate::new();
            let content_panel =
                panel_create(Some(&mut content_del)).expect("content_panel must create");
            let _ = content_panel.set_to_fill_layout();

            let mut frame_del = PlainPanelDelegate::new();
            let content_frame =
                panel_create(Some(&mut frame_del)).expect("content_frame must create");
            let mut inner_v = View::from(&content_panel);
            content_frame.add_child_view(Some(&mut inner_v));

            // Assemble Body Panel
            let mut sb_v = View::from(&sidebar_panel);
            let mut ct_v = View::from(&content_frame);
            body_panel.add_child_view(Some(&mut sb_v));
            body_panel.add_child_view(Some(&mut ct_v));
            if let Some(ref bl) = body_layout {
                bl.set_flex_for_view(Some(&mut ct_v), 1);
            }

            // Assemble Root Panel
            let mut tt_v = View::from(&top_tabs_panel);
            let mut tb_v = View::from(&topbar_panel);
            let mut bd_v = View::from(&body_panel);
            root_panel.add_child_view(Some(&mut tt_v));
            root_panel.add_child_view(Some(&mut tb_v));
            root_panel.add_child_view(Some(&mut bd_v));
            if let Some(ref rl) = root_layout {
                rl.set_flex_for_view(Some(&mut bd_v), 1);
            }

            let mut root_v = View::from(&root_panel);
            window.add_child_view(Some(&mut root_v));

            let mut controller = ShellController {
                base_url: self.config.metasearch_base_url.clone(),
                shell_hub: self.config.shell_hub.clone(),
                window: window.clone(),
                root_panel,
                body_panel,
                content_frame,
                content_panel,
                top_tabs_h,
                topbar_h,
                sidebar_w,
                top_tabs_panel,
                topbar_panel,
                sidebar_toggle_btn,
                back_btn,
                fwd_btn,
                reload_btn,
                omnibox,
                settings_btn,
                sidebar_panel,
                sidebar_view,
                tabs: Vec::new(),
                active_tab_id: 0,
                next_tab_id: 1,
                last_window_title: String::new(),
                last_omnibox_text: String::new(),
                closed_urls: Vec::new(),
                active_workspace: appearance.workspaces.first().map_or(1, |w| w.id),
                last_in_workspace: HashMap::new(),
                bookmarks: HashSet::new(),
                fullscreen: false,
                last_session: Session::default(),
            };

            controller.apply_palette(&appearance);
            // Set the layout first: pages must know their size when they are created.
            controller.apply_layout_mode(&appearance);
            let home = format!("{}/", self.config.metasearch_base_url);
            let restored = appearance.restore_session && controller.restore_session();
            if !restored || self.config.initial_url != home {
                controller.create_tab(self.config.initial_url.clone());
            }

            SHELL_CTRL.with(|cell| {
                *cell.borrow_mut() = Some(controller);
            });

            window.show();
            window.layout();

            SHELL_CTRL.with(|cell| {
                if let Ok(guard) = cell.try_borrow() {
                    if let Some(ref c) = *guard {
                        let tb = View::from(&c.topbar_panel).bounds();
                        let sb = View::from(&c.sidebar_panel).bounds();
                        let ct = View::from(&c.content_panel).bounds();
                        info!(
                            topbar = ?(tb.x, tb.y, tb.width, tb.height),
                            sidebar = ?(sb.x, sb.y, sb.width, sb.height),
                            content = ?(ct.x, ct.y, ct.width, ct.height),
                            "Modern pitch-black Native CEF Views NovaRust Browser window displayed"
                        );
                    }
                }
            });
        }

        fn on_window_destroyed(&self, _window: Option<&mut Window>) {
            SHELL_CTRL.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    *guard = None;
                }
            });
            info!("Main browser window closed; exiting CEF message loop");
            quit_app();
        }

        fn can_close(&self, _window: Option<&mut Window>) -> ::std::os::raw::c_int {
            1
        }

        fn initial_bounds(&self, _window: Option<&mut Window>) -> Rect {
            Rect {
                x: 70,
                y: 45,
                width: 1400,
                height: 880,
            }
        }

        fn window_runtime_style(&self) -> RuntimeStyle {
            RuntimeStyle::ALLOY
        }
    }
}

// ============================================================================
// BrowserProcessHandler & App
// ============================================================================

wrap_browser_process_handler! {
    struct NovaBrowserProcessHandler {
        config: Arc<CefAppConfig>,
    }

    impl BrowserProcessHandler {
        // Client for tabs that Chrome windows open by themselves.
        fn default_client(&self) -> Option<Client> {
            Some(chrome_client())
        }

        fn on_context_initialized(&self) {
            info!(url = %self.config.initial_url, "CEF context initialized with Native Views customizable shell");
            HUB.with(|h| *h.borrow_mut() = Some(self.config.shell_hub.clone()));
            CHROME_BASE_URL.with(|b| {
                *b.borrow_mut() = Arc::new(self.config.metasearch_base_url.clone());
            });
            self.config
                .shell_hub
                .set_command_handler(enqueue_shell_command);
            let classic = std::env::args().any(|a| a == "--classic" || a == "--novarust-window");
            if crate::merged::wanted(&self.config.shell_hub.appearance()) && !classic {
                crate::merged::start(
                    self.config.shell_hub.clone(),
                    &self.config.metasearch_base_url,
                    &self.config.initial_url,
                );
                return;
            }
            let mut win_delegate = NovaWindowDelegate::new(self.config.clone());
            let _window = window_create_top_level(Some(&mut win_delegate));
        }
    }
}

wrap_app! {
    pub struct NovaApp {
        config: Arc<CefAppConfig>,
    }

    impl App {
        fn on_before_command_line_processing(
            &self,
            _process_type: Option<&CefString>,
            command_line: Option<&mut CommandLine>,
        ) {
            let Some(cmd) = command_line else {
                return;
            };

            let ext_paths: Vec<String> = self
                .config
                .extension_dirs
                .iter()
                .filter(|p| p.exists())
                .map(|p| p.to_string_lossy().into_owned())
                .collect();

            if !ext_paths.is_empty() {
                let joined = ext_paths.join(",");
                cmd.append_switch_with_value(
                    Some(&CefString::from("load-extension")),
                    Some(&CefString::from(joined.as_str())),
                );
            }

            cmd.append_switch(Some(&CefString::from("enable-extensions")));
            // With Chrome's own toolbar the color scheme decides; this switch would override it.
            let look = self.config.shell_hub.appearance();
            let classic = std::env::args().any(|a| a == "--classic" || a == "--novarust-window");
            if !look.is_light() && (classic || !look.merged_window) {
                cmd.append_switch(Some(&CefString::from("force-dark-mode")));
            }
            cmd.append_switch_with_value(
                Some(&CefString::from("disable-features")),
                Some(&CefString::from("SkiaGraphite,DisableLoadExtensionCommandLineSwitch")),
            );

            #[cfg(target_os = "linux")]
            {
                cmd.append_switch_with_value(
                    Some(&CefString::from("ozone-platform-hint")),
                    Some(&CefString::from("auto")),
                );
                if std::env::var("NOVARUST_ENABLE_SANDBOX").as_deref() != Ok("1") {
                    cmd.append_switch(Some(&CefString::from("no-sandbox")));
                }
            }

            #[cfg(target_os = "windows")]
            {
                let force_gpu = std::env::var("NOVARUST_ENABLE_GPU").as_deref() == Ok("1");
                let force_no_gpu = std::env::var("NOVARUST_DISABLE_GPU").as_deref() == Ok("1");
                if force_no_gpu || (!force_gpu && has_legacy_intel_gpu()) {
                    cmd.append_switch(Some(&CefString::from("disable-gpu")));
                } else {
                    cmd.append_switch(Some(&CefString::from("disable-gpu-sandbox")));
                }
            }
        }

        fn browser_process_handler(&self) -> Option<BrowserProcessHandler> {
            Some(NovaBrowserProcessHandler::new(self.config.clone()))
        }
    }
}

#[cfg(target_os = "windows")]
fn has_legacy_intel_gpu() -> bool {
    #[repr(C)]
    struct DisplayDeviceW {
        cb: u32,
        device_name: [u16; 32],
        device_string: [u16; 128],
        state_flags: u32,
        device_id: [u16; 128],
        device_key: [u16; 128],
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn EnumDisplayDevicesW(
            lp_device: *const u16,
            i_dev_num: u32,
            lp_display_device: *mut DisplayDeviceW,
            dw_flags: u32,
        ) -> i32;
    }

    const DISPLAY_DEVICE_ACTIVE: u32 = 0x0000_0001;
    let mut found_modern_discrete = false;
    let mut found_legacy_intel = false;

    for idx in 0..8 {
        let mut dev = DisplayDeviceW {
            cb: std::mem::size_of::<DisplayDeviceW>() as u32,
            device_name: [0; 32],
            device_string: [0; 128],
            state_flags: 0,
            device_id: [0; 128],
            device_key: [0; 128],
        };
        let ok = unsafe { EnumDisplayDevicesW(std::ptr::null(), idx, &mut dev, 0) };
        if ok == 0 {
            break;
        }
        if (dev.state_flags & DISPLAY_DEVICE_ACTIVE) == 0 {
            continue;
        }
        let len = dev
            .device_string
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(dev.device_string.len());
        let name = String::from_utf16_lossy(&dev.device_string[..len]).to_ascii_lowercase();
        if name.contains("nvidia") || name.contains("radeon") || name.contains("arc") {
            found_modern_discrete = true;
        }
        if name.contains("microsoft basic")
            || (name.contains("intel")
                && (name.contains("hd graphics 2")
                    || name.contains("hd graphics 3")
                    || name.contains("hd graphics 4")
                    || name.contains("hd graphics 5000")
                    || name.contains("hd graphics 5100")
                    || name.contains("hd graphics 5200")
                    || name == "intel(r) hd graphics"))
        {
            found_legacy_intel = true;
        }
    }

    found_legacy_intel && !found_modern_discrete
}

// Minimal lightweight CEF App used when running as a CEF renderer/GPU/utility subprocess.
wrap_app! {
    pub struct SubprocessApp;

    impl App {}
}
