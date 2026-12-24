//! The mirror's Win32 window, on a thread of its own.
//!
//! Windows runs a modal loop inside `DispatchMessage` while a window is being
//! moved or resized. Keeping the message pump off the render thread means video
//! keeps playing through that, and that a slow frame can never delay input.
//! The two threads share only [`Shared`]; everything the user does arrives at
//! the engine as an [`Event`].

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{mpsc, Arc};

use windows::core::{w, Result, PCWSTR};
use windows::Win32::Foundation::{BOOL, COLORREF, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_CAPTION_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
};
use windows::Win32::Graphics::Gdi::{
    CreateSolidBrush, GetMonitorInfoW, MonitorFromWindow, ScreenToClient, ValidateRect, MONITORINFO,
    MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{CreateEventW, SetEvent};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, GetDpiForWindow, SetProcessDpiAwarenessContext,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::layout::{fit_client, Bar, Layout, BAR_WIDTH};
use crate::{Action, Event, Phase};

const CMD_FIT: u32 = WM_APP + 1;
const CMD_CLOSE: u32 = WM_APP + 2;
const CMD_FULLSCREEN: u32 = WM_APP + 3;
const CMD_PIN: u32 = WM_APP + 4;
const CMD_BAR: u32 = WM_APP + 5;
/// Graphite title bar, matching the toolbar (0x00BBGGRR).
const CAPTION: u32 = 0x0017_1210;

/// Wakes the engine loop from any thread.
#[derive(Clone)]
pub struct Waker(Arc<EventHandle>);

struct EventHandle(HANDLE);
// SAFETY: an event handle may be signalled and waited on from any thread. It is
// deliberately never closed; it lives as long as the process's one window.
unsafe impl Send for EventHandle {}
unsafe impl Sync for EventHandle {}

impl Waker {
    fn new() -> Result<Self> {
        Ok(Self(Arc::new(EventHandle(unsafe { CreateEventW(None, false, false, None)? }))))
    }
    pub fn wake(&self) {
        let _ = unsafe { SetEvent(self.0 .0) };
    }
    pub(crate) fn handle(&self) -> HANDLE {
        self.0 .0
    }
}

/// State both threads read. All plain values: no lock is ever held while the
/// other thread could need it.
pub(crate) struct Shared {
    client: AtomicU64,
    video: AtomicU64,
    dpi: AtomicU32,
    /// Hovered / pressed toolbar button, as an index into `Action::ALL`.
    pub hover: AtomicI32,
    pub pressed: AtomicBool,
    pub fullscreen: AtomicBool,
    pub pinned: AtomicBool,
    bar_on: AtomicBool,
    /// Fullscreen only: the pointer is near the edge, so show the toolbar.
    revealed: AtomicBool,
    redraw: AtomicBool,
    tx: mpsc::Sender<Event>,
    pub waker: Waker,
}

fn pack(v: (u32, u32)) -> u64 {
    u64::from(v.0) << 32 | u64::from(v.1)
}
fn unpack(v: u64) -> (u32, u32) {
    ((v >> 32) as u32, v as u32)
}

impl Shared {
    pub fn client(&self) -> (u32, u32) {
        unpack(self.client.load(Relaxed))
    }
    pub fn video(&self) -> (u32, u32) {
        unpack(self.video.load(Relaxed))
    }
    pub fn take_redraw(&self) -> bool {
        self.redraw.swap(false, Relaxed)
    }
    pub fn layout(&self) -> Layout {
        let bar = match (self.bar_on.load(Relaxed), self.fullscreen.load(Relaxed)) {
            (_, true) if self.revealed.load(Relaxed) => Bar::Floating,
            (true, false) => Bar::Docked,
            _ => Bar::Hidden,
        };
        Layout::new(self.client(), self.dpi.load(Relaxed) as f32 / 96.0, bar)
    }
    fn send(&self, e: Event) {
        let _ = self.tx.send(e);
        self.waker.wake();
    }
    fn invalidate(&self) {
        self.redraw.store(true, Relaxed);
        self.waker.wake();
    }
}

pub struct Options {
    pub title: String,
    /// PNG bytes for the title bar and taskbar.
    pub icon_png: &'static [u8],
    pub pinned: bool,
    pub fullscreen: bool,
    pub toolbar: bool,
}

/// Engine-side handle to the window. Every method is a cheap post.
#[derive(Clone)]
pub struct Window {
    hwnd: isize,
    pub(crate) shared: Arc<Shared>,
}

impl Window {
    /// Open the window; user input arrives on the returned receiver.
    pub fn open(opts: Options) -> Result<(Window, mpsc::Receiver<Event>)> {
        let (tx, events) = mpsc::channel();
        let shared = Arc::new(Shared {
            client: AtomicU64::new(0),
            video: AtomicU64::new(0),
            dpi: AtomicU32::new(96),
            hover: AtomicI32::new(-1),
            pressed: AtomicBool::new(false),
            fullscreen: AtomicBool::new(false),
            pinned: AtomicBool::new(false),
            bar_on: AtomicBool::new(opts.toolbar),
            revealed: AtomicBool::new(false),
            redraw: AtomicBool::new(true),
            tx,
            waker: Waker::new()?,
        });
        let (ready_tx, ready) = mpsc::channel();
        let s = shared.clone();
        std::thread::Builder::new()
            .name("mirror-window".into())
            .spawn(move || unsafe {
                match create(&s, &opts) {
                    Ok(hwnd) => {
                        let _ = ready_tx.send(Ok(hwnd.0 as isize));
                        let mut msg = MSG::default();
                        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                            let _ = TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        }
                        s.send(Event::Close);
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                    }
                }
            })
            .expect("spawn window thread");
        let hwnd = ready.recv().map_err(|_| windows::core::Error::from_win32())??;
        Ok((Window { hwnd, shared }, events))
    }

    pub(crate) fn hwnd(&self) -> HWND {
        HWND(self.hwnd as *mut _)
    }

    pub fn waker(&self) -> Waker {
        self.shared.waker.clone()
    }

    fn post(&self, msg: u32) {
        let _ = unsafe { PostMessageW(self.hwnd(), msg, WPARAM(0), LPARAM(0)) };
    }

    /// Tell the window the video's size; it refits itself when the shape changes.
    pub(crate) fn set_video(&self, size: (u32, u32)) {
        let old = unpack(self.shared.video.swap(pack(size), Relaxed));
        if old != size {
            self.post(CMD_FIT);
        }
    }

    pub fn toggle_fullscreen(&self) {
        self.post(CMD_FULLSCREEN);
    }
    pub fn toggle_pin(&self) {
        self.post(CMD_PIN);
    }
    pub fn toggle_toolbar(&self) {
        self.post(CMD_BAR);
    }
    pub fn close(&self) {
        self.post(CMD_CLOSE);
    }
}

// ------------------------------------------------------------ window thread

struct State {
    shared: Arc<Shared>,
    /// Left button is down on the video (we hold the mouse capture).
    dragging: Cell<bool>,
    /// Ctrl was held at press: mirror a second finger for pinch zoom.
    pinch: Cell<bool>,
    pressed: Cell<Option<Action>>,
    tracking: Cell<bool>,
    /// Keys currently down on the phone, so none stick when focus leaves.
    held: RefCell<HashMap<u16, i32>>,
    /// First half of a UTF-16 pair (emoji arrive as two WM_CHARs).
    surrogate: Cell<u16>,
    /// Style and placement to restore after fullscreen.
    restore: Cell<Option<(isize, WINDOWPLACEMENT)>>,
}

unsafe fn create(shared: &Arc<Shared>, opts: &Options) -> Result<HWND> {
    let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let instance = GetModuleHandleW(None)?;
    let icon =
        CreateIconFromResourceEx(opts.icon_png, true, 0x0003_0000, 0, 0, LR_DEFAULTCOLOR).unwrap_or_default();
    let class = w!("PrismDeskMirror");
    RegisterClassExW(&WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(wndproc),
        hInstance: instance.into(),
        hCursor: LoadCursorW(None, IDC_ARROW)?,
        hIcon: icon,
        hIconSm: icon,
        hbrBackground: CreateSolidBrush(COLORREF(CAPTION)),
        lpszClassName: class,
        ..Default::default()
    });

    let state = Box::new(State {
        shared: shared.clone(),
        dragging: Cell::new(false),
        pinch: Cell::new(false),
        pressed: Cell::new(None),
        tracking: Cell::new(false),
        held: RefCell::default(),
        surrogate: Cell::new(0),
        restore: Cell::new(None),
    });
    let title: Vec<u16> = opts.title.encode_utf16().chain([0]).collect();
    let hwnd = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        class,
        PCWSTR(title.as_ptr()),
        WS_OVERLAPPEDWINDOW,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        460,
        900,
        None,
        None,
        instance,
        // Owned by the window from here on; freed in WM_NCDESTROY.
        Some(Box::into_raw(state) as *const _),
    )?;
    let (on, caption) = (BOOL(1), CAPTION);
    let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, (&raw const on).cast(), 4);
    let _ = DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR, (&raw const caption).cast(), 4);
    DragAcceptFiles(hwnd, true);

    shared.dpi.store(GetDpiForWindow(hwnd).max(96), Relaxed);
    fit(hwnd, shared, (1080, 2340)); // a typical phone, until the real size arrives
    let _ = ShowWindow(hwnd, SW_SHOW);
    if opts.pinned {
        let _ = PostMessageW(hwnd, CMD_PIN, WPARAM(0), LPARAM(0));
    }
    if opts.fullscreen {
        let _ = PostMessageW(hwnd, CMD_FULLSCREEN, WPARAM(0), LPARAM(0));
    }
    Ok(hwnd)
}

unsafe fn work_area(hwnd: HWND, whole: bool) -> RECT {
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    let _ = GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut mi);
    if whole {
        mi.rcMonitor
    } else {
        mi.rcWork
    }
}

fn docked_width(s: &Shared) -> f32 {
    if s.bar_on.load(Relaxed) {
        (BAR_WIDTH * s.dpi.load(Relaxed) as f32 / 96.0).round()
    } else {
        0.0
    }
}

/// Size of the non-client frame (title bar and borders).
unsafe fn frame(hwnd: HWND, dpi: u32) -> (i32, i32) {
    let mut r = RECT::default();
    let style = WINDOW_STYLE(GetWindowLongPtrW(hwnd, GWL_STYLE) as u32);
    let _ = AdjustWindowRectExForDpi(&mut r, style, false, WINDOW_EX_STYLE(0), dpi);
    (r.right - r.left, r.bottom - r.top)
}

/// Resize to the video's shape, keeping the window centered where it was and
/// inside the monitor.
unsafe fn fit(hwnd: HWND, s: &Shared, video: (u32, u32)) {
    if video.0 == 0 || s.fullscreen.load(Relaxed) || IsZoomed(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
        return;
    }
    let area = work_area(hwnd, false);
    let (fw, fh) = frame(hwnd, s.dpi.load(Relaxed));
    let (aw, ah) = (area.right - area.left, area.bottom - area.top);
    let max = ((aw * 8 / 10 - fw).max(200) as u32, (ah * 92 / 100 - fh).max(200) as u32);
    let (cw, ch) = fit_client(video, max, docked_width(s));
    let (w, h) = (cw as i32 + fw, ch as i32 + fh);
    let mut r = RECT::default();
    let _ = GetWindowRect(hwnd, &mut r);
    let x = ((r.left + r.right - w) / 2).clamp(area.left, (area.right - w).max(area.left));
    let y = ((r.top + r.bottom - h) / 2).clamp(area.top, (area.bottom - h).max(area.top));
    let _ = SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
}

unsafe fn toggle_fullscreen(hwnd: HWND, st: &State) {
    let s = &st.shared;
    if let Some((style, place)) = st.restore.take() {
        s.fullscreen.store(false, Relaxed);
        s.revealed.store(false, Relaxed);
        SetWindowLongPtrW(hwnd, GWL_STYLE, style);
        let _ = SetWindowPlacement(hwnd, &place);
        let _ =
            SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED);
    } else {
        let mut place =
            WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        let _ = GetWindowPlacement(hwnd, &mut place);
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        st.restore.set(Some((style, place)));
        s.fullscreen.store(true, Relaxed);
        s.send(Event::EnteredFullscreen);
        // Borderless, not exclusive: keeps DWM composition and OBS capture alive.
        SetWindowLongPtrW(hwnd, GWL_STYLE, (WS_POPUP | WS_VISIBLE).0 as isize);
        let r = work_area(hwnd, true);
        let _ = SetWindowPos(
            hwnd,
            HWND_TOP,
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            SWP_FRAMECHANGED | SWP_NOOWNERZORDER,
        );
    }
    s.invalidate();
}

/// Keep the video's aspect ratio while a border is dragged.
unsafe fn constrain(hwnd: HWND, s: &Shared, edge: u32, r: &mut RECT) {
    let (vw, vh) = s.video();
    if vw == 0 {
        return;
    }
    let (fw, fh) = frame(hwnd, s.dpi.load(Relaxed));
    let (bar, ratio) = (docked_width(s), vw as f32 / vh as f32);
    let cw = (r.right - r.left - fw) as f32 - bar;
    let ch = (r.bottom - r.top - fh) as f32;
    let vertical_drag = matches!(edge, WMSZ_TOP | WMSZ_BOTTOM);
    let (cw, ch) = if vertical_drag { (ch * ratio, ch) } else { (cw, cw / ratio) };
    let (w, h) = ((cw + bar).round() as i32 + fw, ch.round() as i32 + fh);
    match edge {
        WMSZ_LEFT | WMSZ_TOPLEFT | WMSZ_BOTTOMLEFT => r.left = r.right - w,
        _ => r.right = r.left + w,
    }
    match edge {
        WMSZ_TOP | WMSZ_TOPLEFT | WMSZ_TOPRIGHT => r.top = r.bottom - h,
        _ => r.bottom = r.top + h,
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_NCCREATE {
            let cs = &*(lp.0 as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const State;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        if msg == WM_NCDESTROY {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(ptr.cast_mut()));
            PostQuitMessage(0);
            return LRESULT(0);
        }
        // Only ever a shared reference: SetWindowPos re-enters this function,
        // so all mutable state lives in Cells.
        handle(hwnd, msg, wp, lp, &*ptr).unwrap_or_else(|| DefWindowProcW(hwnd, msg, wp, lp))
    }
}

/// Returns None to fall through to DefWindowProc.
unsafe fn handle(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, st: &State) -> Option<LRESULT> {
    let s = &st.shared;
    let point = || ((lp.0 as i16) as f32, ((lp.0 >> 16) as i16) as f32);
    match msg {
        WM_CLOSE | CMD_CLOSE => {
            let _ = DestroyWindow(hwnd);
        }
        WM_SIZE => {
            if wp.0 as u32 != SIZE_MINIMIZED {
                let size = (lp.0 as u32 & 0xffff, (lp.0 as u32 >> 16) & 0xffff);
                s.client.store(pack(size), Relaxed);
                s.invalidate();
            }
        }
        WM_SIZING => {
            constrain(hwnd, s, wp.0 as u32, &mut *(lp.0 as *mut RECT));
            return Some(LRESULT(1));
        }
        WM_GETMINMAXINFO => {
            let scale = s.dpi.load(Relaxed) as f32 / 96.0;
            let info = &mut *(lp.0 as *mut MINMAXINFO);
            info.ptMinTrackSize = POINT { x: (240.0 * scale) as i32, y: (240.0 * scale) as i32 };
        }
        WM_DPICHANGED => {
            s.dpi.store((wp.0 & 0xffff) as u32, Relaxed);
            let r = &*(lp.0 as *const RECT);
            let _ = SetWindowPos(
                hwnd,
                None,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        WM_ERASEBKGND => return Some(LRESULT(1)),
        WM_PAINT => {
            let _ = ValidateRect(hwnd, None);
            s.invalidate();
        }
        CMD_FIT => fit(hwnd, s, s.video()),
        CMD_FULLSCREEN => toggle_fullscreen(hwnd, st),
        CMD_BAR => {
            s.bar_on.fetch_xor(true, Relaxed);
            fit(hwnd, s, s.video());
            s.invalidate();
        }
        CMD_PIN => {
            let on = !s.pinned.fetch_xor(true, Relaxed);
            let after = if on { HWND_TOPMOST } else { HWND_NOTOPMOST };
            let _ = SetWindowPos(hwnd, after, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            s.invalidate();
        }

        WM_MOUSEMOVE => {
            let (x, y) = point();
            if !st.tracking.replace(true) {
                let mut t = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut t);
            }
            if st.dragging.get() {
                pointer(st, Phase::Move, x, y);
            } else {
                hover(s, x, y);
            }
        }
        WM_MOUSELEAVE => {
            st.tracking.set(false);
            s.revealed.store(false, Relaxed);
            if s.hover.swap(-1, Relaxed) != -1 || s.fullscreen.load(Relaxed) {
                s.invalidate();
            }
        }
        WM_LBUTTONDOWN => {
            let (x, y) = point();
            let l = s.layout();
            if let Some(a) = l.hit(x, y) {
                st.pressed.set(Some(a));
                s.pressed.store(true, Relaxed);
                s.invalidate();
                SetCapture(hwnd);
            } else if l.bar_rect().is_none_or(|b| !b.contains(x, y))
                && l.to_video(s.video(), x, y, false).is_some()
            {
                st.dragging.set(true);
                st.pinch.set(ctrl());
                SetCapture(hwnd);
                pointer(st, Phase::Down, x, y);
            }
        }
        WM_LBUTTONUP => {
            let (x, y) = point();
            if let Some(a) = st.pressed.take() {
                s.pressed.store(false, Relaxed);
                if s.layout().hit(x, y) == Some(a) {
                    act(hwnd, st, a);
                }
                s.invalidate();
            }
            if st.dragging.replace(false) {
                pointer(st, Phase::Up, x, y);
            }
            let _ = ReleaseCapture();
        }
        WM_CAPTURECHANGED => {
            // Lost the mouse mid-drag (Alt+Tab, UAC...): lift the finger.
            if st.dragging.replace(false) {
                s.send(Event::PointerCancel);
            }
        }
        WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
            let (x, y) = point();
            if s.layout().to_video(s.video(), x, y, false).is_some() {
                s.send(Event::Action(if msg == WM_RBUTTONDOWN { Action::Back } else { Action::Home }));
            }
        }
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            // Wheel messages carry screen coordinates.
            let mut p = POINT { x: (lp.0 as i16) as i32, y: ((lp.0 >> 16) as i16) as i32 };
            let _ = ScreenToClient(hwnd, &mut p);
            let delta = i32::from((wp.0 >> 16) as i16);
            let size = s.video();
            if let Some((x, y)) = s.layout().to_video(size, p.x as f32, p.y as f32, false) {
                let unit = delta as f32 / WHEEL_DELTA as f32;
                let (h, v) = if msg == WM_MOUSEHWHEEL { (unit, 0.0) } else { (0.0, unit) };
                s.send(Event::Scroll { x, y, size, h, v });
            }
        }

        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let vk = wp.0 as u16;
            if msg == WM_SYSKEYDOWN {
                if vk == 0x0D {
                    toggle_fullscreen(hwnd, st); // Alt+Enter, by convention
                    return Some(LRESULT(0));
                }
                return None; // Alt+F4 and friends belong to Windows
            }
            let repeat = lp.0 & (1 << 30) != 0;
            if let Some(a) = shortcut(vk, ctrl(), shift()) {
                let repeats = matches!(a, Action::VolumeUp | Action::VolumeDown);
                if !repeat || repeats {
                    act(hwnd, st, a);
                }
            } else if vk == 0x1B && s.fullscreen.load(Relaxed) {
                toggle_fullscreen(hwnd, st);
            } else if let Some((code, meta)) = android_key(vk, ctrl(), shift()) {
                st.held.borrow_mut().insert(vk, code);
                s.send(Event::Key { code, down: true, repeat, meta });
            } else {
                return None; // printable: arrives as WM_CHAR
            }
        }
        WM_KEYUP => {
            let code = st.held.borrow_mut().remove(&(wp.0 as u16));
            {
                let code = code?;
                s.send(Event::Key { code, down: false, repeat: false, meta: 0 })
            }
        }
        WM_KILLFOCUS => {
            for (_, code) in st.held.borrow_mut().drain() {
                s.send(Event::Key { code, down: false, repeat: false, meta: 0 });
            }
        }
        WM_CHAR => {
            let unit = wp.0 as u16;
            if (0xD800..0xDC00).contains(&unit) {
                st.surrogate.set(unit);
            } else {
                let high = st.surrogate.replace(0);
                let pair = [high, unit];
                let units = if high != 0 { &pair[..] } else { &pair[1..] };
                let text: String = char::decode_utf16(units.iter().copied())
                    .filter_map(|c| c.ok())
                    .filter(|c| !c.is_control())
                    .collect();
                if !text.is_empty() {
                    s.send(Event::Text(text));
                }
            }
        }

        WM_DROPFILES => {
            let drop = HDROP(wp.0 as *mut _);
            let count = DragQueryFileW(drop, u32::MAX, None);
            let files = (0..count)
                .map(|i| {
                    let mut buf = vec![0u16; DragQueryFileW(drop, i, None) as usize + 1];
                    let n = DragQueryFileW(drop, i, Some(&mut buf)) as usize;
                    PathBuf::from(String::from_utf16_lossy(&buf[..n]))
                })
                .collect();
            DragFinish(drop);
            s.send(Event::Files(files));
        }
        _ => return None,
    }
    Some(LRESULT(0))
}

/// Window-level actions happen here; the rest go to the engine.
unsafe fn act(hwnd: HWND, st: &State, a: Action) {
    match a {
        Action::Fullscreen => toggle_fullscreen(hwnd, st),
        Action::Pin | Action::Toolbar => {
            let cmd = if a == Action::Pin { CMD_PIN } else { CMD_BAR };
            let _ = PostMessageW(hwnd, cmd, WPARAM(0), LPARAM(0));
        }
        _ => st.shared.send(Event::Action(a)),
    }
}

fn pointer(st: &State, phase: Phase, x: f32, y: f32) {
    let s = &st.shared;
    let size = s.video();
    if let Some((x, y)) = s.layout().to_video(size, x, y, true) {
        s.send(Event::Pointer { phase, x, y, size, pinch: st.pinch.get() });
    }
}

fn hover(s: &Shared, x: f32, y: f32) {
    if s.fullscreen.load(Relaxed) {
        // Reveal at the very edge, then keep while over the bar.
        let bar = BAR_WIDTH * s.dpi.load(Relaxed) as f32 / 96.0;
        let shown = s.revealed.load(Relaxed);
        let near = x >= s.client().0 as f32 - if shown { bar * 1.5 } else { bar * 0.25 };
        if near != shown {
            s.revealed.store(near, Relaxed);
            s.invalidate();
        }
    }
    let i = s.layout().hit(x, y).map_or(-1, |a| a as i32);
    if s.hover.swap(i, Relaxed) != i {
        s.invalidate();
    }
}

fn key_down(vk: i32) -> bool {
    unsafe { GetKeyState(vk) < 0 }
}
fn ctrl() -> bool {
    key_down(0x11) && !key_down(0x12) // Ctrl+Alt is AltGr, i.e. typing
}
fn shift() -> bool {
    key_down(0x10)
}

/// PrismDesk's own shortcuts. Ctrl+A/C/X/Z/Y are left for the phone.
fn shortcut(vk: u16, ctrl: bool, shift: bool) -> Option<Action> {
    if vk == 0x7A {
        return Some(Action::Fullscreen); // F11
    }
    if !ctrl {
        return None;
    }
    Some(match (vk, shift) {
        (0x53, true) => Action::CopyScreenshot, // Shift+S
        (0x53, false) => Action::Screenshot,    // S
        (0x52, _) => Action::Record,            // R
        (0x4D, _) => Action::Mute,              // M
        (0x56, _) => Action::Paste,             // V
        (0x48, _) => Action::Home,              // H
        (0x4E, _) => Action::Notifications,     // N
        (0x4C, _) => Action::Rotate,            // L
        (0x4F, _) => Action::ScreenPower,       // O
        (0x50, _) => Action::Power,             // P
        (0x54, _) => Action::Pin,               // T
        (0x42, _) => Action::Toolbar,           // B
        (0x49, _) => Action::Stats,             // I
        (0x26, _) => Action::VolumeUp,
        (0x28, _) => Action::VolumeDown,
        _ => return None,
    })
}

/// Non-text keys -> (Android keycode, metastate).
fn android_key(vk: u16, ctrl: bool, shift: bool) -> Option<(i32, u32)> {
    const SHIFT: u32 = 0x41; // SHIFT_ON | SHIFT_LEFT_ON
    const CTRL: u32 = 0x3000; // CTRL_ON | CTRL_LEFT_ON
    let meta = if shift { SHIFT } else { 0 } | if ctrl { CTRL } else { 0 };
    let code = match vk {
        0x08 => 67,  // Backspace
        0x09 => 61,  // Tab
        0x0D => 66,  // Enter
        0x1B => 111, // Escape
        0x21 => 92,  // Page Up
        0x22 => 93,  // Page Down
        0x23 => 123, // End
        0x24 => 122, // Home
        0x25 => 21,  // Left
        0x26 => 19,  // Up
        0x27 => 22,  // Right
        0x28 => 20,  // Down
        0x2E => 112, // Delete
        // Ctrl + A C X Y Z: editing commands for the focused app.
        0x41 | 0x43 | 0x58 | 0x59 | 0x5A if ctrl => 29 + i32::from(vk - 0x41),
        _ => return None,
    };
    Some((code, meta))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_letters_are_never_shortcuts() {
        for vk in 0x30..=0x5A {
            assert_eq!(shortcut(vk, false, false), None);
            assert_eq!(android_key(vk, false, false), None, "{vk:#x} must type as text");
        }
    }

    #[test]
    fn editing_keys_reach_the_phone() {
        for (vk, code) in [(0x41, 29), (0x43, 31), (0x58, 52), (0x59, 53), (0x5A, 54)] {
            assert_eq!(shortcut(vk, true, false), None);
            assert_eq!(android_key(vk, true, false), Some((code, 0x3000)));
        }
    }

    #[test]
    fn shift_selects_text() {
        assert_eq!(android_key(0x25, false, true), Some((21, 0x41)));
    }

    #[test]
    fn sizes_round_trip() {
        assert_eq!(unpack(pack((728, 1600))), (728, 1600));
    }
}
