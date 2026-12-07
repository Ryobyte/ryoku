//! Chrome's toolbar takes exact colors only from a theme extension, so Ryoku writes one at start-up.
//!
//! Its folder never moves: Chrome then sees the same theme with new colors, and applies it without
//! asking.

use metasearch::BrowserAppearance;
use serde_json::json;
use std::path::Path;

/// Fixes the theme's id, which follows from it.
const KEY: &str = "MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEAugzMflm9KWE2YKhas0cq2jIgMP2kmJW9KxixOfc7ATtdBNBlN13Bm8kjzXJMkvBYHXpMXsLfI03fVIqe35sLjARoHqVZGB/B7zW6W6Hn3BQ7WXSCvtCkOmDZK2OUD+2CCYas6zm/HFxJ5uFIuaXJPbJAHQeIY28howpb0Xx8RpF75YuzgSnI85m4yhLVQcBeK0RF0/Uud2osGIo01OpDdgXaJ7UifyIc6Z6vPhVuRlSFzq8bel2I3h8uhLSrsMgfCWHXzZda44p1hqHu2kOw6JF6kuLyyVHNllu9IzN70aTuU81pPAg1KDH2SluuvMUzp2/i9c6JlPnwYLazj2tIhwIDAQAB";
#[allow(dead_code)]
pub const ID: &str = "ggillkpencmkomiplmjneejlegeiihlg";

pub fn write(dir: &Path, app: &BrowserAppearance) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    // Built from the previous colors.
    let _ = std::fs::remove_file(dir.join("Cached Theme.pak"));

    let chrome = app.chrome_hex();
    let light = app.is_light();
    let (text, muted) = if light {
        ([26, 29, 35], [82, 90, 102])
    } else {
        ([236, 238, 242], [178, 184, 194])
    };
    let field = if light {
        "#ffffff".to_string()
    } else {
        metasearch::shell::mix(&chrome, "#ffffff", 9)
    };
    let page = app.page_hex();
    // Reading this takes the browser a moment, off its main thread. Changing colors
    // while it runs depends on that reading not being quicker (crates/ryoku/src/pak.rs).
    let words = dir.join("_locales").join("en");
    if !words.join("messages.json").exists() {
        std::fs::create_dir_all(&words)?;
        let filler: Vec<String> = (0..8_000).map(|i| format!(r#""w{i}":{{"message":"w"}}"#)).collect();
        std::fs::write(words.join("messages.json"), format!("{{{}}}", filler.join(",")))?;
    }
    // Always a new version, so a running browser can tell when it has read the new colors.
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let version = format!("1.{}.{}.{}", ms >> 32 & 0xffff, ms >> 16 & 0xffff, ms & 0xffff);
    let manifest = json!({
        "manifest_version": 3,
        "key": KEY,
        "default_locale": "en",
        "name": "Ryoku theme",
        "version": version,
        "theme": { "colors": {
            "frame": rgb(&chrome),
            "frame_inactive": rgb(&chrome),
            "toolbar": rgb(&chrome),
            "toolbar_text": text,
            "toolbar_button_icon": muted,
            "tab_text": text,
            "tab_background_text": muted,
            "bookmark_text": muted,
            "omnibox_background": rgb(&field),
            "omnibox_text": text,
            "ntp_background": rgb(&page),
            "ntp_text": text,
        }}
    });
    std::fs::write(
        dir.join("manifest.json"),
        serde_json::to_string_pretty(&manifest)?,
    )
}

fn rgb(hex: &str) -> [u8; 3] {
    let n = u32::from_str_radix(hex.trim_start_matches('#'), 16).unwrap_or(0x171615);
    [(n >> 16) as u8, (n >> 8) as u8, n as u8]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_a_theme_in_the_users_colors() {
        let dir = std::env::temp_dir().join(format!("ryoku_theme_{}", std::process::id()));
        let mut app = BrowserAppearance::default();
        app.custom_bg = "#000000".to_string();
        write(&dir, &app).unwrap();
        let text = std::fs::read_to_string(dir.join("manifest.json")).unwrap();
        let m: serde_json::Value = serde_json::from_str(&text).unwrap();
        let toolbar = m["theme"]["colors"]["toolbar"][0].as_u64().unwrap();
        assert!(toolbar < 30, "black stays close to black, got {toolbar}");
        let _ = std::fs::remove_dir_all(dir);
    }
}
