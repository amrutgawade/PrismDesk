//! Everything drawn on top of the video: toolbar, tooltips, connection status,
//! toasts and the stats readout. Direct2D straight onto the swapchain's back
//! buffer, with the app's own fonts loaded from memory.

use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

use windows::core::{w, Interface, Result, HSTRING, PCWSTR};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap1, ID2D1DeviceContext, ID2D1Factory1, ID2D1SolidColorBrush,
    D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
    D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_ELLIPSE,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_ROUNDED_RECT, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory5, IDWriteFontCollection1, IDWriteFontSetBuilder1, IDWriteTextFormat,
    IDWriteTextLayout, DWRITE_FACTORY_TYPE_ISOLATED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_METRICS,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, IDXGISurface};

use crate::layout::{Bar, Layout, Rect};
use crate::window::Shared;
use crate::{Action, Fonts, Tone, Ui, View};

const SURFACE: u32 = 0x10_1217;
const RAISED: u32 = 0x1c_2028;
const TEXT: u32 = 0xe8_ebf0;
const MUTED: u32 = 0xa2_a8b3;
const ACCENT: u32 = 0xa7_8bfa; // the brand violet, lifted for icons on graphite
const CYAN: u32 = 0x34_e0d4;
const RED: u32 = 0xf8_5b5b;
const AMBER: u32 = 0xe8_b339;
const WHITE: u32 = 0xff_ffff;

const FADE: Duration = Duration::from_millis(160);

fn color(rgb: u32, a: f32) -> D2D1_COLOR_F {
    let c = |shift: u32| ((rgb >> shift) & 0xff) as f32 / 255.0;
    D2D1_COLOR_F { r: c(16), g: c(8), b: c(0), a }
}

fn d2d(r: Rect) -> D2D_RECT_F {
    D2D_RECT_F { left: r.x, top: r.y, right: r.right(), bottom: r.bottom() }
}

pub(crate) struct Toast {
    pub text: String,
    pub tone: Tone,
    pub since: Instant,
}

impl Toast {
    fn life(&self) -> Duration {
        // Long enough to read: warnings tell people what to do next.
        Duration::from_millis(if self.tone == Tone::Warn { 7000 } else { 2600 })
    }
    fn alpha(&self, now: Instant) -> f32 {
        let t = now - self.since;
        let left = self.life().saturating_sub(t);
        (t.min(left).as_secs_f32() / FADE.as_secs_f32()).min(1.0)
    }
}

struct Formats {
    scale: f32,
    icon: IDWriteTextFormat,
    body: IDWriteTextFormat,
    title: IDWriteTextFormat,
    small: IDWriteTextFormat,
    mono: IDWriteTextFormat,
}

pub(crate) struct Overlay {
    dc: ID2D1DeviceContext,
    brush: ID2D1SolidColorBrush,
    dwrite: IDWriteFactory5,
    fonts: IDWriteFontCollection1,
    formats: Option<Formats>,
    target: Option<ID2D1Bitmap1>,
    pub toast: Option<Toast>,
    started: Instant,
    hover_since: (i32, Instant),
}

impl Overlay {
    pub fn new(device: &ID3D11Device, fonts: &Fonts) -> Result<Self> {
        unsafe {
            let factory: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dc = factory
                .CreateDevice(&device.cast::<IDXGIDevice>()?)?
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            dc.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let brush = dc.CreateSolidColorBrush(&color(WHITE, 1.0), None)?;

            let dwrite: IDWriteFactory5 = DWriteCreateFactory(DWRITE_FACTORY_TYPE_ISOLATED)?;
            let loader = dwrite.CreateInMemoryFontFileLoader()?;
            dwrite.RegisterFontFileLoader(&loader)?;
            let set: IDWriteFontSetBuilder1 = dwrite.CreateFontSetBuilder()?;
            for data in fonts.all() {
                let file = loader.CreateInMemoryFontFileReference(
                    &dwrite,
                    data.as_ptr().cast(),
                    data.len() as u32,
                    None,
                )?;
                set.AddFontFile(&file)?;
            }
            let fonts = dwrite.CreateFontCollectionFromFontSet(&set.CreateFontSet()?)?;
            let now = Instant::now();
            Ok(Self {
                dc,
                brush,
                dwrite,
                fonts,
                formats: None,
                target: None,
                toast: None,
                started: now,
                hover_since: (-1, now),
            })
        }
    }

    /// Must be called before the swapchain resizes its buffers.
    pub fn release_target(&mut self) {
        unsafe { self.dc.SetTarget(None) };
        self.target = None;
    }

    /// When the overlay next needs a frame, even if no video arrives.
    pub fn next_frame(&self, ui: &Ui, shared: &Shared, now: Instant) -> Option<Duration> {
        const TICK: Duration = Duration::from_millis(16);
        let spinner = matches!(&ui.view, View::Status { busy: true, .. }) || ui.rec_pending;
        let toast = self.toast.as_ref().map(|t| {
            let age = now - t.since;
            if age < FADE {
                TICK
            } else {
                t.life().saturating_sub(FADE).saturating_sub(age).max(TICK)
            }
        });
        let tip = (shared.hover.load(Relaxed) >= 0)
            .then(|| (TIP_DELAY + FADE).checked_sub(now - self.hover_since.1).map(|_| TICK))
            .flatten();
        let clock = ui.recording.map(|_| Duration::from_millis(500));
        [spinner.then_some(TICK), toast, tip, clock].into_iter().flatten().min()
    }

    pub fn draw(
        &mut self,
        surface: &IDXGISurface,
        layout: &Layout,
        video: Rect,
        ui: &Ui,
        shared: &Shared,
    ) -> Result<()> {
        let now = Instant::now();
        if self.toast.as_ref().is_some_and(|t| now - t.since >= t.life()) {
            self.toast = None;
        }
        let hover = shared.hover.load(Relaxed);
        if hover != self.hover_since.0 {
            // Sliding along the bar keeps the tooltip up; only the first waits.
            let warm = self.hover_since.0 >= 0 && now - self.hover_since.1 > TIP_DELAY;
            let since = if warm { now.checked_sub(TIP_DELAY + FADE).unwrap_or(now) } else { now };
            self.hover_since = (hover, since);
        }
        unsafe {
            if self.target.is_none() {
                let props = D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_IGNORE,
                    },
                    dpiX: 96.0,
                    dpiY: 96.0,
                    bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                    ..Default::default()
                };
                let bmp = self.dc.CreateBitmapFromDxgiSurface(surface, Some(&props))?;
                self.dc.SetTarget(&bmp);
                self.target = Some(bmp);
            }
            if self.formats.as_ref().map(|f| f.scale) != Some(layout.scale) {
                self.formats = Some(self.make_formats(layout.scale)?);
            }
            self.dc.BeginDraw();
            let painted = self.paint(layout, video, ui, shared, now);
            self.dc.EndDraw(None, None)?;
            painted
        }
    }

    unsafe fn make_formats(&self, s: f32) -> Result<Formats> {
        let make = |family: PCWSTR, weight: i32, size: f32, center: bool| -> Result<IDWriteTextFormat> {
            let f = self.dwrite.CreateTextFormat(
                family,
                &self.fonts,
                DWRITE_FONT_WEIGHT(weight),
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size * s,
                w!("en-us"),
            )?;
            f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            if center {
                f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            }
            Ok(f)
        };
        Ok(Formats {
            scale: s,
            icon: make(w!("lucide"), 400, 17.0, true)?,
            body: make(w!("Geist"), 400, 13.0, true)?,
            title: make(w!("Geist"), 600, 16.0, true)?,
            small: make(w!("Geist"), 500, 12.5, false)?,
            mono: make(w!("Geist Mono"), 400, 11.0, false)?,
        })
    }

    unsafe fn paint(&self, l: &Layout, video: Rect, ui: &Ui, shared: &Shared, now: Instant) -> Result<()> {
        let f = self.formats.as_ref().unwrap();
        let s = l.scale;
        let stage = l.stage();
        if let View::Status { title, detail, busy } = &ui.view {
            self.status(f, stage, title, detail, *busy)?;
        } else if let Some(stats) = &ui.stats {
            let m = self.measure(stats, &f.mono, 600.0 * s)?;
            let r = Rect { x: video.x + 8.0 * s, y: video.y + 8.0 * s, w: m.0 + 16.0 * s, h: m.1 + 12.0 * s };
            self.panel(r, 6.0 * s, SURFACE, 0.82);
            self.text(stats, &f.mono, Rect { x: r.x + 8.0 * s, ..r }, TEXT, 1.0);
        }
        self.toolbar(f, l, ui, shared, now)?;
        if let Some(t) = &self.toast {
            self.draw_toast(f, stage, t, now)?;
        }
        Ok(())
    }

    unsafe fn status(&self, f: &Formats, stage: Rect, title: &str, detail: &str, busy: bool) -> Result<()> {
        let s = f.scale;
        self.fill(stage, 0.0, SURFACE, 0.86);
        let width = (stage.w - 48.0 * s).clamp(80.0 * s, 340.0 * s);
        let (_, th) = self.measure(title, &f.title, width)?;
        let (_, dh) = self.measure(detail, &f.body, width)?;
        let total = 28.0 * s + 20.0 * s + th + 8.0 * s + dh;
        let x = stage.x + (stage.w - width) / 2.0;
        let mut y = stage.y + (stage.h - total) / 2.0;
        let center = D2D_POINT_2F { x: stage.x + stage.w / 2.0, y: y + 14.0 * s };
        if busy {
            self.spinner(center, 12.0 * s, 2.0 * s, ACCENT);
        } else {
            let r = Rect { x, y, w: width, h: 28.0 * s };
            self.text("\u{e193}", &f.icon, r, AMBER, 1.0); // alert-triangle
        }
        y += 48.0 * s;
        self.text(title, &f.title, Rect { x, y, w: width, h: th }, TEXT, 1.0);
        y += th + 8.0 * s;
        self.text(detail, &f.body, Rect { x, y, w: width, h: dh }, MUTED, 1.0);
        Ok(())
    }

    /// Twelve dots, brightness sweeping round once a second.
    unsafe fn spinner(&self, c: D2D_POINT_2F, radius: f32, dot: f32, rgb: u32) {
        let phase = self.started.elapsed().as_secs_f32().fract();
        for i in 0..12 {
            let at = i as f32 / 12.0;
            let a = at * std::f32::consts::TAU;
            let glow = 1.0 - (phase - at).rem_euclid(1.0);
            self.brush.SetColor(&color(rgb, 0.12 + 0.88 * glow * glow));
            let point = D2D_POINT_2F { x: c.x + a.sin() * radius, y: c.y - a.cos() * radius };
            self.dc.FillEllipse(&D2D1_ELLIPSE { point, radiusX: dot, radiusY: dot }, &self.brush);
        }
    }

    unsafe fn toolbar(&self, f: &Formats, l: &Layout, ui: &Ui, shared: &Shared, now: Instant) -> Result<()> {
        let Some(bar) = l.bar_rect() else { return Ok(()) };
        let s = f.scale;
        let (buttons, lines) = l.buttons();
        self.fill(bar, 0.0, SURFACE, if l.bar == Bar::Floating { 0.9 } else { 1.0 });
        for y in lines {
            let r = Rect { x: bar.x + 14.0 * s, y: y.floor(), w: bar.w - 28.0 * s, h: s.max(1.0).floor() };
            self.fill(r, 0.0, WHITE, 0.10);
        }
        let hover = shared.hover.load(Relaxed);
        let down = shared.pressed.load(Relaxed);
        for (a, r) in &buttons {
            let enabled = ui.enabled(*a);
            let (icon, mut rgb) = glyph(*a, ui, shared);
            let hot = hover == *a as i32 && enabled;
            if hot {
                self.fill(*r, 8.0 * s, WHITE, if down { 0.15 } else { 0.08 });
                if rgb == MUTED {
                    rgb = TEXT;
                }
            }
            if *a == Action::Record && ui.rec_pending {
                let c = D2D_POINT_2F { x: r.x + r.w / 2.0, y: r.y + r.h / 2.0 };
                self.spinner(c, 7.0 * s, 1.2 * s, RED);
                continue;
            }
            self.text(icon, &f.icon, *r, rgb, if enabled { 1.0 } else { 0.32 });
        }

        if hover >= 0 {
            let shown = now.saturating_duration_since(self.hover_since.1).saturating_sub(TIP_DELAY);
            let alpha = (shown.as_secs_f32() / FADE.as_secs_f32()).min(1.0);
            let Some((a, r)) = buttons.iter().find(|(a, _)| *a as i32 == hover) else { return Ok(()) };
            if alpha > 0.0 {
                self.tooltip(f, bar, *r, *a, ui, shared, alpha)?;
            }
        }
        if let Some(since) = ui.recording {
            self.rec_badge(f, l.stage(), now - since)?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn tooltip(
        &self,
        f: &Formats,
        bar: Rect,
        button: Rect,
        a: Action,
        ui: &Ui,
        shared: &Shared,
        alpha: f32,
    ) -> Result<()> {
        let s = f.scale;
        let label = if ui.enabled(a) {
            a.label(ui, shared.pinned.load(Relaxed))
        } else if matches!(a, Action::Mute) {
            "Audio is off for this device"
        } else {
            "Input is off for this device"
        };
        let keys = if ui.enabled(a) { a.shortcut() } else { "" };
        let (lw, _) = self.measure(label, &f.small, 400.0 * s)?;
        let kw = if keys.is_empty() { 0.0 } else { self.measure(keys, &f.mono, 200.0 * s)?.0 + 12.0 * s };
        let (w, h) = (lw + kw + 20.0 * s, 28.0 * s);
        let r = Rect { x: bar.x - w - 8.0 * s, y: button.y + (button.h - h) / 2.0, w, h };
        self.panel(r, 7.0 * s, RAISED, 0.97 * alpha);
        self.text(label, &f.small, Rect { x: r.x + 10.0 * s, ..r }, TEXT, alpha);
        if kw > 0.0 {
            self.text(keys, &f.mono, Rect { x: r.x + 22.0 * s + lw, ..r }, MUTED, alpha);
        }
        Ok(())
    }

    unsafe fn rec_badge(&self, f: &Formats, stage: Rect, t: Duration) -> Result<()> {
        let s = f.scale;
        let secs = t.as_secs();
        let clock = format!("{:02}:{:02}", secs / 60, secs % 60);
        let (tw, _) = self.measure(&clock, &f.mono, 200.0 * s)?;
        let (w, h) = (tw + 32.0 * s, 24.0 * s);
        let r = Rect { x: stage.x + (stage.w - w) / 2.0, y: 10.0 * s, w, h };
        self.panel(r, h / 2.0, SURFACE, 0.85);
        let point = D2D_POINT_2F { x: r.x + 13.0 * s, y: r.y + h / 2.0 };
        self.brush.SetColor(&color(RED, if t.subsec_millis() < 500 { 1.0 } else { 0.45 }));
        self.dc.FillEllipse(&D2D1_ELLIPSE { point, radiusX: 3.5 * s, radiusY: 3.5 * s }, &self.brush);
        self.text(&clock, &f.mono, Rect { x: r.x + 22.0 * s, ..r }, TEXT, 1.0);
        Ok(())
    }

    unsafe fn draw_toast(&self, f: &Formats, stage: Rect, t: &Toast, now: Instant) -> Result<()> {
        let s = f.scale;
        let a = t.alpha(now);
        let (icon, rgb) = match t.tone {
            Tone::Good => ("\u{e06c}", CYAN),
            Tone::Info => ("\u{e0f9}", ACCENT),
            Tone::Warn => ("\u{e193}", AMBER),
        };
        let max = (stage.w - 72.0 * s).clamp(60.0 * s, 420.0 * s);
        let (tw, th) = self.measure(&t.text, &f.small, max)?;
        let (w, h) = (tw + 50.0 * s, th + 20.0 * s);
        let r = Rect {
            x: stage.x + (stage.w - w) / 2.0,
            y: stage.bottom() - h - 20.0 * s + (1.0 - a) * 6.0 * s,
            w,
            h,
        };
        self.panel(r, 10.0 * s, RAISED, 0.96 * a);
        self.text(icon, &f.icon, Rect { x: r.x + 8.0 * s, w: 24.0 * s, ..r }, rgb, a);
        self.text(&t.text, &f.small, Rect { x: r.x + 38.0 * s, w: tw + 1.0, ..r }, TEXT, a);
        Ok(())
    }

    // ------------------------------------------------------------ primitives

    unsafe fn fill(&self, r: Rect, radius: f32, rgb: u32, a: f32) {
        self.brush.SetColor(&color(rgb, a));
        if radius <= 0.0 {
            self.dc.FillRectangle(&d2d(r), &self.brush);
        } else {
            let rr = D2D1_ROUNDED_RECT { rect: d2d(r), radiusX: radius, radiusY: radius };
            self.dc.FillRoundedRectangle(&rr, &self.brush);
        }
    }

    /// A filled surface with a hairline edge, legible over any video.
    unsafe fn panel(&self, r: Rect, radius: f32, rgb: u32, a: f32) {
        self.fill(r, radius, rgb, a);
        self.brush.SetColor(&color(WHITE, 0.10 * a));
        let inner = Rect { x: r.x + 0.5, y: r.y + 0.5, w: r.w - 1.0, h: r.h - 1.0 };
        let rr = D2D1_ROUNDED_RECT { rect: d2d(inner), radiusX: radius, radiusY: radius };
        self.dc.DrawRoundedRectangle(&rr, &self.brush, 1.0, None);
    }

    unsafe fn layout(&self, text: &str, format: &IDWriteTextFormat, max: f32) -> Result<IDWriteTextLayout> {
        self.dwrite.CreateTextLayout(HSTRING::from(text).as_wide(), format, max, 4000.0)
    }

    unsafe fn measure(&self, text: &str, format: &IDWriteTextFormat, max: f32) -> Result<(f32, f32)> {
        let mut m = DWRITE_TEXT_METRICS::default();
        self.layout(text, format, max)?.GetMetrics(&mut m)?;
        Ok((m.width.ceil(), m.height.ceil()))
    }

    unsafe fn text(&self, text: &str, format: &IDWriteTextFormat, r: Rect, rgb: u32, a: f32) {
        self.brush.SetColor(&color(rgb, a));
        self.dc.DrawText(
            HSTRING::from(text).as_wide(),
            format,
            &d2d(r),
            &self.brush,
            D2D1_DRAW_TEXT_OPTIONS_NONE,
            Default::default(),
        );
    }
}

const TIP_DELAY: Duration = Duration::from_millis(350);

/// The Lucide glyph for a button in its current state.
fn glyph(a: Action, ui: &Ui, shared: &Shared) -> (&'static str, u32) {
    let on = |active: bool, yes, no| if active { yes } else { no };
    match a {
        Action::Back => ("\u{e048}", MUTED),
        Action::Home => ("\u{e0f5}", MUTED),
        Action::Recents => ("\u{e4a2}", MUTED),
        Action::VolumeUp => ("\u{e1ab}", MUTED),
        Action::VolumeDown => ("\u{e1aa}", MUTED),
        Action::Rotate => ("\u{e149}", MUTED),
        Action::ScreenPower => on(ui.screen_off, ("\u{e11e}", ACCENT), ("\u{e178}", MUTED)),
        Action::Screenshot => ("\u{e064}", MUTED),
        Action::Record => on(ui.recording.is_some(), ("\u{e167}", RED), ("\u{e345}", MUTED)),
        Action::Mute => on(ui.muted, ("\u{e1ac}", AMBER), ("\u{e1a9}", MUTED)),
        Action::Pin => on(shared.pinned.load(Relaxed), ("\u{e259}", ACCENT), ("\u{e259}", MUTED)),
        Action::Fullscreen => on(shared.fullscreen.load(Relaxed), ("\u{e11a}", MUTED), ("\u{e112}", MUTED)),
        _ => ("", MUTED),
    }
}
