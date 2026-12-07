use rust_embed::Embed;
use std::borrow::Cow;
use std::path::Path;

#[derive(Embed)]
#[folder = "assets/"]
pub struct UiAssets;

#[derive(Embed)]
#[folder = "extension/"]
pub struct BuiltinExtensionAssets;

/// An embedded static frontend asset with its resolved MIME type.
#[derive(Debug, Clone)]
pub struct EmbeddedAsset {
    pub bytes: Cow<'static, [u8]>,
    pub mime_type: String,
}

/// Retrieves an embedded web UI asset by relative path (e.g., `"css/styles.css"`).
pub fn get_asset(path: &str) -> Option<EmbeddedAsset> {
    let normalized = path.trim_start_matches('/');
    let file = UiAssets::get(normalized)?;
    let mime_type = mime_guess::from_path(normalized)
        .first_or_octet_stream()
        .to_string();
    Some(EmbeddedAsset {
        bytes: file.data,
        mime_type,
    })
}

/// Retrieves a UTF-8 text asset (HTML/CSS/JS) by relative path.
pub fn get_asset_str(path: &str) -> Option<String> {
    let asset = get_asset(path)?;
    String::from_utf8(asset.bytes.into_owned()).ok()
}

/// Materializes the embedded Built-in Companion Extension (Website Theme Studio + Local Password Vault)
/// into `target_dir` and writes `runtime_config.json` with the active local server URL and session token.
pub fn materialize_builtin_extension(
    target_dir: &Path,
    api_base_url: &str,
    session_token: &str,
) -> std::io::Result<()> {
    std::fs::create_dir_all(target_dir)?;

    for file_path in BuiltinExtensionAssets::iter() {
        let rel = file_path.as_ref();
        if let Some(embedded) = BuiltinExtensionAssets::get(rel) {
            let dest = target_dir.join(rel);
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&dest, embedded.data.as_ref())?;
        }
    }

    let runtime_cfg = format!(
        "{{\n  \"apiBaseUrl\": \"{}\",\n  \"sessionToken\": \"{}\"\n}}\n",
        api_base_url.trim_end_matches('/'),
        session_token
    );
    std::fs::write(target_dir.join("runtime_config.json"), runtime_cfg)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embeds_all_core_ui_assets() {
        for required in [
            "index.html",
            "search.html",
            "settings.html",
            "themes.html",
            "vault.html",
            "shell-topbar.html",
            "shell-sidebar.html",
            "css/styles.css",
            "css/shell.css",
            "js/theme.js",
            "js/home.js",
            "js/search.js",
            "js/settings.js",
            "js/themes.js",
            "js/vault.js",
            "js/shell-topbar.js",
            "js/shell-sidebar.js",
        ] {
            let asset = get_asset(required).unwrap_or_else(|| panic!("missing asset: {required}"));
            assert!(!asset.bytes.is_empty(), "asset {required} should not be empty");
        }
    }

    #[test]
    fn embeds_builtin_companion_extension_files() {
        for required in [
            "manifest.json",
            "background.js",
            "content.js",
            "popup.html",
            "popup.css",
            "popup.js",
        ] {
            let file = BuiltinExtensionAssets::get(required)
                .unwrap_or_else(|| panic!("missing extension file: {required}"));
            assert!(!file.data.is_empty());
        }
    }

    #[test]
    fn detects_mime_types() {
        let css = get_asset("css/styles.css").unwrap();
        assert!(css.mime_type.contains("text/css"));
        let js = get_asset("js/search.js").unwrap();
        assert!(js.mime_type.contains("javascript"));
    }
}
