//! The dashboard: find phones, start mirrors, control them, browse captures.
//!
//! The UI thread only draws and reacts. adb, file and shell work happens on
//! worker threads that post a [`Msg`] and ask for a repaint, so the window never
//! waits on a phone. Mirrors are separate processes; closing the dashboard
//! leaves them running.

mod captures;
mod connect;
mod devices;
mod pages;
mod session;
mod theme;
mod widgets;
mod win;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use eframe::egui::{self, pos2, vec2, Align2, Color32, Margin, RichText, Rounding, Stroke, ThemePreference};
use pd_render::Tone;

use crate::adb::{self, Info, Listed, State};
use crate::link::Report;
use crate::log;
use crate::settings::{Settings, Theme};
use session::Session;
use theme::{ic, icon, medium, pal, regular, semibold};
use widgets::{icon_button, nav, text};

/// Battery levels go stale; ask again this often while someone is looking.
const INFO_EVERY: Duration = Duration::from_secs(60);
const WIDE: f32 = 800.0;
/// Content never stretches past a comfortable reading width.
const MAX_WIDTH: f32 = 860.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Devices,
    Connect,
    Captures,
    Settings,
    Help,
}

enum Msg {
    Devices(Result<Vec<Listed>, String>),
    Info(String, Result<Info, String>),
    Session(String, u64, session::Update),
    /// A connect/pair/go-wireless attempt ended: the serial, or what went wrong.
    Connected(Result<String, String>),
    Qr(u64, connect::Scan),
    Captures(Vec<captures::Capture>),
    Thumb(PathBuf, Option<egui::ColorImage>),
    Folder(Folder, PathBuf),
    Restarted(Result<(), String>),
    Toast(Tone, String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Folder {
    Pictures,
    Videos,
}

/// Posts to the UI thread from anywhere.
#[derive(Clone)]
struct Outbox {
    tx: Sender<Msg>,
    ctx: egui::Context,
}

impl Outbox {
    fn send(&self, m: Msg) -> bool {
        let ok = self.tx.send(m).is_ok();
        self.ctx.request_repaint();
        ok
    }
    /// Run `f` on a worker thread and post what it returns.
    fn spawn(&self, f: impl FnOnce() -> Msg + Send + 'static) {
        let out = self.clone();
        std::thread::spawn(move || out.send(f()));
    }
}

struct Toast {
    tone: Tone,
    text: String,
    /// Offers "Show" for a file that was just saved.
    path: Option<PathBuf>,
    born: Instant,
}

struct App {
    settings: Settings,
    saved: Settings,
    page: Page,
    out: Outbox,
    inbox: Receiver<Msg>,

    /// None until adb has answered once.
    phones: Option<Vec<Listed>>,
    adb_error: Option<String>,
    infos: HashMap<String, Info>,
    asked: HashMap<String, Instant>,
    sessions: HashMap<String, Session>,
    /// Device cards with "More options" open.
    expanded: HashSet<String>,

    connect: connect::Connect,
    captures: captures::Captures,
    toasts: Vec<Toast>,
    logo: egui::TextureHandle,
    size: egui::Vec2,
    restarting: bool,
    /// Which theme the title bar was last tinted for.
    tinted: Option<bool>,
}

pub fn run() -> Result<(), String> {
    if win::already_open() {
        return Ok(());
    }
    let settings = Settings::load();
    let (w, h) = settings.window.unwrap_or((1040, 700));
    let icon = egui::IconData { rgba: ICON.to_vec(), width: 256, height: 256 };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([w as f32, h as f32])
            .with_min_inner_size([460.0, 440.0])
            .with_icon(icon)
            .with_title("PrismDesk"),
        centered: true,
        ..Default::default()
    };
    eframe::run_native("PrismDesk", options, Box::new(|cc| Ok(Box::new(App::new(&cc.egui_ctx, settings)))))
        .map_err(|e| format!("Couldn't open the window: {e}"))
}

const ICON: &[u8] = include_bytes!("../../assets/icon/prismdesk-256.rgba");

impl App {
    fn new(ctx: &egui::Context, settings: Settings) -> Self {
        theme::install(ctx, win::animations_enabled());
        let (tx, inbox) = mpsc::channel();
        let out = Outbox { tx, ctx: ctx.clone() };
        let watcher = out.clone();
        std::thread::spawn(move || adb::watch(|list| watcher.send(Msg::Devices(list))));

        let image = egui::ColorImage::from_rgba_unmultiplied([256, 256], ICON);
        let smooth = egui::TextureOptions {
            mipmap_mode: Some(egui::TextureFilter::Linear),
            ..egui::TextureOptions::LINEAR
        };
        let mut app = Self {
            saved: settings.clone(),
            page: Page::Devices,
            inbox,
            phones: None,
            adb_error: None,
            infos: HashMap::new(),
            asked: HashMap::new(),
            sessions: HashMap::new(),
            expanded: HashSet::new(),
            connect: connect::Connect::default(),
            captures: captures::Captures::new(&out),
            toasts: Vec::new(),
            logo: ctx.load_texture("logo", image, smooth),
            size: egui::Vec2::ZERO,
            restarting: false,
            tinted: None,
            settings,
            out,
        };
        app.apply_theme(ctx);
        app
    }

    fn apply_theme(&mut self, ctx: &egui::Context) {
        ctx.set_theme(match self.settings.theme {
            Theme::System => ThemePreference::System,
            Theme::Dark => ThemePreference::Dark,
            Theme::Light => ThemePreference::Light,
        });
    }

    fn save(&mut self) {
        if self.settings != self.saved {
            self.settings.save();
            self.saved = self.settings.clone();
        }
    }

    fn toast(&mut self, tone: Tone, text: impl Into<String>, path: Option<PathBuf>) {
        let text = text.into();
        self.toasts.retain(|t| t.text != text || t.path != path);
        self.toasts.push(Toast { tone, text, path, born: Instant::now() });
        if self.toasts.len() > 3 {
            self.toasts.remove(0);
        }
    }

    fn name(&self, serial: &str) -> String {
        let listed = || self.phones.iter().flatten().find(|d| d.serial == serial);
        self.infos
            .get(serial)
            .map(|i| i.name.clone())
            .or_else(|| self.settings.names.get(serial).cloned())
            .or_else(|| listed()?.model.clone())
            .unwrap_or_else(|| "Android phone".into())
    }

    fn go(&mut self, page: Page) {
        if self.page == Page::Connect && page != Page::Connect {
            self.connect.leave();
        }
        if page == Page::Captures {
            self.captures.refresh(&self.settings, &self.out);
        }
        self.page = page;
    }

    // ------------------------------------------------------------ messages

    fn receive(&mut self) {
        while let Ok(m) = self.inbox.try_recv() {
            match m {
                Msg::Devices(Ok(list)) => {
                    self.adb_error = None;
                    // A phone that left and came back may be a different state.
                    self.asked.retain(|s, _| list.iter().any(|d| d.serial == *s && d.state == State::Ready));
                    self.phones = Some(list);
                }
                Msg::Devices(Err(e)) => {
                    self.adb_error = Some(e);
                    self.phones = Some(Vec::new());
                }
                Msg::Info(serial, Ok(info)) => {
                    self.settings.names.insert(serial.clone(), info.name.clone());
                    self.infos.insert(serial, info);
                }
                Msg::Info(serial, Err(e)) => log!("[info] {serial}: {e}"),
                Msg::Session(serial, id, update) => self.on_session(&serial, id, update),
                Msg::Connected(result) => {
                    self.connect.busy = None;
                    match result {
                        Ok(serial) => {
                            // Wireless debugging picks a new high port each time it
                            // is switched on; those addresses would only go stale.
                            let port = serial.rsplit_once(':').and_then(|(_, p)| p.parse::<u16>().ok());
                            if port.is_some_and(|p| p < 30_000) {
                                self.settings.remember_address(&serial);
                            }
                            self.toast(Tone::Good, "Phone connected over Wi-Fi", None);
                            if self.page == Page::Connect {
                                self.go(Page::Devices);
                            }
                        }
                        Err(e) if self.page == Page::Connect => self.connect.error = Some(e),
                        Err(e) => self.toast(Tone::Warn, e, None),
                    }
                }
                Msg::Qr(id, scan) => self.connect.on_scan(id, scan),
                Msg::Captures(list) => self.captures.loaded(list),
                Msg::Thumb(path, image) => self.captures.thumb(&self.out.ctx, path, image),
                Msg::Folder(which, path) => {
                    match which {
                        Folder::Pictures => self.settings.pictures = path,
                        Folder::Videos => self.settings.videos = path,
                    }
                    self.toast(Tone::Good, "Folder changed. Open mirrors keep using the old one.", None);
                }
                Msg::Restarted(r) => {
                    self.restarting = false;
                    match r {
                        Ok(()) => self.toast(Tone::Good, "Phone connection restarted", None),
                        Err(e) => self.toast(Tone::Warn, e, None),
                    }
                }
                Msg::Toast(tone, text) => self.toast(tone, text, None),
            }
        }
    }

    fn on_session(&mut self, serial: &str, id: u64, update: session::Update) {
        let Some(s) = self.sessions.get_mut(serial).filter(|s| s.id == id) else { return };
        match update {
            session::Update::Ended(clean) => {
                self.sessions.remove(serial);
                if !clean {
                    let name = self.name(serial);
                    self.toast(Tone::Warn, format!("Mirroring {name} stopped unexpectedly."), None);
                }
            }
            session::Update::Report(Report::Saved(path)) => {
                let path = PathBuf::from(path);
                let video = path.extension().is_some_and(|e| e == "mp4");
                let what = if video { "Recording saved" } else { "Screenshot saved" };
                self.toast(Tone::Good, what, Some(path));
                self.captures.refresh(&self.settings, &self.out);
            }
            session::Update::Report(Report::Note(Tone::Warn, text)) => self.toast(Tone::Warn, text, None),
            session::Update::Report(r) => s.apply(r),
            session::Update::Linked(stream) => s.linked(stream),
        }
    }

    /// Ask ready phones for their name and battery, now and then.
    fn refresh_infos(&mut self, focused: bool) {
        for d in self.phones.iter().flatten().filter(|d| d.state == State::Ready) {
            let due = match self.asked.get(&d.serial) {
                None => true,
                Some(at) => focused && at.elapsed() > INFO_EVERY,
            };
            if due {
                self.asked.insert(d.serial.clone(), Instant::now());
                let (serial, model) = (d.serial.clone(), d.model.clone());
                self.out.spawn(move || {
                    let info = adb::info(&serial, model.as_deref());
                    Msg::Info(serial, info)
                });
            }
        }
        if focused && !self.asked.is_empty() {
            self.out.ctx.request_repaint_after(INFO_EVERY);
        }
    }

    // ------------------------------------------------------------ frame

    fn sidebar(&mut self, ctx: &egui::Context, wide: bool) {
        let p = theme::of(ctx.style().visuals.dark_mode);
        let frame = egui::Frame::none().fill(p.sidebar).inner_margin(Margin::same(12.0));
        egui::SidePanel::left("nav")
            .exact_width(if wide { 212.0 } else { 62.0 })
            .resizable(false)
            .show_separator_line(false)
            .frame(frame)
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = 3.0;
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.add_space(if wide { 8.0 } else { 6.0 });
                    ui.image((self.logo.id(), vec2(26.0, 26.0)));
                    if wide {
                        text(ui, "PrismDesk", semibold(15.5), p.text);
                    }
                });
                ui.add_space(16.0);
                let live = self.sessions.values().any(Session::is_live);
                let on_devices = matches!(self.page, Page::Devices | Page::Connect);
                for (page, ch, label, on, dot) in [
                    (Page::Devices, ic::SMARTPHONE, "Devices", on_devices, live),
                    (Page::Captures, ic::IMAGES, "Captures", self.page == Page::Captures, false),
                    (Page::Settings, ic::SETTINGS, "Settings", self.page == Page::Settings, false),
                    (Page::Help, ic::HELP, "Help", self.page == Page::Help, false),
                ] {
                    if nav(ui, ch, label, on, wide, dot) {
                        self.go(page);
                    }
                }
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                    let row = vec2(ui.available_width(), 34.0);
                    let left = egui::Layout::left_to_right(egui::Align::Center);
                    ui.allocate_ui_with_layout(row, left, |ui| {
                        let dark = ui.visuals().dark_mode;
                        let (ch, tip) =
                            if dark { (ic::SUN, "Use light theme") } else { (ic::MOON, "Use dark theme") };
                        if icon_button(ui, ch, tip, p.dim).clicked() {
                            self.settings.theme = if dark { Theme::Light } else { Theme::Dark };
                            self.apply_theme(ctx);
                        }
                        if wide {
                            text(ui, concat!("Version ", env!("CARGO_PKG_VERSION")), regular(12.0), p.dim);
                        }
                    });
                });
            });
    }

    fn show_toasts(&mut self, ctx: &egui::Context) {
        let life =
            |t: &Toast| Duration::from_secs(if t.path.is_some() || t.tone == Tone::Warn { 7 } else { 4 });
        self.toasts.retain(|t| t.born.elapsed() < life(t));
        if self.toasts.is_empty() {
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(200));
        let mut close = None;
        egui::Area::new("toasts".into()).anchor(Align2::RIGHT_BOTTOM, vec2(-20.0, -20.0)).show(ctx, |ui| {
            for (i, t) in self.toasts.iter().enumerate() {
                let p = pal(ui);
                let id = ui.id().with(t.born);
                let time = ui.style().animation_time;
                let shown = ui.ctx().animate_bool_with_time(id, true, time);
                ui.set_opacity(shown.max(0.05));
                let color = match t.tone {
                    Tone::Good => p.live,
                    Tone::Info => p.accent_text,
                    Tone::Warn => p.warn,
                };
                let card = egui::Frame::none()
                    .fill(p.raised)
                    .stroke(Stroke::new(1.0_f32, p.border))
                    .rounding(Rounding::same(12.0))
                    .shadow(egui::Shadow { offset: vec2(0.0, 6.0), blur: 20.0, spread: 0.0, color: p.shadow })
                    .inner_margin(Margin::symmetric(14.0, 7.0));
                card.show(ui, |ui| {
                    ui.set_width(300.0);
                    let action = if t.path.is_some() { 60.0 } else { 0.0 };
                    let label = ui.painter().layout(t.text.clone(), regular(13.5), p.text, 270.0 - action);
                    let size = vec2(300.0, label.size().y.max(20.0) + 14.0);
                    let (r, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                    let ch = if t.tone == Tone::Warn { ic::ALERT } else { ic::CHECK };
                    let mid = r.center().y;
                    ui.painter().text(
                        pos2(r.left() + 8.0, mid),
                        Align2::CENTER_CENTER,
                        ch,
                        icon(16.0),
                        color,
                    );
                    ui.painter().galley(pos2(r.left() + 28.0, mid - label.size().y / 2.0), label, p.text);
                    if let Some(path) = &t.path {
                        let spot = egui::Rect::from_min_max(pos2(r.right() - 54.0, r.top()), r.max);
                        let show = RichText::new("Show").font(medium(13.5)).color(p.accent_text);
                        let b = egui::Button::new(show)
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::NONE)
                            .wrap_mode(egui::TextWrapMode::Extend);
                        if ui.put(spot, b).on_hover_text("Show in folder").clicked() {
                            win::reveal(path);
                            close = Some(i);
                        }
                    }
                });
                ui.add_space(4.0);
            }
        });
        if let Some(i) = close {
            self.toasts.remove(i);
        }
    }
}

impl eframe::App for App {
    /// Shows for an instant while resizing, and in sub-pixel gaps.
    fn clear_color(&self, v: &egui::Visuals) -> [f32; 4] {
        v.panel_fill.to_normalized_gamma_f32()
    }

    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.receive();
        let (focused, screen, maximized, pressed) = ctx.input(|i| {
            (i.focused, i.screen_rect().size(), i.viewport().maximized == Some(true), i.pointer.any_down())
        });
        self.refresh_infos(focused);
        if !maximized {
            self.size = screen;
        }
        if self.page == Page::Connect && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.go(Page::Devices);
        }

        let dark = ctx.style().visuals.dark_mode;
        let p = theme::of(dark);
        if self.tinted != Some(dark) {
            self.tinted = Some(dark);
            win::tint_title_bar(p.sidebar, p.text2);
        }
        let wide = screen.x >= WIDE;
        self.sidebar(ctx, wide);
        let side = if wide { 32.0 } else { 18.0 };
        egui::CentralPanel::default().frame(egui::Frame::none().fill(p.bg)).show(ctx, |ui| {
            egui::ScrollArea::vertical().id_salt(self.page as u8).auto_shrink(false).show(ui, |ui| {
                egui::Frame::none()
                    .inner_margin(Margin { left: side, right: side, top: 26.0, bottom: 28.0 })
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width().min(MAX_WIDTH));
                        match self.page {
                            Page::Devices => self.devices_page(ui),
                            Page::Connect => self.connect_page(ui),
                            Page::Captures => self.captures_page(ui),
                            Page::Settings => self.settings_page(ui),
                            Page::Help => self.help_page(ui),
                        }
                    });
            });
        });
        self.show_toasts(ctx);
        // Not on every step of a slider drag.
        if !pressed {
            self.save();
        }
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        if self.size.x > 0.0 {
            self.settings.window = Some((self.size.x as u32, self.size.y as u32));
        }
        self.connect.leave();
        self.save();
    }
}
