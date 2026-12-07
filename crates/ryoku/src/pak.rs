//! Changes to Helium's own files: Ryoku's name in the `.pak` language files, and theme switching.
//!
//! Text about Helium's own online services, and all copyright and credit lines, keep Helium's name.

use flate2::{read::GzDecoder, write::GzEncoder, Compression};
use std::io::{Read, Write};
use std::path::Path;
use tracing::{info, warn};

const CREDIT: &str = "Ryoku by Ryo, based on Helium by imput (github.com/imputnet/helium, GPL-3.0). ";

/// Added to the browser's Extensions page, the only place that may reload a theme from disk.
/// The built-in extension opens the page in the background to change colors without a restart.
/// The reload has to start while the theme is off, and to end while it is on: then the browser sees
/// an update of the theme it has, and neither announces it as new nor deletes it as unused.
const RECOLOR: &str = r#"
;if(location.search==="?ryoku-theme")(async()=>{
const m=chrome.management,{id}=(await m.getAll()).find(e=>e.type==="theme"&&e.name==="Ryoku theme");
const read=new Promise(r=>m.onInstalled.addListener(e=>e.id===id&&r()));
await m.setEnabled(id,false);
chrome.developerPrivate.reload(id,{failQuietly:true});
await m.setEnabled(id,true);
await read;
document.title="ryoku-done";
})();
"#;

pub fn brand(engine: &Path) {
    let mark = engine.join("ryoku-branded-2");
    if mark.exists() {
        return;
    }
    let mut files: Vec<_> = std::fs::read_dir(engine.join("locales"))
        .map(|dir| dir.flatten().map(|f| f.path()).collect())
        .unwrap_or_default();
    files.retain(|p| p.extension().is_some_and(|e| e == "pak"));
    let done = files
        .iter()
        .filter(|p| change(p, |b| reword(std::str::from_utf8(b).ok()?).map(String::into_bytes)))
        .count();
    let recolor = change(&engine.join("resources.pak"), add_recolor);
    info!(done, recolor, "Engine files changed");
    if done > 0 && recolor {
        let _ = std::fs::write(mark, "");
    }
}

fn change(path: &Path, edit: impl Fn(&[u8]) -> Option<Vec<u8>>) -> bool {
    let Ok(old) = std::fs::read(path) else {
        return false;
    };
    let Some(new) = rewrite(&old, edit) else {
        warn!(path = %path.display(), "Not a file Ryoku understands");
        return false;
    };
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, new).is_ok() && std::fs::rename(&tmp, path).is_ok()
}

fn add_recolor(entry: &[u8]) -> Option<Vec<u8>> {
    // Only the Extensions page's script is this long and mentions both.
    if entry.len() < 50_000 || !entry.starts_with(&[0x1f, 0x8b]) {
        return None;
    }
    let mut script = String::new();
    GzDecoder::new(entry).read_to_string(&mut script).ok()?;
    if !script.contains("developerPrivate.reload") || !script.contains("extensions-manager") || script.contains("ryoku-theme") {
        return None;
    }
    script.push_str(RECOLOR);
    let mut out = GzEncoder::new(Vec::new(), Compression::default());
    out.write_all(script.as_bytes()).ok()?;
    out.finish().ok()
}

/// Version 5: header (version, encoding, counts), `count + 1` entries of id and offset, aliases
/// that point at entries by position, then the data.
fn rewrite(pak: &[u8], edit: impl Fn(&[u8]) -> Option<Vec<u8>>) -> Option<Vec<u8>> {
    let u16_at = |i: usize| Some(u16::from_le_bytes(pak.get(i..i + 2)?.try_into().ok()?) as usize);
    let u32_at = |i: usize| Some(u32::from_le_bytes(pak.get(i..i + 4)?.try_into().ok()?) as usize);
    if u32_at(0)? != 5 || *pak.get(4)? != 1 {
        return None;
    }
    let (count, aliases) = (u16_at(8)?, u16_at(10)?);
    let index = 12;
    let data = index + (count + 1) * 6 + aliases * 4;
    let mut out = pak.get(..data)?.to_vec();
    for i in 0..=count {
        let entry = index + i * 6;
        let start = u32_at(entry + 2)?;
        let here = u32::try_from(out.len()).ok()?;
        out[entry + 2..entry + 6].copy_from_slice(&here.to_le_bytes());
        if i == count {
            break;
        }
        let bytes = pak.get(start..u32_at(entry + 8)?)?;
        match edit(bytes) {
            Some(new) => out.extend_from_slice(&new),
            None => out.extend_from_slice(bytes),
        }
    }
    Some(out)
}

fn reword(text: &str) -> Option<String> {
    if !text.contains("Helium") || text.contains(CREDIT) {
        return None;
    }
    if text == "Helium services" {
        return Some("Online services (run by Helium)".into());
    }
    let lower = text.to_lowercase();
    if lower.contains("copyright") || text.contains("The Helium Authors") {
        // The short line on the About page.
        return (text.len() < 120 && !text.contains('<')).then(|| format!("{CREDIT}{text}"));
    }
    if ["imput", "license", "open source", "services", "://", "<"].iter().any(|w| lower.contains(w)) {
        return None;
    }
    Some(text.replace("Helium", "Ryoku"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_text_and_keeps_every_entry_readable() {
        let texts = ["About Helium", "nothing", "Copyright 2026 The Helium Authors."];
        let text = |b: &[u8]| reword(std::str::from_utf8(b).ok()?).map(String::into_bytes);
        let mut pak = vec![5, 0, 0, 0, 1, 0, 0, 0, 3, 0, 1, 0];
        let mut at = 12 + 4 * 6 + 4;
        for (i, t) in texts.iter().chain(&[""]).enumerate() {
            pak.extend((i as u16).to_le_bytes());
            pak.extend((at as u32).to_le_bytes());
            at += t.len();
        }
        pak.extend([9, 0, 0, 0]);
        texts.iter().for_each(|t| pak.extend(t.as_bytes()));
        let new = rewrite(&pak, text).unwrap();
        let get = |i: usize| {
            let off = |i: usize| u32::from_le_bytes(new[14 + i * 6..18 + i * 6].try_into().unwrap()) as usize;
            String::from_utf8(new[off(i)..off(i + 1)].to_vec()).unwrap()
        };
        assert_eq!(get(0), "About Ryoku");
        assert_eq!(get(1), "nothing");
        assert_eq!(get(2), format!("{CREDIT}{}", texts[2]));
        assert!(rewrite(&pak[..20], text).is_none());
    }
}
