//! Windows only: gives Helium's windows Ryoku's icon, and makes a pinned taskbar button start Ryoku.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;
use windows::core::{BOOL, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, WPARAM};
use windows::Win32::Storage::EnhancedStorage::{
    PKEY_AppUserModel_ID, PKEY_AppUserModel_RelaunchCommand,
    PKEY_AppUserModel_RelaunchDisplayNameResource, PKEY_AppUserModel_RelaunchIconResource,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, TerminateProcess, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
};
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::Shell::{SHChangeNotify, SHCNE_ASSOCCHANGED, SHCNF_IDLIST};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindow, GetWindowThreadProcessId, IsWindowVisible, LoadImageW,
    MessageBoxW, PostMessageW, SendNotifyMessageW, GW_OWNER, ICON_BIG, ICON_SMALL, IMAGE_ICON,
    LR_DEFAULTCOLOR, MB_ICONERROR, WM_CLOSE, WM_SETICON,
};

pub fn message(text: &str) {
    let (text, title) = (HSTRING::from(text), HSTRING::from("Ryoku"));
    unsafe {
        MessageBoxW(None, &text, &title, MB_ICONERROR);
    }
}

extern "system" fn collect(hwnd: HWND, list: LPARAM) -> BOOL {
    unsafe { (*(list.0 as *mut Vec<HWND>)).push(hwnd) };
    BOOL(1)
}

/// Helium's main windows, with their process ids.
fn browser_windows() -> Vec<(HWND, u32)> {
    let mut all: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM(&mut all as *mut _ as isize));
        all.into_iter()
            .filter(|&w| {
                let mut class = [0u16; 32];
                let n = GetClassNameW(w, &mut class) as usize;
                String::from_utf16_lossy(&class[..n]) == "Chrome_WidgetWin_1"
                    && IsWindowVisible(w).as_bool()
                    && GetWindow(w, GW_OWNER).map_or(true, |o| o.is_invalid())
            })
            .map(|w| {
                let mut pid = 0;
                GetWindowThreadProcessId(w, Some(&mut pid));
                (w, pid)
            })
            .collect()
    }
}

pub fn close_windows(engine: &Path) {
    for (w, pid) in browser_windows() {
        if is(pid, engine) {
            unsafe {
                let _ = PostMessageW(Some(w), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }
}

pub fn has_window(engine: &Path) -> bool {
    browser_windows().into_iter().any(|(_, pid)| is(pid, engine))
}

/// The ids of every process of this engine, and no other Chromium browser's.
pub fn processes(engine: &Path) -> Vec<u32> {
    let mut found = Vec::new();
    let file = engine.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
    unsafe {
        let Ok(list) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return found;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut more = Process32FirstW(list, &mut entry).is_ok();
        while more {
            let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(0);
            let name = String::from_utf16_lossy(&entry.szExeFile[..len]).to_lowercase();
            if name == file && is(entry.th32ProcessID, engine) {
                found.push(entry.th32ProcessID);
            }
            more = Process32NextW(list, &mut entry).is_ok();
        }
        let _ = CloseHandle(list);
    }
    found
}

pub fn end_processes(engine: &Path) -> usize {
    let mut ended = 0;
    for pid in processes(engine) {
        unsafe {
            if let Ok(process) = OpenProcess(PROCESS_TERMINATE, false, pid) {
                ended += usize::from(TerminateProcess(process, 0).is_ok());
                let _ = CloseHandle(process);
            }
        }
    }
    ended
}

fn program_of(pid: u32) -> Option<PathBuf> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut name = [0u16; 1024];
        let mut len = name.len() as u32;
        let ok = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(name.as_mut_ptr()), &mut len);
        let _ = CloseHandle(process);
        ok.ok()?;
        Some(PathBuf::from(String::from_utf16_lossy(&name[..len as usize])))
    }
}

fn is(pid: u32, engine: &Path) -> bool {
    let name = |p: &Path| p.to_string_lossy().to_lowercase();
    program_of(pid).is_some_and(|p| name(&p) == name(engine))
}

/// Watches for new Helium windows for as long as Ryoku runs.
pub fn adopt_windows(engine: PathBuf, exe: PathBuf) {
    std::thread::spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let icons = [(ICON_SMALL, 16), (ICON_BIG, 32)].map(|(kind, size)| unsafe {
            let module = GetModuleHandleW(None).unwrap_or_default();
            let icon = LoadImageW(Some(module.into()), PCWSTR(1 as _), IMAGE_ICON, size, size, LR_DEFAULTCOLOR);
            (kind, icon.map_or(0, |h| h.0 as isize))
        });
        let mut seen = HashSet::new();
        loop {
            let now = browser_windows();
            seen.retain(|w| now.iter().any(|(h, _)| h.0 as isize == *w));
            for (w, pid) in now {
                if seen.contains(&(w.0 as isize)) {
                    continue;
                }
                seen.insert(w.0 as isize);
                if !is(pid, &engine) {
                    continue;
                }
                for (kind, icon) in icons.iter().filter(|(_, i)| *i != 0) {
                    unsafe {
                        let _ = SendNotifyMessageW(w, WM_SETICON, WPARAM(*kind as usize), LPARAM(*icon));
                    }
                }
                if let Err(err) = set_taskbar(w, &exe.to_string_lossy()) {
                    tracing::warn!(error = %err, "The taskbar button keeps Helium's identity");
                }
            }
            std::thread::sleep(Duration::from_millis(700));
        }
    });
}

const CLIENT: &str = r"Software\Clients\StartMenuInternet\Ryoku";
const DOCUMENT: &str = r"Software\Classes\RyokuHTML";

/// Lists Ryoku among the browsers Windows can open links with. Only this user's registry changes.
fn register(exe: &Path) -> windows::core::Result<()> {
    let exe = exe.to_string_lossy();
    let (icon, open) = (format!("{exe},0"), format!("\"{exe}\" \"%1\""));
    let under = |key: &str, sub: &str| format!(r"{key}\{sub}");
    let capabilities = under(CLIENT, "Capabilities");
    let mut values = vec![
        (DOCUMENT.to_string(), "", "Ryoku page".to_string()),
        (under(DOCUMENT, "DefaultIcon"), "", icon.clone()),
        (under(DOCUMENT, "Application"), "ApplicationName", "Ryoku".to_string()),
        (under(DOCUMENT, "Application"), "ApplicationIcon", icon.clone()),
        (under(DOCUMENT, r"shell\open\command"), "", open),
        (CLIENT.to_string(), "", "Ryoku".to_string()),
        (under(CLIENT, "DefaultIcon"), "", icon.clone()),
        (under(CLIENT, r"shell\open\command"), "", format!("\"{exe}\"")),
        (capabilities.clone(), "ApplicationName", "Ryoku".to_string()),
        (capabilities.clone(), "ApplicationDescription", "A calm web browser".to_string()),
        (capabilities.clone(), "ApplicationIcon", icon),
        (under(&capabilities, "StartMenu"), "StartMenuInternet", "Ryoku".to_string()),
    ];
    for kind in ["http", "https"] {
        values.push((under(&capabilities, "URLAssociations"), kind, "RyokuHTML".to_string()));
    }
    for kind in [".htm", ".html", ".xhtml"] {
        values.push((under(&capabilities, "FileAssociations"), kind, "RyokuHTML".to_string()));
    }
    // Last, so that Windows never sees half of it.
    values.push((r"Software\RegisteredApplications".to_string(), "Ryoku", capabilities));
    for (key, name, value) in values {
        let data: Vec<u16> = value.encode_utf16().chain([0]).collect();
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                &HSTRING::from(key),
                &HSTRING::from(name),
                REG_SZ.0,
                Some(data.as_ptr().cast()),
                (data.len() * 2) as u32,
            )
            .ok()?;
        }
    }
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
    Ok(())
}

/// Windows lets only the user choose the default, on this page of its settings.
pub fn offer_as_default(exe: &Path) {
    if let Err(err) = register(exe) {
        tracing::warn!(error = %err, "Ryoku was not registered with Windows");
        return;
    }
    let _ = std::process::Command::new("explorer.exe")
        .arg("ms-settings:defaultapps?registeredAppUser=Ryoku")
        .spawn();
}

/// After Ryoku's folder has moved, links must still find it.
pub fn refresh_registration(exe: &Path) {
    let mut data = [0u16; 1024];
    let mut size = std::mem::size_of_val(&data) as u32;
    let found = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(format!(r"{DOCUMENT}\shell\open\command")),
            PCWSTR::null(),
            RRF_RT_REG_SZ,
            None,
            Some(data.as_mut_ptr().cast()),
            Some(&mut size),
        )
        .is_ok()
    };
    let end = data.iter().position(|&c| c == 0).unwrap_or(data.len());
    let now = String::from_utf16_lossy(&data[..end]);
    if found && now != format!("\"{}\" \"%1\"", exe.to_string_lossy()) {
        let _ = register(exe);
    }
}

fn set_taskbar(w: HWND, exe: &str) -> windows::core::Result<()> {
    unsafe {
        let store: IPropertyStore = SHGetPropertyStoreForWindow(w)?;
        // The identity goes last: Windows reads the others when it changes.
        for (key, value) in [
            (PKEY_AppUserModel_RelaunchCommand, format!("\"{exe}\"")),
            (PKEY_AppUserModel_RelaunchDisplayNameResource, "Ryoku".to_string()),
            (PKEY_AppUserModel_RelaunchIconResource, format!("{exe},0")),
            (PKEY_AppUserModel_ID, "Ryo.Ryoku".to_string()),
        ] {
            store.SetValue(&key, &PROPVARIANT::from(value.as_str()))?;
        }
        store.Commit()
    }
}
