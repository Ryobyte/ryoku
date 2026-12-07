//! Gives the engine's `chrome.exe` Ryoku's name and icon, which is what Task Manager shows.
//!
//! Its copyright and company lines stay Helium's. Only bytes that are already there change, so
//! nothing in the file moves; the signature no longer matches and is taken off.

use std::path::Path;
use tracing::{info, warn};

const ICONS: [(u8, &[u8]); 7] = [
    (16, include_bytes!("../icons/16.png")),
    (24, include_bytes!("../icons/24.png")),
    (32, include_bytes!("../icons/32.png")),
    (48, include_bytes!("../icons/48.png")),
    (64, include_bytes!("../icons/64.png")),
    (128, include_bytes!("../icons/128.png")),
    (0, include_bytes!("../icons/256.png")), // 0 stands for 256
];
const RT_ICON: u32 = 3;
const RT_GROUP_ICON: u32 = 14;
const RT_VERSION: u32 = 16;

/// The engine's own copy, kept in case Windows refuses the changed one.
pub fn original(program: &Path) -> std::path::PathBuf {
    program.with_file_name("chrome.exe.original")
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn brand(program: &Path) {
    let keep = original(program);
    if keep.exists() {
        return;
    }
    let Ok(old) = std::fs::read(program) else { return };
    let Some(new) = changed(&old) else {
        warn!("chrome.exe is not laid out as expected; it keeps Helium's name");
        return;
    };
    let tmp = program.with_file_name("chrome.exe.new");
    let done = std::fs::write(&tmp, new).is_ok()
        && std::fs::write(&keep, old).is_ok()
        && std::fs::rename(&tmp, program).is_ok();
    if !done {
        let _ = std::fs::remove_file(&keep);
    }
    info!(done, "Name and icon of chrome.exe");
}

fn u16_at(d: &[u8], i: usize) -> Option<usize> {
    Some(u16::from_le_bytes(d.get(i..i + 2)?.try_into().ok()?) as usize)
}

fn u32_at(d: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(i..i + 4)?.try_into().ok()?))
}

/// One resource: its type, id, where its size is written, where its data starts, and its size.
struct Resource {
    kind: u32,
    id: u32,
    entry: usize,
    start: usize,
    size: usize,
}

fn changed(exe: &[u8]) -> Option<Vec<u8>> {
    let mut out = exe.to_vec();
    let pe = u32_at(exe, 0x3c)? as usize;
    if exe.get(pe..pe + 4)? != b"PE\0\0" || u16_at(exe, pe + 24)? != 0x20b {
        return None; // not a 64-bit program
    }
    let dirs = pe + 24 + 112;
    let (res_rva, cert, cert_len) = (
        u32_at(exe, dirs + 2 * 8)?,
        u32_at(exe, dirs + 4 * 8)? as usize,
        u32_at(exe, dirs + 4 * 8 + 4)? as usize,
    );
    // The section that holds the resources gives the way from addresses to places in the file.
    let sections = pe + 24 + u16_at(exe, pe + 20)?;
    let (va, raw) = (0..u16_at(exe, pe + 6)?).find_map(|i| {
        let s = sections + i * 40;
        let (size, va, raw) = (u32_at(exe, s + 8)?, u32_at(exe, s + 12)?, u32_at(exe, s + 20)?);
        (va..va + size).contains(&res_rva).then_some((va, raw))
    })?;
    let place = |rva: u32| Some(rva.checked_sub(va)?.checked_add(raw)? as usize);
    let root = place(res_rva)?;

    let children = |dir: usize| -> Option<Vec<(u32, u32)>> {
        let count = u16_at(exe, dir + 12)? + u16_at(exe, dir + 14)?;
        (0..count)
            .map(|i| Some((u32_at(exe, dir + 16 + i * 8)?, u32_at(exe, dir + 20 + i * 8)?)))
            .collect()
    };
    let below = |offset: u32| root + (offset & 0x7fff_ffff) as usize;
    let mut all = Vec::new();
    for (kind, dir) in children(root)? {
        if ![RT_ICON, RT_GROUP_ICON, RT_VERSION].contains(&kind) {
            continue;
        }
        for (id, dir) in children(below(dir))? {
            for (_, leaf) in children(below(dir))? {
                let entry = below(leaf);
                let start = place(u32_at(exe, entry)?)?;
                let size = u32_at(exe, entry + 4)? as usize;
                exe.get(start..start + size)?;
                all.push(Resource { kind, id, entry: entry + 4, start, size });
            }
        }
    }

    // The name. `The Helium Authors` does not match: nothing but the name is between the zeros.
    let wide = |s: &str| s.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<u8>>();
    let (from, to) = (wide("\0Helium\0"), wide("\0Ryoku\0\0"));
    let mut renamed = 0;
    for r in all.iter().filter(|r| r.kind == RT_VERSION) {
        for i in r.start..(r.start + r.size).saturating_sub(from.len()) {
            if out[i..i + from.len()] == from[..] {
                out[i..i + to.len()].copy_from_slice(&to);
                renamed += 1;
            }
        }
    }
    if renamed == 0 {
        return None;
    }

    // The icon: the first group, in the file's own order, is the program's.
    if let Some(group) = all.iter().find(|r| r.kind == RT_GROUP_ICON) {
        for i in 0..u16_at(exe, group.start + 4)? {
            let g = group.start + 6 + i * 14;
            let Some((_, png)) = ICONS.iter().find(|(size, _)| exe.get(g) == Some(size)) else {
                continue;
            };
            let id = u16_at(exe, g + 12)? as u32;
            let Some(icon) = all.iter().find(|r| r.kind == RT_ICON && r.id == id) else {
                continue;
            };
            if png.len() > icon.size {
                continue;
            }
            out[icon.start..icon.start + icon.size].fill(0);
            out[icon.start..icon.start + png.len()].copy_from_slice(png);
            let len = (png.len() as u32).to_le_bytes();
            out[icon.entry..icon.entry + 4].copy_from_slice(&len);
            out.get_mut(g + 8..g + 12)?.copy_from_slice(&len);
        }
    }

    // The signature, which is the last thing in the file.
    if cert != 0 && cert + cert_len == out.len() {
        out.truncate(cert);
        out[dirs + 32..dirs + 40].fill(0);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    #[test]
    fn leaves_other_files_alone() {
        assert!(super::changed(b"MZ").is_none());
        assert!(super::changed(&[0; 4096]).is_none());
    }

    /// `RYOKU_TEST_EXE=chrome.exe cargo test -p ryoku` writes the changed copy to check by hand.
    #[test]
    fn changes_the_real_engine_when_given() {
        if let Ok(path) = std::env::var("RYOKU_TEST_EXE") {
            let new = super::changed(&std::fs::read(&path).unwrap()).expect("not changed");
            std::fs::write("/tmp/ryoku-chrome.exe", new).unwrap();
        }
    }
}
