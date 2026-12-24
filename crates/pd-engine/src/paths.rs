//! Where things live: bundled files next to the exe, and the user's folders.

use std::path::{Path, PathBuf};

use windows::core::GUID;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Shell::{FOLDERID_Pictures, FOLDERID_Videos, SHGetKnownFolderPath, KF_FLAG_DEFAULT};

const SERVER_JAR: &str = "scrcpy-server-v3.3.1.jar";

fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe().ok()?.parent().map(Path::to_path_buf)
}

/// adb: a developer override, then bundled with the app, then the usual SDK
/// spot, then PATH.
pub fn adb() -> PathBuf {
    if let Some(p) = std::env::var_os("PRISMDESK_ADB").filter(|p| !p.is_empty()) {
        return PathBuf::from(p); // e.g. tools/sim-adb
    }
    let bundled =
        exe_dir().into_iter().flat_map(|d| [d.join("adb.exe"), d.join("platform-tools").join("adb.exe")]);
    bundled
        .chain([PathBuf::from(r"C:\platform-tools\adb.exe")])
        .find(|p| p.exists())
        .unwrap_or_else(|| PathBuf::from("adb"))
}

/// The pinned scrcpy server, next to the exe or in the source checkout.
pub fn server_jar() -> Option<PathBuf> {
    let dev = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/server");
    exe_dir().into_iter().chain([dev]).map(|d| d.join(SERVER_JAR)).find(|p| p.exists())
}

/// A Windows known folder; follows redirection (OneDrive, another drive).
fn known(id: &GUID, fallback: &str) -> PathBuf {
    unsafe {
        if let Ok(p) = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None) {
            let path = p.to_string().ok().map(PathBuf::from);
            CoTaskMemFree(Some(p.0 as *const _));
            if let Some(path) = path {
                return path;
            }
        }
    }
    std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_default().join(fallback)
}

pub fn default_pictures() -> PathBuf {
    known(&FOLDERID_Pictures, "Pictures").join("PrismDesk")
}

pub fn default_videos() -> PathBuf {
    known(&FOLDERID_Videos, "Videos").join("PrismDesk")
}

/// Local time as `2026-12-25 14.03.22`: sorts by date and is a legal filename.
pub fn timestamp() -> String {
    let t = unsafe { GetLocalTime() };
    format!("{:04}-{:02}-{:02} {:02}.{:02}.{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

/// `<dir>\<device> <timestamp>.<ext>`, creating the folder and never
/// overwriting an existing capture.
pub fn capture(dir: &Path, device: &str, ext: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let stem = format!("{} {}", file_safe(device), timestamp());
    let mut path = dir.join(format!("{stem}.{ext}"));
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("{stem} ({n}).{ext}"));
        n += 1;
    }
    Ok(path)
}

fn file_safe(name: &str) -> String {
    let clean: String =
        name.chars().filter(|c| !c.is_control() && !r#"<>:"/\|?*"#.contains(*c)).take(48).collect();
    let clean = clean.trim().trim_end_matches('.');
    if clean.is_empty() {
        "Phone".into()
    } else {
        clean.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_names_become_legal_filenames() {
        assert_eq!(file_safe("POCO X6 Pro 5G"), "POCO X6 Pro 5G");
        assert_eq!(file_safe(r"a<b>:/\|?*c"), "abc");
        assert_eq!(file_safe("..."), "Phone");
        assert_eq!(file_safe("192.168.1.4:5555"), "192.168.1.45555");
    }

    #[test]
    fn captures_never_overwrite() {
        let dir = std::env::temp_dir().join(format!("pd-cap-{}", std::process::id()));
        let paths: Vec<_> = (0..3)
            .map(|_| {
                let p = capture(&dir, "Phone", "png").unwrap();
                std::fs::write(&p, b"x").unwrap();
                p
            })
            .collect();
        assert!(paths[0] != paths[1] && paths[1] != paths[2] && paths[0] != paths[2]);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
