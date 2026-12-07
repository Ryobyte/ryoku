//! One-window mode: a real Chrome window (toolbar, extension buttons, web store) with the NovaRust
//! sidebar docked on top of Chrome's own vertical tab strip.
//!
//! CEF limits a Views window to a single Chrome-style page, so the Chrome window owns the tabs and
//! the sidebar steers them. The sidebar is an Alloy browser in a child window of the Chrome window.

use crate::cef_app::{
    enqueue_shell_command, hub, open_chrome_window, resolve_target, SidebarClient,
    UiEvent, CHROME_TABS,
};
use cef::*;
use metasearch::{BrowserAppearance, SavedTab, Session, ShellCommand, ShellHub, TabPlacement, TabSummary};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

/// Width of Chrome's vertical tab strip, in device-independent pixels.
const STRIP_WIDTH: i32 = 240;
const TICK_MS: i64 = 100;
/// Chrome's new-tab page, which the built-in extension fills with our home page.
const HOME: &str = "chrome://newtab/";
const IDC_NEW_TAB: i32 = 34014;
const IDC_RESTORE_TAB: i32 = 34028;

struct Tab {
    id: u64,
    title: String,
    url: String,
    favicon: String,
    is_loading: bool,
    can_go_back: bool,
    can_go_forward: bool,
    workspace: u32,
    muted: bool,
}

struct Merged {
    base_url: String,
    hub: ShellHub,
    /// Handle of the Chrome window that carries the sidebar; 0 until it exists.
    window: isize,
    sidebar_requested: bool,
    /// Last sidebar placement: width, height, visible.
    placed: (i32, i32, bool),
    ticks: u32,
    opacity: i32,
    /// The extension reports tab switches, so the window title need not be guessed from.
    told: bool,
    light: bool,
    /// Tabs were on top when the browser started; moving them takes a restart.
    top: bool,
    /// On the way out: leave the saved session alone.
    quitting: bool,
    tabs: Vec<Tab>,
    active: u64,
    /// Ignore the window title until then; it lags behind a tab switch.
    settle_until: Instant,
    /// Tabs we asked Chrome to open: address and workspace.
    pending: VecDeque<(String, u32)>,
    /// Tab position to show once a restored session has loaded.
    restore_active: Option<usize>,
    /// Still opening the tabs of the start-up queue.
    launching: bool,
    /// When tabs first went missing. Closing the window removes them all within moments, and that
    /// must neither overwrite the saved session nor open replacement tabs.
    missing_since: Option<Instant>,
    workspace: u32,
    last_in_workspace: HashMap<u32, u64>,
    last_session: Session,
    /// Tabs the sidebar has closed and no longer shows.
    closing: HashSet<u64>,
}

thread_local! {
    static STATE: RefCell<Option<Merged>> = const { RefCell::new(None) };
    static SIDEBAR: RefCell<Option<Browser>> = const { RefCell::new(None) };
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
}

/// Whether the browser is running in one-window mode.
pub(crate) fn active() -> bool {
    ACTIVE.get()
}

pub(crate) fn supported() -> bool {
    cfg!(target_os = "windows")
}

pub(crate) fn start(hub: ShellHub, base_url: &str, initial_url: &str) {
    let app = hub.appearance();
    let workspace = app.workspaces.first().map_or(1, |w| w.id);
    let home = format!("{base_url}/");
    let mut queue: VecDeque<(String, u32)> = VecDeque::new();
    let mut restore_active = None;
    if app.restore_session {
        let saved = hub.load_session();
        restore_active = Some(saved.active);
        for tab in saved.tabs {
            let known = app.workspaces.iter().any(|w| w.id == tab.workspace);
            let space = if known { tab.workspace } else { workspace };
            match tab.url.strip_prefix("novarust:") {
                Some(path) => {
                    // One copy of each built-in page per workspace is plenty.
                    let url = match path {
                        "" | "/" => HOME.to_string(),
                        path => format!("{base_url}{path}"),
                    };
                    if !queue.iter().any(|(u, s)| same_page(u, &url) && *s == space) {
                        queue.push_back((url, space));
                    }
                }
                None if tab.url.starts_with("http://") || tab.url.starts_with("https://") => {
                    queue.push_back((tab.url, space));
                }
                None => {}
            }
        }
    }
    if queue.is_empty() || initial_url != home {
        restore_active = None;
        let first = if initial_url == home { HOME } else { initial_url };
        queue.push_back((first.to_string(), workspace));
    }
    let first = queue[0].0.clone();
    hub.update(|s| s.merged = true);
    STATE.with(|s| {
        *s.borrow_mut() = Some(Merged {
            base_url: base_url.to_string(),
            hub,
            window: 0,
            sidebar_requested: false,
            placed: (0, 0, false),
            ticks: 0,
            opacity: 100,
            told: false,
            light: app.is_light(),
            top: app.tab_placement == TabPlacement::Top,
            quitting: false,
            tabs: Vec::new(),
            active: 0,
            settle_until: Instant::now() + Duration::from_secs(2),
            pending: queue,
            restore_active,
            launching: true,
            missing_since: None,
            workspace,
            last_in_workspace: HashMap::new(),
            last_session: Session::default(),
            closing: HashSet::new(),
        });
    });
    ACTIVE.set(true);
    open_chrome_window(&first);
    let mut task = Tick::new();
    post_delayed_task(ThreadId::UI, Some(&mut task), TICK_MS);
}

/// Handles an event in one-window mode. Returns false when that mode is off.
pub(crate) fn process(event: &UiEvent) -> bool {
    if !active() {
        return false;
    }
    STATE.with(|s| {
        if let Ok(mut guard) = s.try_borrow_mut() {
            if let Some(m) = guard.as_mut() {
                m.process(event);
            }
        }
    });
    true
}

/// Called when the last Chrome tab has closed: closes the sidebar, then ends the app.
pub(crate) fn finish() {
    STATE.with(|s| {
        if let Ok(mut guard) = s.try_borrow_mut() {
            *guard = None;
        }
    });
    let sidebar = SIDEBAR.with(|s| s.borrow().clone());
    match sidebar.and_then(|b| b.host()) {
        Some(host) => {
            host.close_browser(1);
            // In case the sidebar never reports back.
            let mut task = Quit::new();
            post_delayed_task(ThreadId::UI, Some(&mut task), 2_000);
        }
        None => quit_message_loop(),
    }
}

wrap_task! {
    struct Quit;

    impl Task {
        fn execute(&self) {
            quit_message_loop();
        }
    }
}

wrap_task! {
    struct Tick;

    impl Task {
        fn execute(&self) {
            let alive = STATE.with(|s| match s.try_borrow_mut() {
                Ok(mut guard) => match guard.as_mut() {
                    Some(m) => {
                        m.refresh();
                        m.follow_title();
                        m.place_sidebar();
                        m.match_chrome();
                        true
                    }
                    None => false,
                },
                Err(_) => true,
            });
            if alive {
                let mut task = Tick::new();
                post_delayed_task(ThreadId::UI, Some(&mut task), TICK_MS);
            }
        }
    }
}

wrap_life_span_handler! {
    pub(crate) struct SidebarLifeSpan;

    impl LifeSpanHandler {
        fn on_after_created(&self, browser: Option<&mut Browser>) {
            if active() {
                SIDEBAR.with(|s| *s.borrow_mut() = browser.map(|b| b.clone()));
            }
        }

        fn on_before_close(&self, _browser: Option<&mut Browser>) {
            if !active() {
                return;
            }
            SIDEBAR.with(|s| *s.borrow_mut() = None);
            let ending = STATE.with(|s| s.try_borrow().is_ok_and(|g| g.is_none()));
            if ending {
                quit_message_loop();
            }
        }
    }
}

fn same_page(a: &str, b: &str) -> bool {
    a.split('#').next() == b.split('#').next()
}

/// Whether an address is the home page, in any of its forms.
fn is_home(url: &str, base_url: &str) -> bool {
    url.starts_with(HOME.trim_end_matches('/'))
        || (url.starts_with("chrome-extension://") && url.ends_with("/newtab.html"))
        || url.strip_prefix(base_url).is_some_and(|p| p.is_empty() || p == "/")
}

fn browser(id: u64) -> Option<Browser> {
    CHROME_TABS.with(|t| {
        t.borrow()
            .iter()
            .find(|b| b.identifier() as u64 == id)
            .cloned()
    })
}

impl Merged {
    /// Brings the tab list in line with Chrome's.
    fn refresh(&mut self) {
        if self.quitting {
            return;
        }
        let open: Vec<(u64, isize, Browser)> = CHROME_TABS
            .with(|t| t.borrow().clone())
            .into_iter()
            .filter_map(|b| {
                let window = os::window_of(&b);
                (window != 0).then(|| (b.identifier() as u64, window, b))
            })
            .collect();
        if !open.iter().any(|(_, w, _)| *w == self.window) {
            // First window, or the one with the sidebar has closed and another is left.
            let Some((_, window, _)) = open.first() else {
                return;
            };
            self.window = *window;
            self.sidebar_requested = false;
            self.placed = (0, 0, false);
            os::set_icon(self.window);
        }
        if !self.sidebar_requested && SIDEBAR.with(|s| s.borrow().is_none()) {
            self.sidebar_requested = true;
            self.create_sidebar();
        }

        let here: HashSet<u64> = open
            .iter()
            .filter(|(_, w, _)| *w == self.window)
            .map(|(id, _, _)| *id)
            .collect();
        let mut changed = false;
        if self.tabs.iter().all(|t| here.contains(&t.id)) {
            self.missing_since = None;
        } else {
            let since = *self.missing_since.get_or_insert_with(Instant::now);
            if since.elapsed() > Duration::from_millis(500) {
                self.missing_since = None;
                self.tabs.retain(|t| here.contains(&t.id));
                changed = true;
            }
        }

        for (id, _, b) in open.iter().filter(|(id, _, _)| here.contains(id)) {
            if self.tabs.iter().any(|t| t.id == *id) {
                continue;
            }
            changed = true;
            let first = self.tabs.is_empty();
            let frame = b.main_frame();
            let mut url = frame
                .as_ref()
                .map(|f| CefString::from(&f.url()).to_string())
                .unwrap_or_default();
            let asked = self.pending.pop_front();
            let mut workspace = self.workspace;
            if let Some((target, space)) = &asked {
                // The first tab was created with its address.
                if let (false, false, Some(f)) = (first, target == HOME, &frame) {
                    f.load_url(Some(&CefString::from(target.as_str())));
                }
                url = target.clone();
                workspace = *space;
            }
            self.tabs.push(Tab {
                id: *id,
                title: "New Tab".to_string(),
                url,
                favicon: String::new(),
                is_loading: true,
                can_go_back: b.can_go_back() != 0,
                can_go_forward: b.can_go_forward() != 0,
                workspace,
                muted: false,
            });
            if first || asked.is_some() {
                self.mark_active(*id);
            }
            // Restored tabs open one after another.
            if self.launching && !self.pending.is_empty() {
                self.request_tab(*id);
            }
        }
        if changed {
            let open_ids: HashSet<u64> = self.tabs.iter().map(|t| t.id).collect();
            self.closing.retain(|id| open_ids.contains(id));
            if self.pending.is_empty() {
                self.launching = false;
                let target = self.restore_active.take().and_then(|i| self.tabs.get(i));
                if let Some(id) = target.map(|t| t.id) {
                    self.activate(id);
                    return;
                }
            }
            if !self.tabs.iter().any(|t| t.id == self.active) {
                self.after_close();
                return;
            }
            self.sync();
        }
    }

    /// Switches Chrome between light and dark. Toolbar colors come from the theme extension, and a
    /// color passed here would switch that off.
    fn apply_mode(&mut self, b: &Browser) {
        let light = self.hub.appearance().is_light();
        if self.light == light {
            return;
        }
        self.light = light;
        if let Some(context) = b.host().and_then(|h| h.request_context()) {
            let mode = if light { ColorVariant::LIGHT } else { ColorVariant::DARK };
            context.set_chrome_color_scheme(mode, 0);
        }
    }

    fn create_sidebar(&self) {
        let mut client = SidebarClient::new();
        let mut settings = BrowserSettings::default();
        settings.background_color = self.hub.appearance().resolved_argb();
        let info = os::child_window(self.window);
        browser_host_create_browser(
            Some(&info),
            Some(&mut client),
            Some(&CefString::from(
                format!("{}/shell/sidebar", self.base_url).as_str(),
            )),
            Some(&settings),
            None,
            None,
        );
    }

    /// Keeps the sidebar over Chrome's tab strip as the window changes.
    fn place_sidebar(&mut self) {
        let sidebar = SIDEBAR.with(|s| s.borrow().as_ref().map(os::window_of)).unwrap_or(0);
        if sidebar == 0 || self.window == 0 {
            return;
        }
        let Some((height, scale, framed)) = os::client_height(self.window) else {
            return;
        };
        let app = self.hub.appearance();
        let show = framed && !app.sidebar_collapsed && !self.top;
        let width = STRIP_WIDTH * scale / 96;
        if self.placed != (width, height, show) {
            self.placed = (width, height, show);
            os::place(sidebar, width, height, show);
        }
    }

    /// Once a second: picks up the toolbar color for the sidebar and applies the window opacity.
    fn match_chrome(&mut self) {
        self.ticks += 1;
        if self.window == 0 || self.ticks % 3 != 0 {
            return;
        }
        // A see-through window would give the color of what is behind it.
        if self.opacity == 100 {
            if let Some(color) = os::toolbar_color(self.window, STRIP_WIDTH) {
                if self.hub.snapshot().chrome_color != color {
                    self.hub.update(|s| s.chrome_color = color);
                }
            }
        }
        let wanted = self.hub.appearance().window_opacity;
        if wanted != self.opacity && !self.hub.snapshot().chrome_color.is_empty() {
            self.opacity = wanted;
            os::set_opacity(self.window, wanted);
        }
    }

    /// Goes to the workspace's home tab, or opens one.
    fn open_home(&mut self) {
        let here = self.workspace_tabs();
        let found = self
            .tabs
            .iter()
            .filter(|t| t.id != self.active)
            .find(|t| here.contains(&t.id) && is_home(&t.url, &self.base_url))
            .map(|t| t.id);
        match found {
            Some(id) => self.activate(id),
            None => self.open_tab(HOME.to_string()),
        }
    }

    /// Follows tab switches made in Chrome itself, which show up in the window title.
    fn follow_title(&mut self) {
        if self.told || Instant::now() < self.settle_until || self.restore_active.is_some() {
            return;
        }
        let title = os::window_title(self.window);
        let fits = |t: &Tab| {
            !t.title.is_empty()
                && (title == t.title || title.starts_with(&format!("{} - ", t.title)))
        };
        if title.is_empty() || self.tabs.iter().any(|t| t.id == self.active && fits(t)) {
            return;
        }
        let mut found = self.tabs.iter().filter(|t| fits(t));
        if let (Some(tab), None) = (found.next(), found.next()) {
            let id = tab.id;
            self.mark_active(id);
            self.sync();
        }
    }

    fn mark_active(&mut self, id: u64) {
        if let Some(tab) = self.tabs.iter().find(|t| t.id == id) {
            self.active = id;
            self.workspace = tab.workspace;
            self.last_in_workspace.insert(tab.workspace, id);
        }
    }

    fn activate(&mut self, id: u64) {
        if !self.tabs.iter().any(|t| t.id == id) {
            return;
        }
        self.mark_active(id);
        self.settle_until = Instant::now() + Duration::from_millis(1_200);
        if let Some(host) = browser(id).and_then(|b| b.host()) {
            host.execute_dev_tools_method(0, Some(&CefString::from("Page.bringToFront")), None);
            host.set_focus(1);
        }
        self.sync();
    }

    fn request_tab(&self, from: u64) {
        if let Some(host) = browser(from).and_then(|b| b.host()) {
            host.execute_chrome_command(IDC_NEW_TAB, WindowOpenDisposition::NEW_FOREGROUND_TAB);
        }
    }

    fn open_tab(&mut self, url: String) {
        self.pending.push_back((url, self.workspace));
        self.settle_until = Instant::now() + Duration::from_millis(1_200);
        match self.tabs.first().map(|t| t.id) {
            Some(id) => self.request_tab(id),
            None => {
                self.pending.pop_back();
            }
        }
    }

    fn workspace_tabs(&self) -> Vec<u64> {
        self.tabs
            .iter()
            .filter(|t| t.workspace == self.workspace && !self.closing.contains(&t.id))
            .map(|t| t.id)
            .collect()
    }

    /// The active tab is gone: stay in the workspace if it still has tabs.
    fn after_close(&mut self) {
        if self.tabs.is_empty() {
            return;
        }
        let here = self.workspace_tabs();
        match here.last().copied() {
            Some(id) => self.activate(id),
            None => self.open_tab(HOME.to_string()),
        }
    }

    fn close(&mut self, id: u64) {
        let id = if id == 0 { self.active } else { id };
        // Move on first, so that Chrome does not pick a tab from another workspace.
        if id == self.active {
            let here = self.workspace_tabs();
            let place = here.iter().position(|t| *t == id).unwrap_or(0);
            let next = here.get(place + 1).or(place.checked_sub(1).and_then(|p| here.get(p)));
            match next.copied() {
                Some(next) => self.activate(next),
                None if self.tabs.len() > 1 => self.open_tab(HOME.to_string()),
                None => {}
            }
        }
        // Chrome confirms half a second later; show it at once.
        if self.tabs.len() > 1 {
            self.closing.insert(id);
            self.sync();
        }
        if let Some(host) = browser(id).and_then(|b| b.host()) {
            host.close_browser(0);
        }
    }

    fn switch_workspace(&mut self, id: u32) {
        if !self.hub.appearance().workspaces.iter().any(|w| w.id == id) {
            return;
        }
        self.workspace = id;
        let here = self.workspace_tabs();
        let last = self.last_in_workspace.get(&id).copied();
        match last.filter(|t| here.contains(t)).or(here.first().copied()) {
            Some(tab) => self.activate(tab),
            None => self.open_tab(HOME.to_string()),
        }
    }

    fn sync(&mut self) {
        let tabs: Vec<TabSummary> = self
            .tabs
            .iter()
            .filter(|t| !self.closing.contains(&t.id))
            .map(|t| TabSummary {
                id: t.id,
                title: t.title.clone(),
                url: t.url.clone(),
                favicon: t.favicon.clone(),
                workspace: t.workspace,
                // Chrome shows its own star.
                bookmarked: false,
                muted: t.muted,
                is_loading: t.is_loading,
                can_go_back: t.can_go_back,
                can_go_forward: t.can_go_forward,
            })
            .collect();
        let (active, workspace) = (self.active, self.workspace);
        self.hub.update(|s| {
            s.tabs = tabs;
            s.active_tab_id = active;
            s.active_workspace = workspace;
        });

        // Half a restored session must not replace the saved one.
        if self.quitting || self.restore_active.is_some() || self.tabs.is_empty() {
            return;
        }
        let session = Session {
            tabs: self
                .tabs
                .iter()
                .filter(|t| !self.closing.contains(&t.id))
                .map(|t| SavedTab {
                    url: match t.url.strip_prefix(&self.base_url) {
                        _ if is_home(&t.url, &self.base_url) => "novarust:/".to_string(),
                        Some(path) => format!("novarust:{path}"),
                        None => t.url.clone(),
                    },
                    title: t.title.clone(),
                    favicon: t.favicon.clone(),
                    workspace: t.workspace,
                })
                .collect(),
            active: self.tabs.iter().position(|t| t.id == active).unwrap_or(0),
        };
        if session != self.last_session {
            self.hub.save_session(&session);
            self.last_session = session;
        }
    }

    fn process(&mut self, event: &UiEvent) {
        match event {
            UiEvent::Command(cmd) => self.command(cmd),
            UiEvent::ChromeTabsChanged => self.refresh(),
            UiEvent::TabAddress { tab_id, url } => {
                let local = url.starts_with(&self.base_url) || is_home(url, &self.base_url);
                let Some(tab) = self.tabs.iter_mut().find(|t| t.id == *tab_id) else {
                    return;
                };
                if tab.url != *url {
                    let site = |u: &str| u.split('/').nth(2).map(str::to_string);
                    if site(&tab.url) != site(url) {
                        tab.favicon.clear();
                    }
                    tab.url = url.clone();
                }
                if let (false, Some(h)) = (local, self.hub.history()) {
                    h.visit(url, "");
                }
                self.sync();
            }
            UiEvent::TabTitle { tab_id, title } => {
                let Some(tab) = self.tabs.iter_mut().find(|t| t.id == *tab_id) else {
                    return;
                };
                tab.title = title.clone();
                let url = tab.url.clone();
                if let (false, Some(h)) = (url.starts_with(&self.base_url), self.hub.history()) {
                    h.visit(&url, title);
                }
                self.sync();
            }
            UiEvent::TabFavicon { tab_id, favicon } => {
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == *tab_id) {
                    tab.favicon = favicon.clone();
                    self.sync();
                }
            }
            UiEvent::TabLoading { tab_id, .. } if self.closing.remove(tab_id) => self.sync(),
            UiEvent::TabLoading {
                tab_id,
                is_loading,
                can_back,
                can_fwd,
            } => {
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == *tab_id) {
                    tab.is_loading = *is_loading;
                    tab.can_go_back = *can_back;
                    tab.can_go_forward = *can_fwd;
                    self.sync();
                }
            }
            _ => {}
        }
    }

    fn command(&mut self, cmd: &ShellCommand) {
        match cmd {
            ShellCommand::Navigate { input } => {
                let target = resolve_target(input, &self.base_url, &self.hub);
                let frame = browser(self.active).and_then(|b| b.main_frame());
                if let (Some(url), Some(frame)) = (target, frame) {
                    frame.load_url(Some(&CefString::from(url.as_str())));
                }
            }
            ShellCommand::NewTab { url } => {
                match url {
                    Some(url) => self.open_tab(url.clone()),
                    None => self.open_home(),
                }
            }
            ShellCommand::OpenChromeWindow { url } => self.open_tab(url.clone()),
            ShellCommand::OpenPath { path } => {
                let url = format!("{}{path}", self.base_url);
                match self.tabs.iter().find(|t| same_page(&t.url, &url)).map(|t| t.id) {
                    Some(id) => {
                        if let Some(frame) = browser(id).and_then(|b| b.main_frame()) {
                            frame.load_url(Some(&CefString::from(url.as_str())));
                        }
                        self.activate(id);
                    }
                    None => self.open_tab(url),
                }
            }
            ShellCommand::ActivateTab { id } => self.activate(*id),
            ShellCommand::CloseTab { id } => self.close(*id),
            ShellCommand::CloseOtherTabs { id } => {
                self.activate(*id);
                for other in self.workspace_tabs().into_iter().filter(|t| t != id) {
                    self.close(other);
                }
            }
            ShellCommand::DuplicateTab { id } => {
                if let Some(url) = self.tabs.iter().find(|t| t.id == *id).map(|t| t.url.clone()) {
                    self.open_tab(url);
                }
            }
            ShellCommand::MoveTab { id, before } => {
                if let Some(from) = self.tabs.iter().position(|t| t.id == *id) {
                    let tab = self.tabs.remove(from);
                    let to = before
                        .and_then(|b| self.tabs.iter().position(|t| t.id == b))
                        .unwrap_or(self.tabs.len());
                    self.tabs.insert(to, tab);
                    self.sync();
                }
            }
            ShellCommand::MoveTabToWorkspace { id, workspace } => {
                let known = self.hub.appearance().workspaces.iter().any(|w| w.id == *workspace);
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == *id && known) {
                    let from = std::mem::replace(&mut tab.workspace, *workspace);
                    if *id == self.active {
                        self.last_in_workspace.remove(&from);
                        self.switch_workspace(from);
                    } else {
                        self.sync();
                    }
                }
            }
            ShellCommand::SwitchWorkspace { id } => self.switch_workspace(*id),
            ShellCommand::SelectTab { index } => {
                let here = self.workspace_tabs();
                if let Some(id) = index.map_or(here.last(), |i| here.get(i)).copied() {
                    self.activate(id);
                }
            }
            ShellCommand::CycleTab { back } => {
                let here = self.workspace_tabs();
                if let Some(pos) = here.iter().position(|t| *t == self.active) {
                    let step = if *back { here.len() - 1 } else { 1 };
                    self.activate(here[(pos + step) % here.len()]);
                }
            }
            ShellCommand::ReopenTab => {
                if let Some(host) = browser(self.active).and_then(|b| b.host()) {
                    host.execute_chrome_command(
                        IDC_RESTORE_TAB,
                        WindowOpenDisposition::CURRENT_TAB,
                    );
                }
            }
            ShellCommand::ToggleMute { id } => {
                let host = browser(*id).and_then(|b| b.host());
                if let (Some(host), Some(tab)) =
                    (host, self.tabs.iter_mut().find(|t| t.id == *id))
                {
                    tab.muted = !tab.muted;
                    host.set_audio_muted(i32::from(tab.muted));
                    self.sync();
                }
            }
            ShellCommand::GoBack => {
                if let Some(b) = browser(self.active) {
                    b.go_back();
                }
            }
            ShellCommand::GoForward => {
                if let Some(b) = browser(self.active) {
                    b.go_forward();
                }
            }
            ShellCommand::Reload => {
                if let Some(b) = browser(self.active) {
                    b.reload();
                }
            }
            ShellCommand::ToggleSidebar => {
                let mut app = self.hub.appearance();
                app.sidebar_collapsed = !app.sidebar_collapsed;
                let _ = self.hub.save_appearance(app);
                self.place_sidebar();
            }
            ShellCommand::UpdateAppearance { appearance } => {
                let first = appearance.workspaces.first().map_or(1, |w| w.id);
                let known = |id: u32| appearance.workspaces.iter().any(|w| w.id == id);
                for tab in self.tabs.iter_mut().filter(|t| !known(t.workspace)) {
                    tab.workspace = first;
                }
                if !known(self.workspace) {
                    self.workspace = first;
                }
                if let Some(b) = browser(self.active) {
                    self.apply_mode(&b);
                }
                self.place_sidebar();
                self.sync();
            }
            ShellCommand::ChromeActive { rank, count } => {
                // Chrome's tab ids and ours both grow with age, so the nth oldest is the same tab.
                let mut ids: Vec<u64> = self.tabs.iter().map(|t| t.id).collect();
                ids.sort_unstable();
                let settled = self.restore_active.is_none() && Instant::now() >= self.settle_until;
                if let Some(id) = ids.get(*rank).filter(|_| settled && ids.len() == *count) {
                    if *id != self.active {
                        self.mark_active(*id);
                        self.sync();
                    }
                    self.told = true;
                }
            }
            ShellCommand::Restart => {
                self.quitting = true;
                crate::cef_app::request_restart();
                for b in CHROME_TABS.with(|t| t.borrow().clone()) {
                    if let Some(host) = b.host() {
                        host.close_browser(1);
                    }
                }
            }
            ShellCommand::DragWindow => os::drag(self.window),
            // Everything else (find, zoom, downloads, permissions…) is Chrome's own here.
            _ => {}
        }
    }
}

wrap_keyboard_handler! {
    pub(crate) struct MergedKeys;

    impl KeyboardHandler {
        fn on_pre_key_event(
            &self,
            _browser: Option<&mut Browser>,
            event: Option<&KeyEvent>,
            _os_event: Option<&mut crate::cef_app::OsEvent>,
            _is_keyboard_shortcut: Option<&mut ::std::os::raw::c_int>,
        ) -> ::std::os::raw::c_int {
            let Some(ev) = event.filter(|e| active() && e.type_ == KeyEventType::RAWKEYDOWN) else {
                return 0;
            };
            // Only what Chrome does differently: switching tabs stays inside the workspace.
            match crate::cef_app::shortcut_for(ev) {
                Some(
                    cmd @ (ShellCommand::CycleTab { .. }
                    | ShellCommand::SelectTab { .. }
                    | ShellCommand::ToggleSidebar),
                ) => {
                    enqueue_shell_command(cmd);
                    1
                }
                Some(cmd @ ShellCommand::OpenPath { .. }) if ev.windows_key_code == 0xBC => {
                    enqueue_shell_command(cmd);
                    1
                }
                _ => 0,
            }
        }
    }
}

/// Saves the sidebar from being left out when there is no hub yet.
pub(crate) fn wanted(app: &BrowserAppearance) -> bool {
    supported() && app.merged_window && hub().is_some()
}

#[cfg(target_os = "windows")]
mod os {
    use cef::*;

    #[repr(C)]
    #[derive(Default)]
    struct RectW {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct PointW {
        x: i32,
        y: i32,
    }

    #[link(name = "gdi32")]
    unsafe extern "system" {
        fn GetPixel(dc: isize, x: i32, y: i32) -> u32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleW(name: *const u16) -> isize;
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetClientRect(window: isize, rect: *mut RectW) -> i32;
        fn SetWindowPos(window: isize, after: isize, x: i32, y: i32, w: i32, h: i32, flags: u32) -> i32;
        fn GetWindowLongW(window: isize, index: i32) -> i32;
        fn SetWindowLongW(window: isize, index: i32, value: i32) -> i32;
        fn GetDpiForWindow(window: isize) -> u32;
        fn GetWindowTextW(window: isize, text: *mut u16, max: i32) -> i32;
        fn IsIconic(window: isize) -> i32;
        fn ReleaseCapture() -> i32;
        fn GetAsyncKeyState(key: i32) -> i16;
        fn GetDC(window: isize) -> isize;
        fn ReleaseDC(window: isize, dc: isize) -> i32;
        fn ClientToScreen(window: isize, point: *mut PointW) -> i32;
        fn WindowFromPoint(point: PointW) -> isize;
        fn GetAncestor(window: isize, flags: u32) -> isize;
        fn SetLayeredWindowAttributes(window: isize, key: u32, alpha: u8, flags: u32) -> i32;
        fn SendMessageW(window: isize, message: u32, wparam: usize, lparam: isize) -> isize;
        fn LoadIconW(instance: isize, name: usize) -> isize;
        fn PostMessageW(window: isize, message: u32, wparam: usize, lparam: isize) -> i32;
    }

    const GWL_STYLE: i32 = -16;
    const WS_THICKFRAME: i32 = 0x0004_0000;
    const WS_CLIPCHILDREN: i32 = 0x0200_0000;

    pub fn window_of(b: &Browser) -> isize {
        b.host().map_or(0, |h| h.window_handle().0 as isize)
    }

    pub fn child_window(parent: isize) -> WindowInfo {
        // SAFETY: plain Win32 calls on a window owned by this process's UI thread.
        unsafe {
            // Chrome must not paint over the sidebar.
            let style = GetWindowLongW(parent, GWL_STYLE);
            SetWindowLongW(parent, GWL_STYLE, style | WS_CLIPCHILDREN);
        }
        WindowInfo {
            runtime_style: RuntimeStyle::ALLOY,
            ..WindowInfo::default().set_as_child(
                cef::sys::HWND(parent as *mut _),
                &Rect {
                    x: 0,
                    y: 0,
                    width: super::STRIP_WIDTH,
                    height: 600,
                },
            )
        }
    }

    /// Client height in pixels, DPI, and whether the window has a frame (it loses it in full screen).
    pub fn client_height(window: isize) -> Option<(i32, i32, bool)> {
        let mut rect = RectW::default();
        // SAFETY: `rect` outlives the call; a stale handle only makes the calls fail.
        unsafe {
            if IsIconic(window) != 0 || GetClientRect(window, &mut rect) == 0 {
                return None;
            }
            let framed = GetWindowLongW(window, GWL_STYLE) & WS_THICKFRAME != 0;
            Some((rect.bottom, GetDpiForWindow(window).max(96) as i32, framed))
        }
    }

    pub fn place(sidebar: isize, width: i32, height: i32, show: bool) {
        const HWND_TOP: isize = 0;
        const SWP_NOACTIVATE: u32 = 0x10;
        let visibility = if show { 0x40 } else { 0x80 };
        // SAFETY: plain Win32 call; a stale handle only makes it fail.
        unsafe {
            SetWindowPos(sidebar, HWND_TOP, 0, 0, width, height, SWP_NOACTIVATE | visibility);
        }
    }

    pub fn window_title(window: isize) -> String {
        let mut text = [0u16; 512];
        // SAFETY: the buffer length is passed along.
        let len = unsafe { GetWindowTextW(window, text.as_mut_ptr(), text.len() as i32) };
        String::from_utf16_lossy(&text[..len.max(0) as usize])
    }

    /// Color of Chrome's toolbar as seen on screen, if that spot is not covered.
    pub fn toolbar_color(window: isize, strip: i32) -> Option<String> {
        // SAFETY: plain Win32 calls; the device context is released again.
        unsafe {
            let dpi = GetDpiForWindow(window).max(96) as i32;
            // Below the Back button, above the edge of the toolbar.
            let mut at = PointW {
                x: (strip + 14) * dpi / 96,
                y: 44 * dpi / 96,
            };
            if IsIconic(window) != 0 || ClientToScreen(window, &mut at) == 0 {
                return None;
            }
            if GetAncestor(WindowFromPoint(at), 2) != window {
                return None;
            }
            let dc = GetDC(0);
            let c = GetPixel(dc, at.x, at.y);
            ReleaseDC(0, dc);
            // 0x00BBGGRR, or all ones on failure.
            (c != u32::MAX).then(|| {
                format!("#{:02x}{:02x}{:02x}", c & 0xFF, (c >> 8) & 0xFF, (c >> 16) & 0xFF)
            })
        }
    }

    pub fn set_opacity(window: isize, percent: i32) {
        const GWL_EXSTYLE: i32 = -20;
        const WS_EX_LAYERED: i32 = 0x0008_0000;
        const LWA_ALPHA: u32 = 2;
        // SAFETY: plain Win32 calls on our own window.
        unsafe {
            let style = GetWindowLongW(window, GWL_EXSTYLE);
            if percent >= 100 {
                SetLayeredWindowAttributes(window, 0, 255, LWA_ALPHA);
                SetWindowLongW(window, GWL_EXSTYLE, style & !WS_EX_LAYERED);
            } else {
                SetWindowLongW(window, GWL_EXSTYLE, style | WS_EX_LAYERED);
                SetLayeredWindowAttributes(window, 0, (percent * 255 / 100) as u8, LWA_ALPHA);
            }
        }
    }

    /// Gives the window the Ryoku icon from the executable (resource 1).
    pub fn set_icon(window: isize) {
        // SAFETY: plain Win32 calls; a missing icon gives 0 and is skipped.
        unsafe {
            let icon = LoadIconW(GetModuleHandleW(std::ptr::null()), 1);
            if icon != 0 {
                SendMessageW(window, 0x0080, 0, icon); // WM_SETICON, small
                SendMessageW(window, 0x0080, 1, icon); // and large
            }
        }
    }

    /// Lets the user move the window by its sidebar, while the mouse button is down.
    pub fn drag(window: isize) {
        // SAFETY: plain Win32 calls on the UI thread.
        unsafe {
            // If the button is up by now, the window would stick to the mouse.
            if GetAsyncKeyState(1) >= 0 {
                return;
            }
            ReleaseCapture();
            PostMessageW(window, 0x0112, 0xF012, 0); // WM_SYSCOMMAND, SC_MOVE by caption
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod os {
    use cef::*;

    pub fn window_of(b: &Browser) -> isize {
        b.host().map_or(0, |h| h.window_handle() as isize)
    }
    pub fn child_window(_parent: isize) -> WindowInfo {
        WindowInfo::default()
    }
    pub fn client_height(_window: isize) -> Option<(i32, i32, bool)> {
        None
    }
    pub fn place(_sidebar: isize, _width: i32, _height: i32, _show: bool) {}
    pub fn window_title(_window: isize) -> String {
        String::new()
    }
    pub fn drag(_window: isize) {}
    pub fn toolbar_color(_window: isize, _strip: i32) -> Option<String> {
        None
    }
    pub fn set_opacity(_window: isize, _percent: i32) {}
    pub fn set_icon(_window: isize) {}
}
