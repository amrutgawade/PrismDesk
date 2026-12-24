//! PrismDesk render layer: the mirror window and everything drawn in it.
//!
//! [`Window`] owns a Win32 window on its own thread and turns user input into
//! [`Event`]s. [`Renderer`] lives on the engine thread with the D3D11 device and
//! a frame-latency-1 flip-model swapchain; it shares that device with the
//! decoder so pictures never leave the GPU.

mod layout;
mod overlay;
mod video;
mod window;

use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

use windows::core::{Interface, Result};
use windows::Win32::Foundation::{BOOL, HANDLE, HMODULE, WAIT_EVENT, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D10::ID3D10Multithread;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11RenderTargetView, ID3D11Texture2D,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1, IDXGIFactory2, IDXGISurface, IDXGISwapChain1,
    IDXGISwapChain2, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_ERROR_NOT_FOUND, DXGI_PRESENT, DXGI_SCALING_NONE,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT, DXGI_SWAP_EFFECT_FLIP_DISCARD,
    DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::System::Threading::{WaitForMultipleObjects, WaitForSingleObject};

use overlay::{Overlay, Toast};
pub use video::Picture;
use video::Video;
pub use window::{Options, Waker, Window};

/// Something the user can ask for from the toolbar or keyboard.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(i32)]
pub enum Action {
    Back,
    Home,
    Recents,
    VolumeUp,
    VolumeDown,
    Rotate,
    /// Blank the phone's panel while mirroring continues.
    ScreenPower,
    /// The phone's power button.
    Power,
    Notifications,
    Screenshot,
    CopyScreenshot,
    Record,
    Mute,
    Paste,
    Pin,
    Fullscreen,
    Toolbar,
    Stats,
}

impl Action {
    fn label(self, ui: &Ui, pinned: bool) -> &'static str {
        match self {
            Action::Back => "Back",
            Action::Home => "Home",
            Action::Recents => "Recent apps",
            Action::VolumeUp => "Volume up",
            Action::VolumeDown => "Volume down",
            Action::Rotate => "Rotate phone",
            Action::ScreenPower if ui.screen_off => "Turn phone screen on",
            Action::ScreenPower => "Turn phone screen off",
            Action::Power => "Power button",
            Action::Notifications => "Notifications",
            Action::Screenshot => "Save screenshot",
            Action::CopyScreenshot => "Copy screenshot",
            Action::Record if ui.recording.is_some() || ui.rec_pending => "Stop recording",
            Action::Record => "Record",
            Action::Mute if ui.muted => "Unmute",
            Action::Mute => "Mute",
            Action::Paste => "Paste",
            Action::Pin if pinned => "Don't keep on top",
            Action::Pin => "Keep on top",
            Action::Fullscreen => "Fullscreen",
            Action::Toolbar => "Toolbar",
            Action::Stats => "Stats",
        }
    }

    pub fn shortcut(self) -> &'static str {
        match self {
            Action::Back => "Right-click",
            Action::Home => "Ctrl+H",
            Action::Recents => "",
            Action::VolumeUp => "Ctrl+Up",
            Action::VolumeDown => "Ctrl+Down",
            Action::Rotate => "Ctrl+L",
            Action::ScreenPower => "Ctrl+O",
            Action::Power => "Ctrl+P",
            Action::Notifications => "Ctrl+N",
            Action::Screenshot => "Ctrl+S",
            Action::CopyScreenshot => "Ctrl+Shift+S",
            Action::Record => "Ctrl+R",
            Action::Mute => "Ctrl+M",
            Action::Paste => "Ctrl+V",
            Action::Pin => "Ctrl+T",
            Action::Fullscreen => "F11",
            Action::Toolbar => "Ctrl+B",
            Action::Stats => "Ctrl+I",
        }
    }

    /// Needs permission to send input to the phone.
    pub fn is_input(self) -> bool {
        matches!(
            self,
            Action::Back
                | Action::Home
                | Action::Recents
                | Action::VolumeUp
                | Action::VolumeDown
                | Action::Rotate
                | Action::ScreenPower
                | Action::Power
                | Action::Notifications
                | Action::Paste
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    Down,
    Move,
    Up,
}

/// User input, already translated into the phone's coordinates.
#[derive(Clone, PartialEq, Debug)]
pub enum Event {
    Pointer {
        phase: Phase,
        x: u32,
        y: u32,
        size: (u32, u32),
        pinch: bool,
    },
    /// The drag was interrupted; lift any finger that is down.
    PointerCancel,
    Scroll {
        x: u32,
        y: u32,
        size: (u32, u32),
        h: f32,
        v: f32,
    },
    Text(String),
    Key {
        code: i32,
        down: bool,
        repeat: bool,
        meta: u32,
    },
    Action(Action),
    /// Files dropped onto the window.
    Files(Vec<std::path::PathBuf>),
    EnteredFullscreen,
    Close,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tone {
    Good,
    Info,
    Warn,
}

/// What the video area is showing.
#[derive(Clone, PartialEq, Debug)]
pub enum View {
    Live,
    /// A message over the (dimmed) last picture.
    Status {
        title: String,
        detail: String,
        busy: bool,
    },
}

/// Everything the overlay needs to know about the session.
#[derive(Clone, PartialEq, Debug)]
pub struct Ui {
    pub view: View,
    pub recording: Option<Instant>,
    /// Asked to record, waiting for the phone's next keyframe.
    pub rec_pending: bool,
    pub muted: bool,
    pub audio: bool,
    pub input: bool,
    pub screen_off: bool,
    pub stats: Option<String>,
}

impl Ui {
    fn enabled(&self, a: Action) -> bool {
        match a {
            Action::Mute => self.audio,
            a => self.input || !a.is_input(),
        }
    }
}

/// Font files for the overlay (static, so DirectWrite can borrow them).
#[derive(Clone, Copy)]
pub struct Fonts {
    pub regular: &'static [u8],
    pub medium: &'static [u8],
    pub semibold: &'static [u8],
    pub mono: &'static [u8],
    pub icons: &'static [u8],
}

impl Fonts {
    fn all(&self) -> [&'static [u8]; 5] {
        [self.regular, self.medium, self.semibold, self.mono, self.icons]
    }
}

/// Why [`Renderer::wait`] returned.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Wake {
    /// Another thread has something for us.
    Signal,
    /// The swapchain can take a frame.
    Frame,
    Timeout,
}

pub struct Renderer {
    window: Window,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    swapchain: IDXGISwapChain1,
    rtv: Option<ID3D11RenderTargetView>,
    size: (u32, u32),
    adapter: String,
    frame_ready: HANDLE,
    can_present: bool,
    video: Video,
    overlay: Overlay,
    ui: Ui,
    dirty: bool,
}

impl Renderer {
    pub fn new(window: &Window, fonts: Fonts, ui: Ui) -> Result<Self> {
        let (device, context, adapter, name) = create_device()?;
        unsafe {
            let swapchain = create_swapchain(&device, &adapter, window)?;
            // Latency 1: we can never queue a frame ahead of the one on screen.
            let sc2: IDXGISwapChain2 = swapchain.cast()?;
            sc2.SetMaximumFrameLatency(1)?;
            let mut me = Self {
                window: window.clone(),
                video: Video::new(&device)?,
                overlay: Overlay::new(&device, &fonts)?,
                device,
                context,
                swapchain,
                rtv: None,
                size: (0, 0),
                adapter: name,
                frame_ready: sc2.GetFrameLatencyWaitableObject(),
                can_present: false,
                ui,
                dirty: true,
            };
            me.resize()?;
            Ok(me)
        }
    }

    pub fn adapter(&self) -> &str {
        &self.adapter
    }

    /// The device to decode on, so pictures stay in video memory.
    pub fn device(&self) -> &ID3D11Device {
        &self.device
    }

    /// Size of the current picture, or (0, 0) before the first.
    pub fn video_size(&self) -> (u32, u32) {
        self.video.size()
    }

    pub fn ui(&self) -> &Ui {
        &self.ui
    }

    /// Change overlay state; redraws only if something actually changed.
    pub fn update(&mut self, f: impl FnOnce(&mut Ui)) {
        let before = self.ui.clone();
        f(&mut self.ui);
        self.dirty |= before != self.ui;
    }

    pub fn toast(&mut self, tone: Tone, text: impl Into<String>) {
        self.overlay.toast = Some(Toast { text: text.into(), tone, since: Instant::now() });
        self.dirty = true;
    }

    /// Take a decoded picture. Copies it (on the GPU) so the decoder gets its
    /// surface straight back; it is shown by the next [`present`](Self::present).
    pub fn upload(&mut self, p: &Picture) -> Result<()> {
        unsafe { self.video.upload(&self.device, &self.context, p)? };
        self.window.set_video(self.video.size());
        self.dirty = true;
        Ok(())
    }

    /// Sleep until there is something to do: a [`Waker`] signal, the swapchain
    /// becoming free for a frame we owe it, or the overlay's next animation step.
    pub fn wait(&mut self, max: Duration) -> Wake {
        if self.window.shared.take_redraw() {
            self.dirty = true;
        }
        let wants_frame = self.dirty && !self.can_present;
        if self.dirty && self.can_present {
            return Wake::Frame;
        }
        let animate = self.overlay.next_frame(&self.ui, &self.window.shared, Instant::now());
        let timeout = animate.map_or(max, |a| a.min(max));
        let handles = [self.window.shared.waker.handle(), self.frame_ready];
        let used = &handles[..if wants_frame { 2 } else { 1 }];
        // Round up: a 0 ms wait would spin.
        let ms = timeout.as_micros().div_ceil(1000) as u32;
        let WAIT_EVENT(r) = unsafe { WaitForMultipleObjects(used, BOOL(0), ms) };
        self.dirty |= self.window.shared.take_redraw();
        match r.wrapping_sub(WAIT_OBJECT_0.0) {
            0 => Wake::Signal,
            1 => {
                self.can_present = true;
                Wake::Frame
            }
            _ => {
                self.dirty |= animate.is_some_and(|a| a <= max);
                Wake::Timeout
            }
        }
    }

    /// Draw and present if there is anything new and the display is ready for
    /// it. Never blocks. Returns whether a frame went out.
    pub fn present(&mut self) -> Result<bool> {
        if !self.dirty || self.window.shared.client().0 == 0 {
            return Ok(false);
        }
        if !self.can_present {
            self.can_present = unsafe { WaitForSingleObject(self.frame_ready, 0) } == WAIT_OBJECT_0;
            if !self.can_present {
                return Ok(false);
            }
        }
        unsafe {
            self.resize()?;
            let Some(rtv) = self.rtv.clone() else { return Ok(false) };
            let layout = self.window.shared.layout();
            let rect = layout.video(self.video.size());
            self.context.ClearRenderTargetView(&rtv, &[0.0, 0.0, 0.0, 1.0]);
            self.video.draw(&self.context, &rtv, rect);
            let surface: IDXGISurface = self.swapchain.GetBuffer(0)?;
            self.overlay.draw(&surface, &layout, rect, &self.ui, &self.window.shared)?;
            self.swapchain.Present(1, DXGI_PRESENT(0)).ok()?;
        }
        self.can_present = false;
        self.dirty = false;
        Ok(true)
    }

    /// The current picture at the phone's full resolution as RGBA, or None
    /// before the first frame.
    pub fn screenshot(&mut self) -> Result<Option<(u32, u32, Vec<u8>)>> {
        unsafe { self.video.read_back(&self.device, &self.context) }
    }

    pub fn is_fullscreen(&self) -> bool {
        self.window.shared.fullscreen.load(Relaxed)
    }

    /// Match the back buffer to the window, if it changed.
    unsafe fn resize(&mut self) -> Result<()> {
        let (w, h) = self.window.shared.client();
        let size = (w.max(1), h.max(1));
        if size == self.size && self.rtv.is_some() {
            return Ok(());
        }
        // Flip-model: every reference to the buffers must go first.
        self.rtv = None;
        self.overlay.release_target();
        self.context.ClearState();
        self.context.Flush();
        self.swapchain.ResizeBuffers(
            0,
            size.0,
            size.1,
            DXGI_FORMAT_UNKNOWN,
            DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT,
        )?;
        let back: ID3D11Texture2D = self.swapchain.GetBuffer(0)?;
        self.device.CreateRenderTargetView(&back, None, Some(&mut self.rtv))?;
        self.size = size;
        Ok(())
    }
}

/// A D3D11 device on the best GPU for video: NVIDIA if there is one (NVDEC),
/// else the hardware adapter with the most video memory. Returns
/// (device, context, adapter, adapter name).
pub fn create_device() -> Result<(ID3D11Device, ID3D11DeviceContext, IDXGIAdapter1, String)> {
    const NVIDIA: u32 = 0x10DE;
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let mut adapters: Vec<_> = (0..)
            .map_while(|i| factory.EnumAdapters1(i).ok())
            .filter_map(|a| a.GetDesc1().ok().map(|d| (a, d)))
            .filter(|(_, d)| d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0)
            .collect();
        adapters.sort_by_key(|(_, d)| std::cmp::Reverse((d.VendorId == NVIDIA, d.DedicatedVideoMemory)));

        // Virtual display adapters enumerate too but can't always create a
        // device, so fall through to the next candidate.
        let mut last = windows::core::Error::from(DXGI_ERROR_NOT_FOUND);
        for (adapter, desc) in adapters {
            let (mut device, mut context) = (None, None);
            let made = D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            );
            match (made, device, context) {
                (Ok(()), Some(device), Some(context)) => {
                    // The decoder may touch the context from its own threads.
                    if let Ok(mt) = context.cast::<ID3D10Multithread>() {
                        let _ = mt.SetMultithreadProtected(true);
                    }
                    let name = &desc.Description;
                    let end = name.iter().position(|c| *c == 0).unwrap_or(name.len());
                    return Ok((device, context, adapter, String::from_utf16_lossy(&name[..end])));
                }
                (Err(e), ..) => last = e,
                _ => {}
            }
        }
        Err(last)
    }
}

unsafe fn create_swapchain(
    device: &ID3D11Device,
    adapter: &IDXGIAdapter1,
    window: &Window,
) -> Result<IDXGISwapChain1> {
    let factory: IDXGIFactory2 = adapter.GetParent()?;
    let desc = DXGI_SWAP_CHAIN_DESC1 {
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: 2,
        Scaling: DXGI_SCALING_NONE,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
        AlphaMode: DXGI_ALPHA_MODE_IGNORE,
        Flags: DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0 as u32,
        ..Default::default()
    };
    factory.CreateSwapChainForHwnd(device, window.hwnd(), &desc, None, None)
}
