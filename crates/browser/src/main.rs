// A desktop app: no console window.
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use cef::args::Args;
use cef::{api_hash, execute_process, initialize, run_message_loop, shutdown, CefString, Settings};
use novarust_browser::cef_app::{CefAppConfig, NovaApp, SubprocessApp};
use novarust_browser::omnibox;
use novarust_browser::paths::BrowserPaths;
use novarust_browser::runtime::EmbeddedBackend;
use std::sync::Arc;
use tracing::{error, info};
use tracing_subscriber::EnvFilter;

fn main() {
    // 1. Bind CEF C API version hash before calling any CEF entry points.
    let _ = api_hash(cef::sys::CEF_API_VERSION_LAST, 0);

    // 2. Handle CEF subprocess execution immediately (renderer, GPU, utility, network).
    //    Subprocesses must NEVER spin up duplicate Axum metasearch servers.
    let args = Args::new();
    let mut sub_app = SubprocessApp::new();
    let exit_code = execute_process(
        Some(args.as_main_args()),
        Some(&mut sub_app),
        std::ptr::null_mut(),
    );
    if exit_code >= 0 {
        std::process::exit(exit_code);
    }

    // 3. Main browser process initialization.
    start_log();

    let paths = match BrowserPaths::resolve_and_create() {
        Ok(p) => p,
        Err(err) => {
            error!(error = %err, "Failed to initialize OS-native user data directories");
            std::process::exit(1);
        }
    };

    // 4. Start embedded Metasearch + Tor + Dual-Layer Cache + Encrypted Vault + Theme Studio server.
    let backend = match EmbeddedBackend::start(&paths) {
        Ok(b) => b,
        Err(err) => {
            error!(error = %err, "Failed to start embedded local backend");
            std::process::exit(1);
        }
    };

    // 5. Resolve optional CLI argument (URL or search query) via the Omnibox router.
    let cli_target = std::env::args()
        .skip(1)
        .find(|arg| !arg.starts_with('-'))
        .unwrap_or_default();
    let initial_url = omnibox::resolve_input(&cli_target, backend.base_url());

    info!(
        metasearch = %backend.base_url(),
        initial_url = %initial_url,
        profile = %paths.cef_root_cache_dir.display(),
        "Launching NovaRust Browser (CEF Chrome Runtime)"
    );

    let app_config = Arc::new(CefAppConfig {
        metasearch_base_url: backend.base_url().to_string(),
        initial_url,
        extension_dirs: paths.collect_extension_dirs(),
        shell_hub: backend.shell_hub(),
    });
    let mut app = NovaApp::new(app_config);

    // 6. Configure CEF Settings with persistent OS-native profile/cache paths.
    let no_sandbox = if cfg!(target_os = "linux") {
        i32::from(std::env::var("NOVARUST_ENABLE_SANDBOX").as_deref() != Ok("1"))
    } else {
        // Portable Windows builds run cleanly without requiring the external MSVC sandbox lib
        // unless built with the `cef/sandbox` feature and packaged installer.
        1
    };

    let settings = Settings {
        no_sandbox,
        root_cache_path: CefString::from(paths.cef_root_cache_dir.to_string_lossy().as_ref()),
        cache_path: CefString::from(paths.cef_profile_dir.to_string_lossy().as_ref()),
        persist_session_cookies: 1,
        ..Default::default()
    };

    // 7. Initialize CEF, run the Chrome Runtime message loop, and tear down cleanly.
    let initialized = initialize(
        Some(args.as_main_args()),
        Some(&settings),
        Some(&mut app),
        std::ptr::null_mut(),
    );
    if initialized == 0 {
        error!("CEF initialization failed — ensure CEF binaries/resources are present next to the executable");
        backend.shutdown();
        std::process::exit(1);
    }

    run_message_loop();
    shutdown();
    backend.shutdown();

    if novarust_browser::cef_app::restart_requested() {
        // Only now: the profile can be open in one process at a time.
        if let Ok(exe) = std::env::current_exe() {
            let _ = std::process::Command::new(exe).spawn();
        }
    }
}

/// Logs to `ryoku.log` beside the executable, started afresh each time.
fn start_log() {
    let file = std::env::current_exe()
        .ok()
        .and_then(|exe| std::fs::File::create(exe.with_file_name("ryoku.log")).ok());
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let log = tracing_subscriber::fmt().with_env_filter(filter);
    match file {
        Some(f) => log
            .with_ansi(false)
            .with_writer(std::sync::Mutex::new(f))
            .init(),
        None => log.init(),
    }
    std::panic::set_hook(Box::new(|info| error!("Panic: {info}")));
}
