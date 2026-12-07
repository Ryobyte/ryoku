use directories::ProjectDirs;
use std::path::PathBuf;

/// Cross-platform OS-native directory layout for NovaRust Browser.
///
/// - **Windows**: `%APPDATA%\novarust\browser` (roaming/config) & `%LOCALAPPDATA%\novarust\browser` (cache/CEF profile).
/// - **Linux**: `~/.config/novarust-browser` (config), `~/.local/share/novarust-browser` (data), `~/.cache/novarust-browser` (cache).
#[derive(Debug, Clone)]
pub struct BrowserPaths {
    /// CEF `root_cache_path` storing persistent Chrome Runtime profiles, extensions, cookies, bookmarks, and history.
    pub cef_root_cache_dir: PathBuf,
    /// Active CEF user profile cache path (`cef_root_cache_dir/Default`).
    pub cef_profile_dir: PathBuf,
    /// Directory where the embedded Built-in Companion Extension (Themes + Local Vault) is materialized.
    pub builtin_extension_dir: PathBuf,
    /// Optional user directory for additional unpacked Chrome extensions auto-loaded on startup.
    pub user_extensions_dir: PathBuf,
    /// Persistent SQLite path for the L2 metasearch cache.
    pub metasearch_cache_db: PathBuf,
    /// Persistent SQLite path for the AES-256-GCM encrypted local Password Vault.
    pub vault_db: PathBuf,
    /// Persistent SQLite path for the Built-in Website Theme & Dark Mode Studio rules.
    pub themes_db: PathBuf,
    /// Persistent JSON path for Browser Appearance & Tab Layout settings.
    pub appearance_file: PathBuf,
    /// Persistent state directory for the embedded `arti-client` Tor engine.
    pub arti_state_dir: PathBuf,
    /// Consensus cache directory for the embedded `arti-client` Tor engine.
    pub arti_cache_dir: PathBuf,
}

impl BrowserPaths {
    /// Resolves OS-native directories using `directories::ProjectDirs` and creates them on disk.
    pub fn resolve_and_create() -> std::io::Result<Self> {
        let paths = Self::resolve();
        paths.ensure_dirs_exist()?;
        Ok(paths)
    }

    /// Resolves OS-native paths without touching the filesystem.
    pub fn resolve() -> Self {
        if let Some(proj) = ProjectDirs::from("io", "novarust", "browser") {
            let data_local = proj.data_local_dir().to_path_buf();
            let config_dir = proj.config_dir().to_path_buf();
            let cache_dir = proj.cache_dir().to_path_buf();

            let cef_root_cache_dir = data_local.join("cef_profile");
            let cef_profile_dir = cef_root_cache_dir.join("Default");

            Self {
                cef_root_cache_dir,
                cef_profile_dir,
                builtin_extension_dir: config_dir.join("builtin_extension"),
                user_extensions_dir: config_dir.join("unpacked_extensions"),
                metasearch_cache_db: cache_dir.join("metasearch_cache.sqlite"),
                vault_db: data_local.join("vault.sqlite"),
                themes_db: config_dir.join("themes.sqlite"),
                appearance_file: config_dir.join("appearance.json"),
                arti_state_dir: data_local.join("arti").join("state"),
                arti_cache_dir: cache_dir.join("arti").join("cache"),
            }
        } else {
            let fallback = std::env::temp_dir().join("novarust-browser");
            Self::from_base_dir(fallback)
        }
    }

    /// Creates a self-contained directory layout under `base_dir` (ideal for tests or portable mode).
    pub fn from_base_dir(base_dir: PathBuf) -> Self {
        let cef_root_cache_dir = base_dir.join("cef_profile");
        let cef_profile_dir = cef_root_cache_dir.join("Default");
        Self {
            cef_root_cache_dir,
            cef_profile_dir,
            builtin_extension_dir: base_dir.join("builtin_extension"),
            user_extensions_dir: base_dir.join("unpacked_extensions"),
            metasearch_cache_db: base_dir.join("metasearch_cache.sqlite"),
            vault_db: base_dir.join("vault.sqlite"),
            themes_db: base_dir.join("themes.sqlite"),
            appearance_file: base_dir.join("appearance.json"),
            arti_state_dir: base_dir.join("arti_state"),
            arti_cache_dir: base_dir.join("arti_cache"),
        }
    }

    /// Creates all required browser, profile, extension, and database directories.
    pub fn ensure_dirs_exist(&self) -> std::io::Result<()> {
        for dir in [
            &self.cef_root_cache_dir,
            &self.cef_profile_dir,
            &self.builtin_extension_dir,
            &self.user_extensions_dir,
            &self.arti_state_dir,
            &self.arti_cache_dir,
        ] {
            std::fs::create_dir_all(dir)?;
        }
        for file_path in [&self.metasearch_cache_db, &self.vault_db, &self.themes_db] {
            if let Some(parent) = file_path.parent() {
                std::fs::create_dir_all(parent)?;
            }
        }
        Ok(())
    }

    /// Folder of the generated Chrome theme.
    pub fn theme_dir(&self) -> PathBuf {
        self.builtin_extension_dir.with_file_name("ryoku_theme")
    }

    /// Collects all unpacked extension directories to load into CEF (`builtin_extension` + user unpacked dirs).
    pub fn collect_extension_dirs(&self) -> Vec<PathBuf> {
        let mut dirs = vec![self.builtin_extension_dir.clone(), self.theme_dir()];

        if let Ok(entries) = std::fs::read_dir(&self.user_extensions_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() && path.join("manifest.json").exists() {
                    dirs.push(path);
                }
            }
        }

        dirs
    }
}
