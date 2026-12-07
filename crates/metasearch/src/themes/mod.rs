use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use thiserror::Error;
use url::Url;

/// Built-in website theme presets usable globally or per-site (e.g., Pinterest -> Dark Mode).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreset {
    Off,
    SmartDark,
    Amoled,
    Midnight,
    Nord,
    Dracula,
    Sepia,
    Custom,
}

impl ThemePreset {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::SmartDark => "smart_dark",
            Self::Amoled => "amoled",
            Self::Midnight => "midnight",
            Self::Nord => "nord",
            Self::Dracula => "dracula",
            Self::Sepia => "sepia",
            Self::Custom => "custom",
        }
    }

    pub fn from_str_lossy(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "smart_dark" | "dark" => Self::SmartDark,
            "amoled" | "black" => Self::Amoled,
            "midnight" => Self::Midnight,
            "nord" => Self::Nord,
            "dracula" => Self::Dracula,
            "sepia" | "warm" => Self::Sepia,
            "custom" => Self::Custom,
            _ => Self::Off,
        }
    }

    pub fn all_metadata() -> Vec<ThemePresetMeta> {
        vec![
            ThemePresetMeta {
                id: "off",
                name: "Original",
                description: "Keep website's native colors untouched",
                preview_bg: "#ffffff",
                preview_fg: "#111827",
                preview_accent: "#2563eb",
            },
            ThemePresetMeta {
                id: "smart_dark",
                name: "Smart Dark",
                description: "Intelligent dark mode preserving photos, pins & videos",
                preview_bg: "#12151c",
                preview_fg: "#e5e7eb",
                preview_accent: "#38bdf8",
            },
            ThemePresetMeta {
                id: "amoled",
                name: "AMOLED Black",
                description: "True pitch-black background for high contrast & OLED displays",
                preview_bg: "#000000",
                preview_fg: "#f3f4f6",
                preview_accent: "#22d3ee",
            },
            ThemePresetMeta {
                id: "midnight",
                name: "Midnight Blue",
                description: "Deep slate-navy palette with gentle low-glare contrast",
                preview_bg: "#0b1120",
                preview_fg: "#dbeafe",
                preview_accent: "#60a5fa",
            },
            ThemePresetMeta {
                id: "nord",
                name: "Nord Arctic",
                description: "Calm polar-night slate and frost tones",
                preview_bg: "#2e3440",
                preview_fg: "#eceff4",
                preview_accent: "#88c0d0",
            },
            ThemePresetMeta {
                id: "dracula",
                name: "Dracula",
                description: "Rich dark violet-charcoal theme with vibrant accents",
                preview_bg: "#282a36",
                preview_fg: "#f8f8f2",
                preview_accent: "#bd93f9",
            },
            ThemePresetMeta {
                id: "sepia",
                name: "Warm Sepia",
                description: "Soft paper tint reducing blue light for long reading",
                preview_bg: "#f4ecd8",
                preview_fg: "#3b2f2f",
                preview_accent: "#b45309",
            },
            ThemePresetMeta {
                id: "custom",
                name: "Custom Theme",
                description: "Pick your own background, text, accent colors & custom CSS",
                preview_bg: "#18181b",
                preview_fg: "#fafafa",
                preview_accent: "#f472b6",
            },
        ]
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ThemePresetMeta {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub preview_bg: &'static str,
    pub preview_fg: &'static str,
    pub preview_accent: &'static str,
}

/// Global (`"*"`) or per-site (e.g., `"pinterest.com"`) theme configuration rule.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SiteThemeRule {
    /// `"*"` for global default, or normalized hostname like `"pinterest.com"`.
    pub host: String,
    pub enabled: bool,
    pub preset: ThemePreset,
    /// Brightness percentage (50..=150, default 100).
    pub brightness: i32,
    /// Contrast percentage (50..=150, default 100).
    pub contrast: i32,
    /// Sepia filter percentage (0..=100, default 0).
    pub sepia: i32,
    /// Grayscale percentage (0..=100, default 0).
    pub grayscale: i32,
    /// Custom background hex color (used in `custom` preset).
    pub bg_color: String,
    /// Custom text hex color (used in `custom` preset).
    pub text_color: String,
    /// Custom link/accent hex color (used in `custom` preset).
    pub accent_color: String,
    /// Optional user-defined CSS injected into matching sites.
    pub custom_css: String,
    #[serde(default)]
    pub updated_at: i64,
}

impl Default for SiteThemeRule {
    fn default() -> Self {
        Self {
            host: "*".to_string(),
            enabled: false,
            preset: ThemePreset::Off,
            brightness: 100,
            contrast: 100,
            sepia: 0,
            grayscale: 0,
            bg_color: "#12151c".to_string(),
            text_color: "#e6ecf5".to_string(),
            accent_color: "#38bdf8".to_string(),
            custom_css: String::new(),
            updated_at: 0,
        }
    }
}

/// Resolved rule returned for a specific website, indicating whether it came from a site override or global default.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolvedSiteTheme {
    pub requested_host: String,
    pub matched_scope: String,
    pub is_site_override: bool,
    pub rule: SiteThemeRule,
}

#[derive(Debug, Error)]
pub enum ThemeStoreError {
    #[error("Failed to create theme store directory: {0}")]
    Io(#[from] std::io::Error),

    #[error("SQLite theme store error: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

/// Local SQLite store for global and per-site website themes & dark mode rules.
#[derive(Clone)]
pub struct ThemeStore {
    conn: Arc<Mutex<Connection>>,
}

impl ThemeStore {
    pub fn open(path: Option<PathBuf>) -> Result<Self, ThemeStoreError> {
        let resolved = path.unwrap_or_else(default_themes_path);
        let conn = if resolved == Path::new(":memory:") {
            Connection::open_in_memory()?
        } else {
            if let Some(parent) = resolved.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let c = Connection::open(&resolved)?;
            c.pragma_update(None, "journal_mode", "WAL")?;
            c
        };

        init_schema(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    pub fn open_in_memory() -> Result<Self, ThemeStoreError> {
        Self::open(Some(PathBuf::from(":memory:")))
    }

    /// Lists all saved theme rules (global `"*"` first, then per-site overrides alphabetically).
    pub fn list_rules(&self) -> Result<Vec<SiteThemeRule>, ThemeStoreError> {
        let conn = self.conn.lock().expect("theme mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT host, enabled, preset, brightness, contrast, sepia, grayscale,
                    bg_color, text_color, accent_color, custom_css, updated_at
             FROM theme_rules
             ORDER BY CASE WHEN host = '*' THEN 0 ELSE 1 END, host ASC",
        )?;

        let rows = stmt.query_map([], map_row)?;
        let mut rules = Vec::new();
        for row in rows {
            rules.push(row?);
        }
        Ok(rules)
    }

    /// Inserts or updates a global (`"*"`) or per-site theme rule.
    pub fn upsert_rule(&self, mut rule: SiteThemeRule) -> Result<SiteThemeRule, ThemeStoreError> {
        rule.host = normalize_host_scope(&rule.host);
        rule.brightness = rule.brightness.clamp(50, 150);
        rule.contrast = rule.contrast.clamp(50, 150);
        rule.sepia = rule.sepia.clamp(0, 100);
        rule.grayscale = rule.grayscale.clamp(0, 100);
        rule.updated_at = unix_epoch_secs();

        let conn = self.conn.lock().expect("theme mutex poisoned");
        conn.execute(
            "INSERT INTO theme_rules (
                host, enabled, preset, brightness, contrast, sepia, grayscale,
                bg_color, text_color, accent_color, custom_css, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(host) DO UPDATE SET
                enabled = excluded.enabled,
                preset = excluded.preset,
                brightness = excluded.brightness,
                contrast = excluded.contrast,
                sepia = excluded.sepia,
                grayscale = excluded.grayscale,
                bg_color = excluded.bg_color,
                text_color = excluded.text_color,
                accent_color = excluded.accent_color,
                custom_css = excluded.custom_css,
                updated_at = excluded.updated_at",
            params![
                &rule.host,
                if rule.enabled { 1i64 } else { 0i64 },
                rule.preset.as_str(),
                rule.brightness,
                rule.contrast,
                rule.sepia,
                rule.grayscale,
                &rule.bg_color,
                &rule.text_color,
                &rule.accent_color,
                &rule.custom_css,
                rule.updated_at,
            ],
        )?;

        Ok(rule)
    }

    /// Deletes a per-site override (or resets global rule).
    pub fn delete_rule(&self, host: &str) -> Result<bool, ThemeStoreError> {
        let normalized = normalize_host_scope(host);
        let conn = self.conn.lock().expect("theme mutex poisoned");
        let rows = conn.execute("DELETE FROM theme_rules WHERE host = ?1", params![normalized])?;
        Ok(rows > 0)
    }

    /// Resolves the active theme for a host: exact host -> parent registrable domain -> global `"*"` -> Off default.
    pub fn resolve_for_host(&self, raw_host: &str) -> Result<ResolvedSiteTheme, ThemeStoreError> {
        let normalized = normalize_host_scope(raw_host);
        let conn = self.conn.lock().expect("theme mutex poisoned");

        // Build lookup candidates from most specific to least specific (e.g., `fr.pinterest.com` -> `pinterest.com`).
        let mut candidates = Vec::new();
        if normalized != "*" && !normalized.is_empty() {
            candidates.push(normalized.clone());
            let parts: Vec<&str> = normalized.split('.').collect();
            if parts.len() > 2 {
                candidates.push(parts[parts.len() - 2..].join("."));
            }
        }

        for candidate in candidates {
            if let Some(rule) = query_rule(&conn, &candidate)? {
                return Ok(ResolvedSiteTheme {
                    requested_host: normalized,
                    matched_scope: candidate,
                    is_site_override: true,
                    rule,
                });
            }
        }

        if let Some(global_rule) = query_rule(&conn, "*")? {
            return Ok(ResolvedSiteTheme {
                requested_host: normalized,
                matched_scope: "*".to_string(),
                is_site_override: false,
                rule: global_rule,
            });
        }

        Ok(ResolvedSiteTheme {
            requested_host: normalized,
            matched_scope: "*".to_string(),
            is_site_override: false,
            rule: SiteThemeRule::default(),
        })
    }
}

fn query_rule(conn: &Connection, host: &str) -> Result<Option<SiteThemeRule>, rusqlite::Error> {
    conn.query_row(
        "SELECT host, enabled, preset, brightness, contrast, sepia, grayscale,
                bg_color, text_color, accent_color, custom_css, updated_at
         FROM theme_rules WHERE host = ?1",
        params![host],
        map_row,
    )
    .optional()
}

fn map_row(row: &rusqlite::Row<'_>) -> Result<SiteThemeRule, rusqlite::Error> {
    let enabled_int: i64 = row.get(1)?;
    let preset_str: String = row.get(2)?;
    Ok(SiteThemeRule {
        host: row.get(0)?,
        enabled: enabled_int != 0,
        preset: ThemePreset::from_str_lossy(&preset_str),
        brightness: row.get(3)?,
        contrast: row.get(4)?,
        sepia: row.get(5)?,
        grayscale: row.get(6)?,
        bg_color: row.get(7)?,
        text_color: row.get(8)?,
        accent_color: row.get(9)?,
        custom_css: row.get(10)?,
        updated_at: row.get(11)?,
    })
}

pub fn normalize_host_scope(input: &str) -> String {
    let trimmed = input.trim();
    if trimmed.is_empty() || trimmed == "*" || trimmed.eq_ignore_ascii_case("global") {
        return "*".to_string();
    }
    if let Ok(url) = Url::parse(trimmed) {
        if let Some(host) = url.host_str() {
            return host.to_ascii_lowercase().trim_start_matches("www.").to_string();
        }
    }
    trimmed
        .to_ascii_lowercase()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .split('/')
        .next()
        .unwrap_or_default()
        .split(':')
        .next()
        .unwrap_or_default()
        .trim_start_matches("www.")
        .to_string()
}

fn default_themes_path() -> PathBuf {
    if let Some(dirs) = directories::ProjectDirs::from("io", "novarust", "browser") {
        dirs.config_dir().join("themes.sqlite")
    } else {
        std::env::temp_dir()
            .join("novarust-browser")
            .join("themes.sqlite")
    }
}

fn init_schema(conn: &Connection) -> Result<(), rusqlite::Error> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS theme_rules (
            host TEXT PRIMARY KEY,
            enabled INTEGER NOT NULL,
            preset TEXT NOT NULL,
            brightness INTEGER NOT NULL,
            contrast INTEGER NOT NULL,
            sepia INTEGER NOT NULL,
            grayscale INTEGER NOT NULL,
            bg_color TEXT NOT NULL,
            text_color TEXT NOT NULL,
            accent_color TEXT NOT NULL,
            custom_css TEXT NOT NULL,
            updated_at INTEGER NOT NULL
        );",
    )
}

fn unix_epoch_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_per_site_override_before_global_default() {
        let store = ThemeStore::open_in_memory().unwrap();

        // Set global default to Midnight
        store
            .upsert_rule(SiteThemeRule {
                host: "*".to_string(),
                enabled: true,
                preset: ThemePreset::Midnight,
                ..Default::default()
            })
            .unwrap();

        // Set Pinterest specifically to AMOLED
        store
            .upsert_rule(SiteThemeRule {
                host: "https://www.pinterest.com/ideas/".to_string(),
                enabled: true,
                preset: ThemePreset::Amoled,
                brightness: 95,
                contrast: 108,
                ..Default::default()
            })
            .unwrap();

        // Any Pinterest subdomain resolves to Pinterest override
        let pin = store.resolve_for_host("www.pinterest.com").unwrap();
        assert!(pin.is_site_override);
        assert_eq!(pin.matched_scope, "pinterest.com");
        assert_eq!(pin.rule.preset, ThemePreset::Amoled);
        assert_eq!(pin.rule.brightness, 95);

        // Unrelated site falls back to global Midnight
        let other = store.resolve_for_host("example.org").unwrap();
        assert!(!other.is_site_override);
        assert_eq!(other.matched_scope, "*");
        assert_eq!(other.rule.preset, ThemePreset::Midnight);
    }
}
