//! One phone, one window: the mirror process.
//!
//! The render thread runs [`Mirror::run`], a loop that sleeps until something
//! happens. Socket readers, the recorder, file transfers and the dashboard link
//! run on their own threads and post [`Msg`]s; the window thread posts input
//! events. Nothing here polls, and nothing slow happens on this thread, so a
//! frame goes from socket to screen without waiting on anything else.

use std::collections::VecDeque;
use std::io::{BufRead, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use pd_audio::Player;
use pd_decode::Decoder;
use pd_media::Codec;
use pd_render::{Action, Event, Fonts, Phase, Picture, Renderer, Tone, Ui, View, Waker, Window};
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, IsIconic, MessageBoxW, SetForegroundWindow, ShowWindow, MB_ICONWARNING, MB_OK, SW_RESTORE,
};

use crate::control::{self, key, Pointer, Touch};
use crate::link::{Command, Rec, Report};
use crate::recorder::{self, Recorder};
use crate::settings::{Device, Settings};
use crate::transport::{self, Packet, Session};
use crate::{adb, log, paths};

pub const FONTS: Fonts = Fonts {
    regular: include_bytes!("../assets/fonts/Geist-Regular.ttf"),
    medium: include_bytes!("../assets/fonts/Geist-Medium.ttf"),
    semibold: include_bytes!("../assets/fonts/Geist-SemiBold.ttf"),
    mono: include_bytes!("../assets/fonts/GeistMono-Regular.ttf"),
    icons: include_bytes!("../assets/fonts/lucide.ttf"),
};
const ICON: &[u8] = include_bytes!("../assets/icon/prismdesk-256.png");

/// A returning phone passes through "not found" and "offline" for a few seconds.
/// Until this has passed, don't trouble anyone with advice about it.
const SETTLING: Duration = Duration::from_secs(6);

type AnyResult<T> = Result<T, Box<dyn std::error::Error>>;

pub struct Launch {
    pub serial: String,
    pub name: String,
    pub device: Device,
    pub settings: Settings,
    /// The dashboard's control socket, if it started us.
    pub port: Option<u16>,
}

/// Everything other threads tell the render thread. `u32` is the session a
/// message belongs to, so leftovers from a dropped one are ignored.
enum Msg {
    Started(u32, Result<Session, String>),
    Video(u32, Packet),
    Ended(u32),
    PhoneSays(u32, String),
    Clipboard(String),
    Command(Command),
    Recorder(u32, recorder::Event),
    Notice(Tone, String),
    Saved(PathBuf),
}

/// Posts messages and wakes the render thread.
#[derive(Clone)]
struct Inbox {
    tx: Sender<Msg>,
    waker: Waker,
}

impl Inbox {
    fn send(&self, m: Msg) -> bool {
        let ok = self.tx.send(m).is_ok();
        self.waker.wake();
        ok
    }
}

/// Where the audio thread sends PCM while a recording is running.
type AudioTap = Arc<Mutex<Option<Sender<recorder::Input>>>>;

struct Live {
    // Dropped first: ends the writer thread, then the server and tunnel.
    control: Sender<Vec<u8>>,
    _session: Session,
    decoder: Decoder,
    codec: Codec,
    has_audio: bool,
    /// Rate-limits asking the phone for a new keyframe after decode errors.
    last_reset: Instant,
}

struct Mirror {
    launch: Launch,
    window: Window,
    renderer: Renderer,
    player: Arc<Player>,
    inbox: Inbox,
    link: Option<TcpStream>,

    epoch: u32,
    live: Option<Live>,
    starting: bool,
    retry_at: Option<Instant>,
    /// When the running outage began.
    down_since: Option<Instant>,
    was_connected: bool,
    codec: Codec,
    /// The stream's current parameter sets, for starting a recording.
    config: Option<(Codec, Vec<u8>)>,

    recorder: Option<Recorder>,
    rec_id: u32,
    tap: AudioTap,

    finger: Option<Finger>,
    stats: Stats,
    show_stats: bool,
    warned_input: bool,
}

#[derive(Clone, Copy)]
struct Finger {
    at: (u32, u32),
    size: (u32, u32),
    pinch: bool,
}

/// Run a mirror until its window closes.
pub fn run(launch: Launch) -> AnyResult<()> {
    let title = format!("{} \u{2013} PrismDesk", launch.name);
    if already_mirroring(&launch.serial, &title) {
        return Ok(());
    }
    let (window, events) = Window::open(pd_render::Options {
        title,
        icon_png: ICON,
        pinned: launch.device.pinned,
        fullscreen: launch.device.fullscreen,
        toolbar: launch.settings.toolbar,
    })?;
    let ui = Ui {
        view: View::Status {
            title: format!("Connecting to {}", launch.name),
            detail: "Starting the stream".into(),
            busy: true,
        },
        recording: None,
        rec_pending: false,
        muted: false,
        audio: launch.device.audio,
        input: launch.device.input,
        screen_off: false,
        stats: None,
    };
    let mut renderer = Renderer::new(&window, FONTS, ui)?;
    log!("[render] {}", renderer.adapter());
    let (tx, rx) = mpsc::channel();
    let inbox = Inbox { tx, waker: window.waker() };
    let link = launch.port.and_then(|p| connect_dashboard(p, &inbox));

    let mut codec = launch.device.quality().codec;
    if !pd_decode::supports(codec) {
        log!("[decode] no {} decoder, using H.264", codec.label());
        codec = Codec::H264;
        renderer.toast(
            Tone::Info,
            "This PC can't decode HEVC, so H.264 is in use. HEVC Video Extensions in the Microsoft Store adds it.",
        );
    }
    let mut mirror = Mirror {
        codec,
        launch,
        window,
        renderer,
        player: Arc::new(Player::new()),
        inbox,
        link,
        epoch: 0,
        live: None,
        starting: false,
        retry_at: Some(Instant::now()),
        down_since: None,
        was_connected: false,
        config: None,
        recorder: None,
        rec_id: 0,
        tap: AudioTap::default(),
        finger: None,
        stats: Stats::new(),
        show_stats: false,
        warned_input: false,
    };
    mirror.run(&events, &rx)
}

/// One mirror per phone: if there is one, bring it forward instead.
fn already_mirroring(serial: &str, title: &str) -> bool {
    unsafe {
        let name = HSTRING::from(format!("PrismDesk-mirror-{}", serial.replace('\\', "_")));
        let handle = CreateMutexW(None, false, &name);
        if handle.is_err() || GetLastError() != ERROR_ALREADY_EXISTS {
            return false; // the mutex lives until this process exits
        }
        if let Ok(w) = FindWindowW(PCWSTR::null(), &HSTRING::from(title)) {
            if IsIconic(w).as_bool() {
                let _ = ShowWindow(w, SW_RESTORE);
            }
            let _ = SetForegroundWindow(w);
        }
        true
    }
}

pub fn show_error(msg: &str) {
    unsafe {
        MessageBoxW(None, &HSTRING::from(msg), &HSTRING::from("PrismDesk"), MB_OK | MB_ICONWARNING);
    }
}

fn connect_dashboard(port: u16, inbox: &Inbox) -> Option<TcpStream> {
    let stream = TcpStream::connect(("127.0.0.1", port)).ok()?;
    stream.set_nodelay(true).ok();
    let reader = stream.try_clone().ok()?;
    let inbox = inbox.clone();
    std::thread::spawn(move || {
        // If the dashboard closes, the mirror simply carries on by itself.
        for line in std::io::BufReader::new(reader).lines().map_while(Result::ok) {
            if let Some(c) = Command::parse(&line) {
                if !inbox.send(Msg::Command(c)) {
                    return;
                }
            }
        }
    });
    Some(stream)
}

impl Mirror {
    fn run(&mut self, events: &Receiver<Event>, inbox: &Receiver<Msg>) -> AnyResult<()> {
        loop {
            for e in events.try_iter() {
                if e == Event::Close {
                    self.stop_recording();
                    return Ok(());
                }
                self.on_event(e);
            }

            // Decode everything that has arrived, but show only the newest:
            // falling behind costs frames, never latency.
            let mut newest = None;
            for m in inbox.try_iter() {
                if let Msg::Video(epoch, packet) = m {
                    if epoch == self.epoch {
                        self.on_video(packet, &mut newest);
                    }
                } else {
                    self.on_message(m)?;
                }
            }
            if let Some((f, at)) = newest {
                let c = f.crop;
                self.renderer.upload(&Picture {
                    texture: &f.texture,
                    slice: f.subresource,
                    crop: (c.x, c.y, c.width, c.height),
                    bt601: f.color.bt601,
                    full_range: f.color.full_range,
                })?;
                self.stats.pending = Some(at);
                if self.renderer.ui().view != View::Live {
                    self.renderer.update(|u| u.view = View::Live);
                    self.report(Report::Live);
                }
            }

            if self.renderer.present()? {
                self.stats.presented();
            }
            self.tick();
            let until = [self.retry_at, self.live.as_ref().map(|_| self.stats.due())]
                .into_iter()
                .flatten()
                .min()
                .map_or(Duration::from_secs(5), |t| t.saturating_duration_since(Instant::now()));
            self.renderer.wait(until);
        }
    }

    fn report(&mut self, r: Report) {
        if let Some(s) = &mut self.link {
            if s.write_all(r.encode().as_bytes()).is_err() {
                self.link = None;
            }
        }
    }

    /// Tell the user something, here and on the dashboard.
    fn notice(&mut self, tone: Tone, text: &str) {
        log!("[notice] {text}");
        self.renderer.toast(tone, text);
        self.report(Report::Note(tone, text.into()));
    }

    // ------------------------------------------------------------ session

    fn tick(&mut self) {
        let now = Instant::now();
        if self.retry_at.is_some_and(|t| now >= t) && !self.starting {
            self.retry_at = None;
            self.connect();
        }
        if self.live.is_some() && now >= self.stats.due() {
            let (report, text) = self.stats.roll(self.renderer.video_size(), self.codec);
            self.report(report);
            let shown = self.show_stats.then_some(text);
            self.renderer.update(|u| u.stats = shown);
        }
    }

    fn connect(&mut self) {
        self.epoch += 1;
        self.starting = true;
        let d = &self.launch.device;
        let options = transport::Options {
            serial: self.launch.serial.clone(),
            quality: crate::settings::Quality { codec: self.codec, ..d.quality() },
            audio: d.audio,
            phone_audio: d.phone_audio,
            stay_awake: d.stay_awake,
            show_touches: d.show_touches,
        };
        let (inbox, epoch) = (self.inbox.clone(), self.epoch);
        std::thread::spawn(move || {
            let lines = inbox.clone();
            let session = transport::start(&options, move |l| {
                lines.send(Msg::PhoneSays(epoch, l.into()));
            });
            inbox.send(Msg::Started(epoch, session));
        });
    }

    fn on_started(&mut self, session: Result<Session, String>) -> AnyResult<()> {
        self.starting = false;
        let mut session = match session {
            Ok(s) => s,
            Err(why) => {
                self.wait_and_retry(why);
                return Ok(());
            }
        };
        log!("[session] connected");
        self.down_since = None;
        self.was_connected = true;
        let decoder = Decoder::new(self.renderer.device(), self.codec).map_err(|e| {
            format!("Windows couldn't start the {} video decoder.\n\n{e}", self.codec.label())
        })?;

        let epoch = self.epoch;
        let mut video = session.video.take().ok_or("no video socket")?;
        let inbox = self.inbox.clone();
        std::thread::Builder::new().name("video-in".into()).spawn(move || {
            while let Ok(p) = transport::read_packet(&mut video) {
                if !inbox.send(Msg::Video(epoch, p)) {
                    return;
                }
            }
            inbox.send(Msg::Ended(epoch));
        })?;

        let has_audio = session.audio.is_some();
        if let Some(mut audio) = session.audio.take() {
            let (player, tap) = (self.player.clone(), self.tap.clone());
            std::thread::Builder::new().name("audio-in".into()).spawn(move || {
                while let Ok(p) = transport::read_packet(&mut audio) {
                    if p.config {
                        continue;
                    }
                    player.push(&p.data);
                    if let Some(t) = &*tap.lock().unwrap() {
                        let _ = t.send(recorder::Input::Audio { pcm: p.data, pts_us: p.pts_us });
                    }
                }
            })?;
        }

        let mut writer = session.control.try_clone()?;
        let (control, outgoing) = mpsc::channel::<Vec<u8>>();
        std::thread::Builder::new().name("control-out".into()).spawn(move || {
            for m in outgoing {
                if writer.write_all(&m).is_err() {
                    return;
                }
            }
        })?;
        let mut reader = session.control.try_clone()?;
        let inbox = self.inbox.clone();
        std::thread::Builder::new().name("control-in".into()).spawn(move || {
            while let Ok(m) = control::read_device(&mut reader) {
                if let Some(text) = m {
                    inbox.send(Msg::Clipboard(text));
                }
            }
        })?;

        let screen_off = self.launch.device.screen_off && self.launch.device.input;
        if screen_off {
            let _ = control.send(control::display_power(false));
        }
        self.renderer.update(|u| u.screen_off = screen_off);
        self.report(Report::ScreenOff(screen_off));
        self.stats = Stats::new();
        self.live = Some(Live {
            control,
            _session: session,
            decoder,
            codec: self.codec,
            has_audio,
            last_reset: Instant::now(),
        });
        Ok(())
    }

    /// The stream ended or never began: show why and try again shortly.
    fn wait_and_retry(&mut self, why: String) {
        let down = self.down_since.get_or_insert_with(Instant::now).elapsed();
        let retry = retry_delay(down);
        log!("[session] {why} (retry in {retry:?})");
        // "Unauthorized" is different: the phone really is showing a prompt.
        let settling = self.was_connected && down < SETTLING && why != adb::TAP_ALLOW;
        let (title, why) = if settling {
            ("Reconnecting", "The connection dropped.".to_string())
        } else {
            ("Waiting for your phone", why)
        };
        self.live = None;
        self.finger = None;
        self.config = None;
        if let Some(r) = &self.recorder {
            // Bank what we have; recording resumes with the stream.
            let _ = r.sender().send(recorder::Input::Break);
            self.set_recording(Rec::Pending);
        }
        self.renderer.update(|u| {
            u.stats = None;
            u.view = View::Status {
                title: title.into(),
                detail: format!("{why}\nMirroring resumes by itself."),
                busy: true,
            }
        });
        self.report(Report::Waiting(why));
        self.retry_at = Some(Instant::now() + retry);
    }

    // ------------------------------------------------------------ messages

    fn on_message(&mut self, m: Msg) -> AnyResult<()> {
        match m {
            Msg::Started(e, s) if e == self.epoch => self.on_started(s)?,
            Msg::Ended(e) if e == self.epoch && self.live.is_some() => {
                self.wait_and_retry("The connection dropped.".into());
            }
            Msg::PhoneSays(e, line) if e == self.epoch => self.on_phone_line(&line),
            Msg::Clipboard(text) => {
                if clipboard_win::set_clipboard_string(&text).is_err() {
                    log!("[clip] couldn't open the Windows clipboard");
                }
            }
            Msg::Command(Command::Stop) => self.window.close(),
            Msg::Command(Command::Do(a)) => self.on_action(a),
            Msg::Notice(tone, text) => self.notice(tone, &text),
            Msg::Saved(path) => self.saved(&path, "Screenshot saved"),
            Msg::Recorder(id, e) if id == self.rec_id => match e {
                recorder::Event::Started(at) => {
                    self.set_recording(Rec::On);
                    self.renderer.update(|u| u.recording = Some(at));
                }
                recorder::Event::Saved(path) => self.saved(&path, "Recording saved"),
                recorder::Event::Failed(why) => {
                    self.stop_recording();
                    self.notice(Tone::Warn, &why);
                }
            },
            // A finished recording's last file arrives after we've moved on.
            Msg::Recorder(_, recorder::Event::Saved(path)) => self.saved(&path, "Recording saved"),
            _ => {}
        }
        Ok(())
    }

    fn saved(&mut self, path: &Path, what: &str) {
        self.renderer.toast(Tone::Good, what);
        self.report(Report::Saved(path.display().to_string()));
    }

    /// Some server output is worth telling the user about.
    fn on_phone_line(&mut self, line: &str) {
        if line.contains("INJECT_EVENTS") && !self.warned_input {
            self.warned_input = true;
            self.notice(
                Tone::Warn,
                "Your phone is blocking clicks and typing. In Developer options, turn on \u{201c}USB debugging (Security settings)\u{201d}, then reconnect.",
            );
        } else if line.contains("ERROR: ") && line.contains("audio") {
            self.notice(Tone::Warn, "The phone couldn't share its audio. Unlock it and start again; Android 11 or later is needed.");
        }
    }

    fn on_video(&mut self, p: Packet, newest: &mut Option<(pd_decode::DecodedFrame, Instant)>) {
        let Some(live) = &mut self.live else { return };
        self.stats.received(p.data.len());
        if p.config {
            self.config = Some((live.codec, p.data.clone()));
        }
        let started = Instant::now();
        let mut out = Vec::new();
        if let Err(e) = live.decoder.decode(&p.data, p.pts_us as i64 * 10, &mut out) {
            log!("[decode] {e}");
            if live.last_reset.elapsed() > Duration::from_secs(2) {
                live.last_reset = Instant::now();
                let _ = live.control.send(control::reset_video());
            }
        }
        self.stats.decoded(started.elapsed());
        if let Some(f) = out.pop() {
            *newest = Some((f, p.at));
        }
        if let Some(r) = &self.recorder {
            let _ = r.sender().send(if p.config {
                recorder::Input::Config(live.codec, p.data)
            } else {
                recorder::Input::Video { data: p.data, pts_us: p.pts_us, key: p.key }
            });
        }
    }

    // ------------------------------------------------------------ input

    fn send(&self, m: Vec<u8>) {
        if let Some(l) = &self.live {
            let _ = l.control.send(m);
        }
    }

    fn on_event(&mut self, e: Event) {
        let input = self.launch.device.input;
        match e {
            Event::Action(a) => self.on_action(a),
            Event::Files(files) => self.send_files(files),
            Event::EnteredFullscreen => {
                self.renderer
                    .toast(Tone::Info, "Press Esc to leave full screen. Controls are at the right edge.");
            }
            _ if !input => {}
            Event::Pointer { phase, x, y, size, pinch } => {
                let touch = match phase {
                    Phase::Down => Touch::Down,
                    Phase::Move => Touch::Move,
                    Phase::Up => Touch::Up,
                };
                self.touch(touch, Finger { at: (x, y), size, pinch });
            }
            Event::PointerCancel => {
                if let Some(f) = self.finger {
                    self.touch(Touch::Up, f);
                }
            }
            Event::Scroll { x, y, size, h, v } => self.send(control::scroll((x, y), size, h, v)),
            Event::Text(t) => self.send(control::text(&t)),
            Event::Key { code, down, repeat, meta } => {
                self.send(control::keycode(down, code, u32::from(repeat), meta));
            }
            Event::Close => {}
        }
    }

    fn touch(&mut self, t: Touch, f: Finger) {
        // A drag that began before a reconnect has no finger down any more.
        if t != Touch::Down && self.finger.is_none() {
            return;
        }
        self.finger = (t != Touch::Up).then_some(f);
        self.send(control::touch(t, Pointer::Mouse, f.at, f.size));
        if f.pinch {
            // The second finger mirrors the first through the center.
            let at = ((f.size.0 - 1).saturating_sub(f.at.0), (f.size.1 - 1).saturating_sub(f.at.1));
            self.send(control::touch(t, Pointer::SecondFinger, at, f.size));
        }
    }

    fn on_action(&mut self, a: Action) {
        if a.is_input() && !self.launch.device.input {
            self.renderer.toast(Tone::Info, "Input is off for this device.");
            return;
        }
        if a.is_input() && self.live.is_none() {
            return;
        }
        match a {
            Action::Back => self.send(control::back()),
            Action::Home => self.send(control::press(key::HOME)),
            Action::Recents => self.send(control::press(key::APP_SWITCH)),
            Action::VolumeUp => self.send(control::press(key::VOLUME_UP)),
            Action::VolumeDown => self.send(control::press(key::VOLUME_DOWN)),
            Action::Power => self.send(control::press(key::POWER)),
            Action::Notifications => self.send(control::notifications()),
            Action::Rotate => self.send(control::rotate()),
            Action::ScreenPower => {
                let off = !self.renderer.ui().screen_off;
                self.send(control::display_power(!off));
                self.renderer.update(|u| u.screen_off = off);
                self.report(Report::ScreenOff(off));
                let text = if off { "Phone screen off. Mirroring continues." } else { "Phone screen on" };
                self.renderer.toast(Tone::Info, text);
            }
            Action::Screenshot => self.screenshot(false),
            Action::CopyScreenshot => self.screenshot(true),
            Action::Record if self.recorder.is_some() => self.stop_recording(),
            Action::Record => self.start_recording(),
            Action::Mute if !self.launch.device.audio => {}
            Action::Mute => {
                let muted = !self.renderer.ui().muted;
                self.player.set_muted(muted);
                self.renderer.update(|u| u.muted = muted);
                self.report(Report::Muted(muted));
            }
            Action::Paste => match clipboard_win::get_clipboard_string() {
                Ok(t) if !t.is_empty() => self.send(control::clipboard(&t, true)),
                _ => self.renderer.toast(Tone::Info, "There's no text on the clipboard."),
            },
            Action::Stats => {
                self.show_stats = !self.show_stats;
                let text = self.show_stats.then(|| "Measuring\u{2026}".to_string());
                self.renderer.update(|u| u.stats = text);
            }
            Action::Pin => self.window.toggle_pin(),
            Action::Fullscreen => self.window.toggle_fullscreen(),
            Action::Toolbar => self.window.toggle_toolbar(),
        }
    }

    // ------------------------------------------------------------ captures

    fn screenshot(&mut self, copy: bool) {
        let shot = match self.renderer.screenshot() {
            Ok(Some(s)) => s,
            Ok(None) => return self.renderer.toast(Tone::Info, "Nothing on screen yet."),
            Err(e) => return self.notice(Tone::Warn, &format!("Screenshot failed: {e}")),
        };
        let (dir, name) = (self.launch.settings.pictures.clone(), self.launch.name.clone());
        let inbox = self.inbox.clone();
        // Compressing a 1440p PNG takes tens of ms; not on the render thread.
        std::thread::spawn(move || {
            let (w, h, rgba) = shot;
            inbox.send(if copy {
                match copy_image(w, h, &rgba) {
                    Ok(()) => Msg::Notice(Tone::Good, "Screenshot copied".into()),
                    Err(e) => Msg::Notice(Tone::Warn, format!("Couldn't copy the screenshot: {e}")),
                }
            } else {
                match save_png(&dir, &name, w, h, &rgba) {
                    Ok(path) => Msg::Saved(path),
                    Err(e) => Msg::Notice(Tone::Warn, format!("Couldn't save to {}: {e}", dir.display())),
                }
            });
        });
    }

    fn set_recording(&mut self, r: Rec) {
        self.renderer.update(|u| {
            u.rec_pending = r == Rec::Pending;
            if r != Rec::On {
                u.recording = None;
            }
        });
        self.report(Report::Rec(r));
    }

    fn start_recording(&mut self) {
        let Some(live) = &self.live else {
            return self.renderer.toast(Tone::Info, "Recording needs a live picture.");
        };
        let (dir, name) = (self.launch.settings.videos.clone(), self.launch.name.clone());
        self.rec_id += 1;
        let (inbox, id) = (self.inbox.clone(), self.rec_id);
        let recorder = Recorder::start(
            self.config.clone(),
            live.has_audio,
            move || paths::capture(&dir, &name, "mp4"),
            move |e| {
                inbox.send(Msg::Recorder(id, e));
            },
        );
        *self.tap.lock().unwrap() = Some(recorder.sender());
        // A recording must open on a keyframe, and phones can go ten seconds
        // between them, so ask for one now.
        let _ = live.control.send(control::reset_video());
        self.recorder = Some(recorder);
        self.set_recording(Rec::Pending);
    }

    fn stop_recording(&mut self) {
        *self.tap.lock().unwrap() = None;
        if self.recorder.take().is_some() {
            self.set_recording(Rec::Off);
        }
    }

    /// Dropped files: APKs are installed, anything else goes to Download.
    fn send_files(&mut self, files: Vec<PathBuf>) {
        let (inbox, serial) = (self.inbox.clone(), self.launch.serial.clone());
        std::thread::spawn(move || {
            let mut queue: VecDeque<PathBuf> = files.into();
            while let Some(f) = queue.pop_front() {
                let name = f.file_name().unwrap_or_default().to_string_lossy().into_owned();
                let apk = f.extension().is_some_and(|e| e.eq_ignore_ascii_case("apk"));
                let say = |tone, text| inbox.send(Msg::Notice(tone, text));
                say(Tone::Info, format!("{} {name}\u{2026}", if apk { "Installing" } else { "Sending" }));
                let path = f.to_string_lossy();
                let args =
                    if apk { vec!["install", "-r", &path] } else { vec!["push", &path, "/sdcard/Download/"] };
                let limit = Duration::from_secs(30 * 60);
                match adb::run(Some(&serial), &args, limit) {
                    Ok(_) if apk => say(Tone::Good, format!("{name} installed")),
                    Ok(_) => say(Tone::Good, format!("{name} is in the phone's Download folder")),
                    Err(e) => say(Tone::Warn, format!("{name}: {e}")),
                };
            }
        });
    }
}

fn save_png(dir: &Path, name: &str, w: u32, h: u32, rgba: &[u8]) -> std::io::Result<PathBuf> {
    let path = paths::capture(dir, name, "png")?;
    let file = std::io::BufWriter::new(std::fs::File::create(&path)?);
    let mut enc = png::Encoder::new(file, w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().and_then(|mut wr| wr.write_image_data(rgba)).map_err(std::io::Error::other)?;
    Ok(path)
}

/// Put an image on the Windows clipboard as a 32-bit bottom-up BMP.
fn copy_image(w: u32, h: u32, rgba: &[u8]) -> Result<(), String> {
    let mut bmp = Vec::with_capacity(54 + rgba.len());
    bmp.extend_from_slice(b"BM");
    for v in [54 + rgba.len() as u32, 0, 54, 40, w, h] {
        bmp.extend_from_slice(&v.to_le_bytes());
    }
    bmp.extend_from_slice(&[1, 0, 32, 0]);
    bmp.extend_from_slice(&[0; 24]);
    for row in rgba.chunks_exact(w as usize * 4).rev() {
        bmp.extend(row.as_chunks::<4>().0.iter().flat_map(|p| [p[2], p[1], p[0], 255]));
    }
    clipboard_win::set_clipboard(clipboard_win::formats::Bitmap, &bmp).map_err(|e| e.to_string())
}

/// Rolling half-second performance counters.
struct Stats {
    since: Instant,
    frames: u32,
    bytes: usize,
    shown: u32,
    decode: Duration,
    /// Arrival time of the picture waiting to be presented.
    pending: Option<Instant>,
    latency: Duration,
}

impl Stats {
    const PERIOD: Duration = Duration::from_millis(500);

    fn new() -> Self {
        Self {
            since: Instant::now(),
            frames: 0,
            bytes: 0,
            shown: 0,
            decode: Duration::ZERO,
            pending: None,
            latency: Duration::ZERO,
        }
    }
    fn due(&self) -> Instant {
        self.since + Self::PERIOD
    }
    fn received(&mut self, bytes: usize) {
        self.frames += 1;
        self.bytes += bytes;
    }
    fn decoded(&mut self, t: Duration) {
        self.decode += t;
    }
    fn presented(&mut self) {
        if let Some(at) = self.pending.take() {
            self.shown += 1;
            self.latency += at.elapsed();
        }
    }

    fn roll(&mut self, size: (u32, u32), codec: Codec) -> (Report, String) {
        let secs = self.since.elapsed().as_secs_f32();
        let avg = |t: Duration, n: u32| t.as_secs_f32() * 1000.0 / n.max(1) as f32;
        let fps = (self.shown as f32 / secs).round() as u32;
        let kbps = (self.bytes as f32 * 8.0 / 1000.0 / secs) as u32;
        let (ms, decode) = (avg(self.latency, self.shown), avg(self.decode, self.frames));
        let text = format!(
            "{} x {}  {}\n{fps} fps  {:.1} Mbps\ndecode {decode:.1} ms\nUSB to screen {ms:.1} ms",
            size.0,
            size.1,
            codec.label(),
            kbps as f32 / 1000.0,
        );
        *self = Self { pending: self.pending, ..Self::new() };
        (Report::Stats { fps, kbps, ms, size }, text)
    }
}

/// Eager at first, when the phone is most likely on its way back; easy on the
/// battery once it clearly isn't.
fn retry_delay(down: Duration) -> Duration {
    match down.as_secs() {
        0..=14 => Duration::from_millis(300),
        15..=59 => Duration::from_secs(1),
        _ => Duration::from_secs(3),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retries_stay_quick_while_the_phone_is_likely_to_return() {
        let at = |s| retry_delay(Duration::from_secs(s));
        assert!(at(0) < Duration::from_millis(500) && at(10) == at(0));
        assert!(at(30) > at(0) && at(3600) > at(30));
        assert!(at(u64::MAX) <= Duration::from_secs(3));
    }
}
