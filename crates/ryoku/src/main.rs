//! Ryoku: our own search, settings, vault and themes (Rust), shown by the Helium build of Chromium.
//!
//! This program starts the local server, then Helium (`engine/`), and stays until Helium closes.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod exe;
mod pak;
#[path = "../../browser/src/paths.rs"]
#[allow(dead_code)]
mod paths;
mod server;
#[path = "../../browser/src/theme.rs"]
mod theme;
#[cfg(windows)]
mod win;

use metasearch::shell::ShellCommand;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use tracing::{error, info, warn};

fn main() {
    let exe = std::env::current_exe().unwrap_or_default();
    let engine = std::env::var_os("RYOKU_ENGINE")
        .map(PathBuf::from)
        .unwrap_or_else(|| exe.with_file_name("engine"));
    let program = engine.join(if cfg!(windows) { "chrome.exe" } else { "helium" });
    let links: Vec<String> = std::env::args()
        .skip(1)
        .filter(|a| !a.starts_with('-'))
        .collect();

    // For making a release: change the engine now rather than at the first start.
    if std::env::args().any(|a| a == "--prepare") {
        pak::brand(&engine);
        #[cfg(windows)]
        exe::brand(&program);
        slim(&engine);
        return;
    }

    let paths = match paths::BrowserPaths::resolve_and_create() {
        Ok(p) => p,
        Err(_) => std::process::exit(1),
    };
    let profile = paths.vault_db.with_file_name("engine_profile");

    // Already running: hand the links to the open window.
    let Some(_lock) = lock(&paths.vault_db.with_file_name("ryoku.lock")) else {
        // It may still be starting. Helium must not start first, without Ryoku's extension.
        #[cfg(windows)]
        for _ in 0..40 {
            if win::has_window(&program) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
        let _ = Command::new(&program)
            .arg(format!("--user-data-dir={}", profile.display()))
            .args(links)
            .spawn();
        return;
    };
    start_log(&exe);

    if !program.exists() {
        error!(path = %program.display(), "The browser engine is missing");
        #[cfg(windows)]
        win::message("Part of Ryoku is missing. Download it again, and unzip the whole folder.");
        return;
    }
    // Left by an earlier run; it would also keep the engine's files in use.
    #[cfg(windows)]
    if !win::has_window(&program) && win::end_processes(&program) > 0 {
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    pak::brand(&engine);
    #[cfg(windows)]
    exe::brand(&program);
    slim(&engine);

    let backend = match server::Backend::start(&paths) {
        Ok(b) => b,
        Err(err) => {
            error!(error = %err, "The local server did not start");
            #[cfg(windows)]
            win::message(&format!("Ryoku could not start: {err}"));
            return;
        }
    };
    backend.hub.update(|s| s.engine = true);

    #[cfg(windows)]
    win::adopt_windows(program.clone(), exe.clone());
    #[cfg(windows)]
    win::refresh_registration(&exe);

    // Set while the Settings page asks for a restart.
    let restart = Arc::new(AtomicBool::new(false));
    let pid = Arc::new(AtomicU32::new(0));
    {
        let (restart, pid, program) = (restart.clone(), pid.clone(), program.clone());
        let theme_dir = paths.theme_dir();
        #[cfg(windows)]
        let own = exe.clone();
        backend.hub.set_command_handler(move |cmd| match cmd {
            ShellCommand::Restart => {
                restart.store(true, Ordering::SeqCst);
                close(&program, pid.load(Ordering::SeqCst));
            }
            // The page that asked then has the browser read it (background.js).
            #[cfg(windows)]
            ShellCommand::MakeDefault => win::offer_as_default(&own),
            ShellCommand::UpdateAppearance { appearance } => {
                if let Err(err) = theme::write(&theme_dir, &appearance) {
                    warn!(error = %err, "The toolbar theme was not written");
                }
            }
            _ => {}
        });
    }

    let welcome = !profile.join("Default").join("Preferences").exists();
    let mut first = true;
    loop {
        let mut look = backend.hub.appearance();
        if let Err(err) = theme::write(&paths.theme_dir(), &look) {
            warn!(error = %err, "The toolbar theme was not written");
        }
        if let Err(err) = write_preferences(&profile.join("Default"), &look, &backend.base_url) {
            warn!(error = %err, "Preferences were not written");
        } else if look.services.take().is_some() {
            let _ = backend.hub.save_appearance(look);
        }
        if let Err(err) = save_memory(&profile) {
            warn!(error = %err, "Memory settings were not written");
        }
        let mut cmd = Command::new(&program);
        cmd.arg(format!("--user-data-dir={}", profile.display()))
            .arg(format!(
                "--load-extension={}",
                paths
                    .collect_extension_dirs()
                    .iter()
                    .map(|d| d.display().to_string())
                    .collect::<Vec<_>>()
                    .join(",")
            ))
            .args(["--no-default-browser-check", "--no-first-run"])
            // Helium keeps an empty tab process ready; without it, one less process.
            .arg("--disable-features=SpareRendererForSitePerProcess");
        if let Some(extra) = std::env::var_os("RYOKU_ENGINE_ARGS") {
            cmd.args(extra.to_string_lossy().split_whitespace());
        }
        if first {
            cmd.args(&links);
            if welcome {
                cmd.arg(format!("{}/welcome", backend.base_url));
            }
        } else {
            cmd.arg("--restore-last-session");
        }
        first = false;
        let mut started = cmd.spawn();
        if started.is_err() && std::fs::copy(exe::original(&program), &program).is_ok() {
            warn!("Windows refused the renamed engine; using Helium's own");
            started = cmd.spawn();
        }
        match started {
            Ok(child) => {
                info!(pid = child.id(), "Helium started");
                pid.store(child.id(), Ordering::SeqCst);
                wait(child, &program, &restart);
            }
            Err(err) => {
                error!(error = %err, "Helium did not start");
                #[cfg(windows)]
                win::message(&format!("The browser engine did not start: {err}"));
                break;
            }
        }
        if !restart.swap(false, Ordering::SeqCst) {
            break;
        }
    }
    info!("Closed");
    backend.stop();
}

/// Waits until Helium is really closed, and ends what it leaves running without a window.
fn wait(mut child: Child, _program: &Path, _restart: &AtomicBool) {
    #[cfg(windows)]
    {
        use std::time::{Duration, Instant};
        let mut window_seen: Option<Instant> = None;
        let mut gone: Option<Instant> = None;
        loop {
            std::thread::sleep(Duration::from_millis(700));
            if win::has_window(_program) {
                window_seen = Some(Instant::now());
                gone = None;
                continue;
            }
            if win::processes(_program).is_empty() {
                // When Helium restarts itself, another process follows soon.
                let since = *gone.get_or_insert_with(Instant::now);
                if _restart.load(Ordering::SeqCst) || since.elapsed() > Duration::from_secs(3) {
                    break;
                }
                continue;
            }
            gone = None;
            if window_seen.is_some_and(|t| t.elapsed() > Duration::from_secs(8)) {
                let ended = win::end_processes(_program);
                info!(ended, "Ended what Helium left running");
                break;
            }
        }
    }
    let _ = child.wait();
}

/// Asks Helium to close, as the window's X button does.
fn close(_program: &Path, _pid: u32) {
    #[cfg(windows)]
    win::close_windows(_program);
    #[cfg(not(windows))]
    let _ = Command::new("kill").arg(_pid.to_string()).status();
}

/// Light or dark every time; the layout only once, as it can be changed in the browser's settings.
fn write_preferences(
    dir: &Path,
    look: &metasearch::BrowserAppearance,
    _base: &str,
) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let file = dir.join("Preferences");
    let new = !file.exists();
    let mut root: Value = if new {
        json!({ "helium": { "browser": { "layout": 2, "rounded_frame": true }, "completed_onboarding": true } })
    } else {
        serde_json::from_str(&std::fs::read_to_string(&file)?)?
    };
    section(&mut root, &["browser", "theme"])
        .insert("color_scheme2".into(), json!(if look.is_light() { 1 } else { 2 }));
    // With our theme already current, the browser does not announce it, with an Undo button, as new.
    // That button going away also makes it delete themes that are off, as ours is while it reloads.
    section(&mut root, &["extensions", "theme"]).insert("id".into(), json!(theme::ID));
    if let Some(on) = look.services {
        let services = section(&mut root, &["helium", "services"]);
        services.insert("user_consented".into(), json!(on));
        services.insert("enabled".into(), json!(on));
    }
    // Elsewhere the extension makes Ryoku the search engine.
    #[cfg(not(windows))]
    if new {
        root["default_search_provider_data"] = json!({ "template_url_data": {
            "short_name": "Ryoku", "keyword": "ryoku", "id": "1000",
            "url": format!("{_base}/search?q={{searchTerms}}"),
            "synced_guid": "5f2b1a90-7c1d-4e0f-9a66-7279000000a1",
        }});
        root["default_search_provider"] = json!({ "guid": "5f2b1a90-7c1d-4e0f-9a66-7279000000a1" });
    }
    let tmp = dir.join("Preferences.ryoku");
    std::fs::write(&tmp, serde_json::to_string(&root)?)?;
    std::fs::rename(tmp, file)
}

/// Deletes parts of the engine Ryoku never uses: other languages, and Helium's updater and services.
fn slim(engine: &Path) {
    for unused in [
        "helium_update_helper.exe",
        "elevation_service.exe",
        "elevated_tracing_service.exe",
        "chrome_pwa_launcher.exe",
    ] {
        let _ = std::fs::remove_file(engine.join(unused));
    }
    let keep = ["en-US.pak", "en-GB.pak", "ar.pak"];
    if !cfg!(windows) || !engine.join("locales").join("en-US.pak").exists() {
        return;
    }
    for file in std::fs::read_dir(engine.join("locales")).into_iter().flatten().flatten() {
        if !keep.iter().any(|k| file.file_name() == *k) {
            let _ = std::fs::remove_file(file.path());
        }
    }
}

/// Extensions may otherwise keep Helium running after its last window closes. Also, until the user
/// chooses otherwise, tabs out of use are put to sleep as early as Helium can.
fn save_memory(profile: &Path) -> std::io::Result<()> {
    let file = profile.join("Local State");
    let mut root: Value = match std::fs::read_to_string(&file) {
        Ok(text) => serde_json::from_str(&text)?,
        Err(_) => json!({}),
    };
    section(&mut root, &["background_mode"]).insert("enabled".into(), json!(false));
    let saver = section(&mut root, &["performance_tuning", "high_efficiency_mode"]);
    saver.entry("state").or_insert(json!(2));
    saver.entry("aggressiveness").or_insert(json!(2));
    let tmp = profile.join("Local State.ryoku");
    std::fs::write(&tmp, serde_json::to_string(&root)?)?;
    std::fs::rename(tmp, file)
}

fn section<'a>(root: &'a mut Value, path: &[&str]) -> &'a mut Map<String, Value> {
    let mut at = root;
    for key in path {
        if !at.is_object() {
            *at = json!({});
        }
        at = &mut at[*key];
    }
    if !at.is_object() {
        *at = json!({});
    }
    at.as_object_mut().expect("just made an object")
}

/// Holds the file for as long as Ryoku runs; `None` when another Ryoku holds it.
fn lock(path: &Path) -> Option<std::fs::File> {
    let mut open = std::fs::OpenOptions::new();
    open.write(true).create(true).truncate(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        open.share_mode(0);
    }
    open.open(path).ok()
}

/// Logs to `ryoku.log` beside the program, started afresh each time.
fn start_log(exe: &Path) {
    let filter = tracing_subscriber::EnvFilter::new("info");
    let log = tracing_subscriber::fmt().with_env_filter(filter);
    match std::fs::File::create(exe.with_file_name("ryoku.log")) {
        Ok(f) => log.with_ansi(false).with_writer(std::sync::Mutex::new(f)).init(),
        Err(_) => log.init(),
    }
    std::panic::set_hook(Box::new(|info| error!("Panic: {info}")));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seeds_the_layout_once_and_keeps_other_preferences() {
        let dir = std::env::temp_dir().join(format!("ryoku_prefs_{}", std::process::id()));
        let mut look = metasearch::BrowserAppearance::default();
        write_preferences(&dir, &look, "http://127.0.0.1:1").unwrap();
        let file = dir.join("Preferences");
        let read = || -> Value { serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap() };
        assert_eq!(read()["helium"]["browser"]["layout"], 2);
        std::fs::write(&file, r#"{"helium":{"browser":{"layout":0}},"x":1}"#).unwrap();
        look.theme_mode = "light".into();
        write_preferences(&dir, &look, "http://127.0.0.1:1").unwrap();
        assert_eq!(read()["helium"]["browser"]["layout"], 0);
        assert_eq!(read()["x"], 1);
        assert_eq!(read()["browser"]["theme"]["color_scheme2"], 1);
        let _ = std::fs::remove_dir_all(dir);
    }
}
