//! Windows shell services: thumbnails, the Recycle Bin, folder picking, opening
//! things. Everything slow here is called from worker threads.

use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use eframe::egui::{Color32, ColorImage};
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, FILETIME, HWND, SIZE, SYSTEMTIME};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR};
use windows::Win32::Graphics::Gdi::{
    DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO, BITMAPINFOHEADER,
    DIB_RGB_COLORS,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, IShellItem, IShellItemImageFactory, SHCreateItemFromParsingName,
    SHFileOperationW, ShellExecuteW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
    FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FO_DELETE, SHFILEOPSTRUCTW, SIGDN_FILESYSPATH, SIIGBF_BIGGERSIZEOK,
    SIIGBF_THUMBNAILONLY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, GetForegroundWindow, IsIconic, SetForegroundWindow, ShowWindow, SystemParametersInfoW,
    SPI_GETCLIENTAREAANIMATION, SW_RESTORE, SW_SHOWNORMAL, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
};

/// Call once on each worker thread that uses the shell.
pub fn com() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
}

/// The dashboard window. The class matters: an Explorer window showing a folder
/// called PrismDesk has the same title. (winit names its class "Window Class".)
fn window() -> Option<HWND> {
    unsafe { FindWindowW(w!("Window Class"), w!("PrismDesk")).ok() }
}

/// Paint the title bar the same colour as the page under it.
pub fn tint_title_bar(c: Color32, text: Color32) {
    let Some(h) = window() else { return };
    let bgr = |c: Color32| u32::from_le_bytes([c.r(), c.g(), c.b(), 0]);
    for (what, color) in [(DWMWA_CAPTION_COLOR, bgr(c)), (DWMWA_TEXT_COLOR, bgr(text))] {
        // Windows 10 doesn't know these and keeps its own colours.
        let _ = unsafe { DwmSetWindowAttribute(h, what, (&raw const color).cast(), 4) };
    }
}

/// Is a dashboard already open? If so, bring it forward.
pub fn already_open() -> bool {
    unsafe {
        let held = CreateMutexW(None, false, w!("PrismDesk-dashboard"));
        if held.is_err() || GetLastError() != ERROR_ALREADY_EXISTS {
            return false; // the mutex lives until this process exits
        }
        if let Some(h) = window() {
            if IsIconic(h).as_bool() {
                let _ = ShowWindow(h, SW_RESTORE);
            }
            let _ = SetForegroundWindow(h);
        }
        true
    }
}

/// The Windows "Animation effects" setting.
pub fn animations_enabled() -> bool {
    let mut on = 1i32;
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&raw mut on).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    on != 0
}

/// Open a file or folder with whatever Windows uses for it.
pub fn open(path: &Path) -> Result<(), String> {
    let r = unsafe {
        ShellExecuteW(None, w!("open"), &HSTRING::from(path), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL)
    };
    if r.0 as isize > 32 {
        Ok(())
    } else {
        Err("Windows couldn't open that.".into())
    }
}

/// Show a file selected in Explorer.
pub fn reveal(path: &Path) {
    use std::os::windows::process::CommandExt;
    let _ =
        std::process::Command::new("explorer.exe").raw_arg(format!("/select,\"{}\"", path.display())).spawn();
}

/// Move a file to the Recycle Bin, where it can be restored.
pub fn recycle(path: &Path) -> Result<(), String> {
    // The API wants a double-NUL-terminated list of names.
    let from: Vec<u16> = path.as_os_str().encode_wide().chain([0, 0]).collect();
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI).0 as u16,
        ..Default::default()
    };
    let r = unsafe { SHFileOperationW(&mut op) };
    if r == 0 && !op.fAnyOperationsAborted.as_bool() && !path.exists() {
        Ok(())
    } else {
        Err("Couldn't delete that file. It may be open in another app.".into())
    }
}

/// Folder picker over our window. Blocks, so run it on a worker thread.
pub fn pick_folder(title: &str, start: &Path) -> Option<PathBuf> {
    unsafe {
        let owner = GetForegroundWindow();
        let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        d.SetOptions(d.GetOptions().ok()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).ok()?;
        d.SetTitle(&HSTRING::from(title)).ok()?;
        if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(start), None) {
            let _ = d.SetFolder(&item);
        }
        d.Show(owner).ok()?;
        let name = d.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = name.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(name.0 as *const _));
        path
    }
}

/// The same thumbnail Explorer shows, for pictures and videos alike.
pub fn thumbnail(path: &Path, width: i32, height: i32) -> Option<ColorImage> {
    unsafe {
        let f: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(path), None).ok()?;
        let size = SIZE { cx: width, cy: height };
        let bmp = f.GetImage(size, SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK).ok()?;
        let mut info = BITMAP::default();
        GetObjectW(bmp, size_of::<BITMAP>() as i32, Some((&raw mut info).cast()));
        let (w, h) = (info.bmWidth, info.bmHeight.abs());
        let mut px = vec![0u8; w.max(0) as usize * h as usize * 4];
        let mut head = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let dc = GetDC(None);
        let rows = GetDIBits(dc, bmp, 0, h as u32, Some(px.as_mut_ptr().cast()), &mut head, DIB_RGB_COLORS);
        ReleaseDC(None, dc);
        let _ = DeleteObject(bmp);
        if rows != h || px.is_empty() {
            return None;
        }
        for p in px.as_chunks_mut::<4>().0 {
            p.swap(0, 2);
            p[3] = 255;
        }
        Some(ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &px))
    }
}

/// "Today, 14:03" / "Yesterday, 09:12" / "4 Sep 2026, 20:12" from a FILETIME.
pub fn when(filetime: u64) -> String {
    let ft = FILETIME { dwLowDateTime: filetime as u32, dwHighDateTime: (filetime >> 32) as u32 };
    let (mut utc, mut t) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        let _ = FileTimeToSystemTime(&ft, &mut utc);
        let _ = SystemTimeToTzSpecificLocalTime(None, &utc, &mut t);
        relative(&t, &GetLocalTime())
    }
}

fn relative(t: &SYSTEMTIME, now: &SYSTEMTIME) -> String {
    const MONTHS: [&str; 12] =
        ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let days = |t: &SYSTEMTIME| {
        // Days since a fixed epoch (Howard Hinnant's civil-from-days).
        let (y, m, d) = (i64::from(t.wYear), i64::from(t.wMonth), i64::from(t.wDay));
        let y = if m <= 2 { y - 1 } else { y };
        let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
        y * 365 + y / 4 - y / 100 + y / 400 + doy
    };
    let clock = format!("{:02}:{:02}", t.wHour, t.wMinute);
    match days(now) - days(t) {
        0 => format!("Today, {clock}"),
        1 => format!("Yesterday, {clock}"),
        _ => {
            let month = MONTHS[usize::from(t.wMonth.clamp(1, 12)) - 1];
            let year = if t.wYear == now.wYear { String::new() } else { format!(" {}", t.wYear) };
            format!("{} {month}{year}, {clock}", t.wDay)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_read_naturally() {
        let t = |y, m, d, h| SYSTEMTIME {
            wYear: y,
            wMonth: m,
            wDay: d,
            wHour: h,
            wMinute: 5,
            ..Default::default()
        };
        let now = t(2027, 3, 1, 9);
        assert_eq!(relative(&t(2027, 3, 1, 1), &now), "Today, 01:05");
        assert_eq!(relative(&t(2027, 2, 28, 23), &now), "Yesterday, 23:05");
        assert_eq!(relative(&t(2027, 1, 9, 8), &now), "9 Jan, 08:05");
        assert_eq!(relative(&t(2026, 12, 25, 8), &now), "25 Dec 2026, 08:05");
        assert_eq!(relative(&t(2026, 12, 31, 8), &t(2027, 1, 1, 0)), "Yesterday, 08:05");
    }

    #[test]
    fn thumbnails_come_back_the_right_way_round() {
        com();
        let icon = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/icon/prismdesk-256.png");
        let icon = icon.canonicalize().unwrap();
        let plain = icon.to_string_lossy().trim_start_matches(r"\\?\").to_string();
        let img = thumbnail(Path::new(&plain), 128, 128).expect("Explorer can preview a PNG");
        assert!(img.size[0] >= 96 && img.size[0] == img.size[1], "{:?}", img.size);
    }
}
