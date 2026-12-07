use serde_json::{json, Map, Value};
use std::path::Path;
use tracing::{debug, warn};

/// Configures Chromium Chrome Runtime's `Default/Preferences` file inside the persistent profile
/// so the homepage, startup page, and native Omnibox default search engine point directly to
/// our live local embedded metasearch server (`http://127.0.0.1:<ephemeral_port>`).
///
/// Existing user preferences (bookmarks, cookies, installed Chrome Web Store extensions, history)
/// are preserved untouched.
pub fn sync_chrome_profile_preferences(
    profile_dir: &Path,
    metasearch_base_url: &str,
    vertical_tabs: bool,
    light: bool,
) -> std::io::Result<()> {
    std::fs::create_dir_all(profile_dir)?;
    let prefs_path = profile_dir.join("Preferences");

    let mut root: Map<String, Value> = if prefs_path.exists() {
        match std::fs::read_to_string(&prefs_path)
            .ok()
            .and_then(|txt| serde_json::from_str::<Value>(&txt).ok())
        {
            Some(Value::Object(map)) => map,
            _ => {
                warn!(path = %prefs_path.display(), "Existing Preferences JSON unreadable; creating clean object");
                Map::new()
            }
        }
    } else {
        Map::new()
    };

    let base = metasearch_base_url.trim_end_matches('/');
    let home_url = format!("{base}/");
    let search_template = format!("{base}/search?q={{searchTerms}}");

    root.insert("homepage".to_string(), Value::String(home_url.clone()));
    root.insert("homepage_is_newtabpage".to_string(), Value::Bool(false));

    // Configure startup URLs to open NovaRust Metasearch Home
    let session = root
        .entry("session".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if let Value::Object(session_map) = session {
        session_map.insert("restore_on_startup".to_string(), json!(4));
        session_map.insert("startup_urls".to_string(), json!([home_url]));
    }

    // Point Chrome Runtime's Omnibox default search engine to our native metasearch server
    root.insert(
        "default_search_provider_data".to_string(),
        json!({
            "template_url_data": {
                "short_name": "Ryoku",
                "keyword": "nr",
                "url": search_template,
                "safe_for_autoreplace": true,
                "is_active": 1
            }
        }),
    );

    // Ensure browser UI shows bookmarks bar & home button cleanly
    let browser_section = root
        .entry("browser".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if let Value::Object(browser_map) = browser_section {
        browser_map
            .entry("show_home_button".to_string())
            .or_insert(Value::Bool(true));
        // Light or dark; the toolbar colors come from our theme (see `theme.rs`).
        let theme = browser_map
            .entry("theme".to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if let Value::Object(map) = theme {
            map.insert("color_scheme2".to_string(), json!(if light { 1 } else { 2 }));
            map.insert("user_color2".to_string(), json!(0));
        }
    }

    // Ryoku restores tabs itself, so Chrome must not offer to after an unclean exit.
    let profile = root
        .entry("profile".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if let Value::Object(map) = profile {
        map.insert("exit_type".to_string(), json!("Normal"));
        map.insert("exited_cleanly".to_string(), json!(true));
    }

    // In one-window mode the sidebar covers the vertical tab strip, so the strip has to be there.
    let vertical = root
        .entry("vertical_tabs".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if let Value::Object(map) = vertical {
        map.insert("enabled".to_string(), Value::Bool(vertical_tabs));
    }

    let serialized = serde_json::to_string_pretty(&Value::Object(root))
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
    std::fs::write(&prefs_path, serialized)?;

    debug!(
        prefs = %prefs_path.display(),
        metasearch = %base,
        "Synced Chrome Runtime Preferences with live metasearch port"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_existing_prefs_while_updating_metasearch_port() {
        let tmp = std::env::temp_dir().join(format!(
            "novarust_prefs_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        // Simulate an existing user preference (e.g., extensions settings)
        std::fs::write(
            tmp.join("Preferences"),
            r#"{"extensions":{"theme":{"id":"custom-ext"}}}"#,
        )
        .unwrap();

        sync_chrome_profile_preferences(&tmp, "http://127.0.0.1:49152", true, false).unwrap();

        let content = std::fs::read_to_string(tmp.join("Preferences")).unwrap();
        let parsed: Value = serde_json::from_str(&content).unwrap();
        assert_eq!(parsed["extensions"]["theme"]["id"], "custom-ext");
        assert_eq!(parsed["homepage"], "http://127.0.0.1:49152/");
        assert_eq!(
            parsed["default_search_provider_data"]["template_url_data"]["url"],
            "http://127.0.0.1:49152/search?q={searchTerms}"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
