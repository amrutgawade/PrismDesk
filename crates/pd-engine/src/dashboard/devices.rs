//! Devices: every phone adb can see, how to start mirroring it, and live
//! controls for the ones that are running.

use eframe::egui::{self, vec2, Align, Align2, Layout, Rounding, Sense, Ui};
use pd_media::Codec;
use pd_render::{Action, Tone};

use super::session::{Phase, Session};
use super::theme::{ic, icon, medium, mono, pal, regular, semibold};
use super::widgets::{
    badge, battery, body, callout, card, dim, glyph, heading, icon_button, line, row, segmented, spinner,
    step, switch, text, tile, title, Btn, Kind,
};
use super::{App, Msg, Page};
use crate::adb::{self, Listed, State};
use crate::link::{Command, Rec};
use crate::log;
use crate::settings::{Device, Preset};

/// Below this a card stacks what it otherwise puts side by side.
const NARROW: f32 = 480.0;

impl App {
    pub(super) fn devices_page(&mut self, ui: &mut Ui) {
        title(ui, "Devices", |ui| {
            if ui.add(Btn::new(Kind::Secondary, "Connect over Wi-Fi").icon(ic::WIFI)).clicked() {
                self.go(Page::Connect);
            }
        });
        ui.add_space(14.0);

        if let Some(e) = self.adb_error.clone() {
            let p = pal(ui);
            callout(ui, ic::ALERT, p.warn, p.warn_weak, &format!("Can't look for phones. {e}"));
            ui.add_space(12.0);
        }
        let Some(phones) = self.phones.clone() else {
            ui.horizontal(|ui| {
                spinner(ui, pal(ui).dim);
                body(ui, "Looking for phones");
            });
            return;
        };
        if phones.is_empty() && self.adb_error.is_none() {
            first_run(ui);
            ui.add_space(12.0);
        }
        let hardware = |s: &str| self.infos.get(s).map(|i| i.hardware.clone());
        let shown: Vec<&Listed> =
            phones.iter().filter(|d| !adb::is_spare_link(d, &phones, hardware)).collect();
        for d in shown {
            ui.push_id(&d.serial, |ui| card(ui, |ui| self.device_card(ui, d)));
            ui.add_space(12.0);
        }
        self.recent_addresses(ui, &phones);
    }

    fn device_card(&mut self, ui: &mut Ui, d: &Listed) {
        let p = pal(ui);
        let name = self.name(&d.serial);
        let info = self.infos.get(&d.serial).cloned();
        let ready = d.state == State::Ready;
        let session = self.sessions.get(&d.serial);
        let (running, live) = (session.is_some(), session.is_some_and(Session::is_live));
        let stopping = session.is_some_and(|s| s.stopping);

        let narrow = ui.available_width() < NARROW;
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(44.0, 44.0), Sense::hover());
            let (fill, fg, ch) = if !ready {
                (p.warn_weak, p.warn, if d.state == State::Unauthorized { ic::LOCK } else { ic::UNPLUG })
            } else {
                let ch = if info.as_ref().is_some_and(|i| i.tablet) { ic::TABLET } else { ic::SMARTPHONE };
                if live {
                    (p.live_weak, p.live, ch)
                } else {
                    (p.inset, p.text2, ch)
                }
            };
            ui.painter().rect_filled(r, Rounding::same(11.0), fill);
            ui.painter().text(r.center(), Align2::CENTER_CENTER, ch, icon(21.0), fg);
            ui.add_space(4.0);

            // The button is laid out first so a long name gives way, not it.
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ready {
                    if running {
                        let b = Btn::new(Kind::Danger, "Stop")
                            .icon(ic::SQUARE)
                            .busy(stopping)
                            .spoken(format!("Stop mirroring {name}"));
                        if ui.add(b).clicked() {
                            self.command(&d.serial, Command::Stop);
                        }
                    } else {
                        let b = Btn::new(Kind::Primary, if narrow { "Start" } else { "Start mirroring" })
                            .icon(ic::PLAY)
                            .spoken(format!("Start mirroring {name}"));
                        if ui.add(b).clicked() {
                            self.start(&d.serial);
                        }
                    }
                }
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    ui.add_space(3.0);
                    ui.horizontal(|ui| {
                        let label = egui::RichText::new(&name).font(semibold(15.5)).color(p.text);
                        ui.add(egui::Label::new(label).truncate());
                    });
                    ui.horizontal(|ui| self.device_facts(ui, d, info.as_ref()));
                });
            });
        });

        match d.state {
            State::Ready => {}
            State::Unauthorized => {
                ui.add_space(8.0);
                body(ui, "Unlock the phone and tap Allow when it asks about USB debugging. Tick \u{201c}Always allow from this computer\u{201d} so it only asks once.");
                dim(ui, "No prompt? Unplug the cable and plug it back in.");
                return;
            }
            State::Offline => {
                ui.add_space(8.0);
                body(ui, "The phone isn't answering. Unlock it, or unplug the cable and plug it back in.");
                if adb::is_wireless(&d.serial)
                    && ui.add(Btn::new(Kind::Ghost, "Disconnect").icon(ic::UNPLUG)).clicked()
                {
                    self.disconnect(&d.serial);
                }
                return;
            }
            State::Other => {
                ui.add_space(8.0);
                body(ui, "The phone is connected but not ready. Start it normally, then set its USB mode to File transfer.");
                return;
            }
        }

        if let Some(s) = self.sessions.get(&d.serial) {
            ui.add_space(6.0);
            let command = live_controls(ui, s);
            if let Some(c) = command {
                self.command(&d.serial, c);
            }
        }
        ui.add_space(6.0);
        line(ui);
        ui.add_space(6.0);
        self.device_options(ui, &d.serial);
    }

    fn device_facts(&self, ui: &mut Ui, d: &Listed, info: Option<&adb::Info>) {
        let p = pal(ui);
        ui.spacing_mut().item_spacing.x = 5.0;
        let wireless = adb::is_wireless(&d.serial);
        glyph(ui, if wireless { ic::WIFI } else { ic::USB }, 13.0, p.dim);
        dim(ui, if wireless { "Wi-Fi" } else { "USB" }).on_hover_text(&d.serial);
        match d.state {
            State::Ready => {}
            State::Unauthorized => return badge(ui, "Needs permission", p.warn, p.warn_weak),
            State::Offline => return badge(ui, "Offline", p.warn, p.warn_weak),
            State::Other => return badge(ui, "Not ready", p.warn, p.warn_weak),
        }
        let Some(i) = info else { return };
        if !i.android.is_empty() {
            ui.add_space(6.0);
            dim(ui, format!("Android {}", i.android));
        }
        if let Some(level) = i.battery {
            ui.add_space(6.0);
            let (ch, color) = battery(level, i.charging, p);
            glyph(ui, ch, 15.0, color);
            dim(ui, format!("{level}%"));
        }
    }

    fn device_options(&mut self, ui: &mut Ui, serial: &str) {
        let before = self.settings.device(serial);
        let mut o = before.clone();
        let open = self.expanded.contains(serial);

        let mut more = |ui: &mut Ui| {
            let ch = if open { ic::CHEVRON_DOWN } else { ic::CHEVRON_RIGHT };
            let b = Btn::new(Kind::Ghost, if open { "Fewer options" } else { "More options" }).icon(ch);
            if ui.add(b).clicked() && !self.expanded.remove(serial) {
                self.expanded.insert(serial.into());
            }
        };
        let narrow = ui.available_width() < NARROW;
        ui.horizontal(|ui| {
            segmented(ui, "preset", &mut o.preset, &Preset::ALL.map(|p| (p, p.label())));
            if !narrow {
                ui.with_layout(Layout::right_to_left(Align::Center), &mut more);
            }
        });
        dim(ui, o.preset.hint());
        if o.preset == Preset::Custom {
            custom_quality(ui, &mut o);
        }
        if narrow {
            more(ui);
        }
        if open {
            ui.add_space(4.0);
            let sdk = self.infos.get(serial).map_or(0, |i| i.sdk);
            ui.scope(|ui| more_options(ui, &mut o, sdk));
        }
        if o != before {
            self.settings.devices.insert(serial.into(), o.clone());
        }

        // Quality and capture options are fixed when the stream starts.
        if self.sessions.get(serial).is_some_and(|s| !s.stopping && s.options != o) {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let p = pal(ui);
                glyph(ui, ic::INFO, 14.0, p.accent_text);
                let t = egui::RichText::new("Your changes apply the next time you start mirroring.");
                ui.add(egui::Label::new(t.font(regular(12.5)).color(p.dim)).wrap());
            });
        }
    }

    fn recent_addresses(&mut self, ui: &mut Ui, phones: &[Listed]) {
        let rest: Vec<String> = self
            .settings
            .addresses
            .iter()
            .filter(|a| !phones.iter().any(|d| d.serial == **a))
            .cloned()
            .collect();
        if rest.is_empty() {
            return;
        }
        ui.add_space(8.0);
        heading(ui, "Connected before over Wi-Fi");
        ui.add_space(2.0);
        card(ui, |ui| {
            for (i, addr) in rest.iter().enumerate() {
                if i > 0 {
                    line(ui);
                }
                row(ui, |ui| {
                    let p = pal(ui);
                    glyph(ui, ic::WIFI, 16.0, p.dim);
                    ui.add_space(2.0);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if icon_button(ui, ic::TRASH, "Forget this address", p.dim).clicked() {
                            self.settings.addresses.retain(|a| a != addr);
                        }
                        let busy = self.connect.busy.as_deref() == Some(addr);
                        let b = Btn::new(Kind::Secondary, "Connect")
                            .spoken(format!("Connect to {addr}"))
                            .busy(busy)
                            .enabled(self.connect.busy.is_none());
                        if ui.add(b).clicked() {
                            self.connect_to(addr.clone());
                        }
                        // What's left of the row, so a long name gives way.
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            let mut job = egui::text::LayoutJob::default();
                            if let Some(name) = self.settings.names.get(addr) {
                                job.append(name, 0.0, egui::TextFormat::simple(medium(13.5), p.text));
                                job.append("  ", 0.0, egui::TextFormat::simple(medium(13.5), p.text));
                            }
                            job.append(addr, 0.0, egui::TextFormat::simple(mono(12.5), p.dim));
                            ui.add(egui::Label::new(job).truncate()).on_hover_text(addr);
                        });
                    });
                });
            }
        });
    }

    // ------------------------------------------------------------ actions

    pub(super) fn start(&mut self, serial: &str) {
        // The mirror reads its options from disk.
        self.save();
        match Session::start(serial, self.settings.device(serial), &self.out) {
            Ok(s) => {
                self.sessions.insert(serial.into(), s);
            }
            Err(e) => {
                log!("[session] {e}");
                self.toast(Tone::Warn, e, None);
            }
        }
    }

    fn command(&mut self, serial: &str, c: Command) {
        if let Some(s) = self.sessions.get_mut(serial) {
            s.send(c);
        }
    }

    fn disconnect(&mut self, serial: &str) {
        let serial = serial.to_string();
        self.out.spawn(move || {
            let quick = std::time::Duration::from_secs(6);
            match adb::run(None, &["disconnect", &serial], quick) {
                Ok(_) => Msg::Toast(Tone::Info, "Phone disconnected".into()),
                Err(e) => Msg::Toast(Tone::Warn, e),
            }
        });
    }
}

/// Status line and controls for a running mirror.
fn live_controls(ui: &mut Ui, s: &Session) -> Option<Command> {
    let p = pal(ui);
    let why = match &s.phase {
        _ if s.stopping => Some("Stopping"),
        Phase::Waiting(why) => Some(why.as_str()),
        Phase::Live => None,
    };
    if let Some(why) = why {
        ui.horizontal(|ui| {
            spinner(ui, p.accent_text);
            body(ui, why);
        });
        return None;
    }
    ui.horizontal(|ui| {
        badge(ui, "Live", p.live, p.live_weak);
        if let Some(st) = s.stats {
            let mbps = f64::from(st.kbps) / 1000.0;
            let line = if ui.available_width() < NARROW - 60.0 {
                format!("{:>3} fps  {mbps:>4.1} Mbps", st.fps)
            } else {
                let (w, h) = st.size;
                format!("{w}\u{d7}{h}   {:>3} fps   {mbps:>4.1} Mbps   {:>4.1} ms", st.fps, st.ms)
            };
            text(ui, line, mono(12.0), p.dim)
                .on_hover_text("Picture size, frames per second, bandwidth, and the time from receiving a frame to showing it");
        }
        if let Some(at) = s.rec_since {
            let t = at.elapsed().as_secs();
            badge(ui, &format!("Recording {:02}:{:02}", t / 60, t % 60), p.danger, p.danger_weak);
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
        }
    });

    let sound = s.options.audio;
    let recording = s.rec != Rec::Off;
    let on = |yes: bool, c| yes.then_some(c);
    let mut tiles = vec![
        (ic::CAMERA, "Screenshot", None, Action::Screenshot),
        (
            if recording { ic::SQUARE } else { ic::RECORD },
            if recording { "Stop rec" } else { "Record" },
            on(recording, p.danger),
            Action::Record,
        ),
    ];
    if sound {
        let ch = if s.muted { ic::VOLUME_OFF } else { ic::VOLUME };
        tiles.push((ch, if s.muted { "Unmute" } else { "Mute" }, on(s.muted, p.warn), Action::Mute));
    }
    if s.options.input {
        tiles.push((ic::ROTATE, "Rotate", None, Action::Rotate));
        let label = if s.screen_off { "Screen on" } else { "Screen off" };
        tiles.push((ic::MONITOR_OFF, label, on(s.screen_off, p.accent_text), Action::ScreenPower));
    }
    tiles.push((ic::PIN, "On top", None, Action::Pin));
    let gap = 8.0;
    let columns = if ui.available_width() < NARROW { tiles.len().div_ceil(2) } else { tiles.len() };
    let n = columns as f32;
    let width = ((ui.available_width() - gap * (n - 1.0)) / n).min(118.0);
    let mut out = None;
    for line in tiles.chunks(columns) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for (ch, label, active, action) in line {
                if tile(ui, *ch, label, *active, width).clicked() {
                    out = Some(Command::Do(*action));
                }
            }
        });
    }
    out
}

fn custom_quality(ui: &mut Ui, o: &mut Device) {
    let q = &mut o.custom;
    ui.add_space(4.0);
    let field = |ui: &mut Ui, label: &str, add: &mut dyn FnMut(&mut Ui)| {
        if ui.available_width() < NARROW {
            text(ui, label, medium(13.0), pal(ui).text2);
            ui.horizontal(add);
            return;
        }
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(96.0, 34.0), Sense::hover());
            let p = pal(ui);
            ui.painter().text(r.left_center(), Align2::LEFT_CENTER, label, medium(13.0), p.text2);
            add(ui);
        });
    };
    field(ui, "Longest side", &mut |ui| {
        let sizes = [(1280, "1280"), (1600, "1600"), (1920, "1920"), (2560, "2560"), (0, "Native")];
        segmented(ui, "size", &mut q.max_size, &sizes);
    });
    field(ui, "Frame rate", &mut |ui| {
        segmented(ui, "fps", &mut q.fps, &[(30, "30"), (60, "60"), (90, "90"), (120, "120")]);
    });
    field(ui, "Codec", &mut |ui| {
        segmented(ui, "codec", &mut q.codec, &[(Codec::H264, "H.264"), (Codec::H265, "HEVC")]);
    });
    field(ui, "Bitrate", &mut |ui| {
        ui.add(egui::Slider::new(&mut q.mbps, 2..=80).logarithmic(true).show_value(false));
        text(ui, format!("{} Mbps", q.mbps), mono(12.5), pal(ui).text2);
    });
}

fn more_options(ui: &mut Ui, o: &mut Device, sdk: u32) {
    let known = sdk > 0;
    ui.spacing_mut().item_spacing.x = 40.0; // the gutter
    ui.columns(if ui.available_width() > 560.0 { 2 } else { 1 }, |c| {
        let last = c.len() - 1;
        let p = pal(&c[0]);
        for ui in c.iter_mut() {
            ui.spacing_mut().item_spacing.y = 2.0;
        }
        text(&mut c[0], "Stream", regular(12.5), p.dim);
        let sound = if known && sdk < 30 {
            "Needs Android 11 or newer on the phone"
        } else {
            "Hear the phone through this PC"
        };
        switch(&mut c[0], &mut o.audio, "Play sound here", sound);
        if o.audio {
            let hint = if known && sdk < 33 {
                "Needs Android 13 or newer"
            } else {
                "Otherwise the phone goes quiet"
            };
            switch(&mut c[0], &mut o.phone_audio, "Keep sound on the phone too", hint);
        }
        switch(&mut c[0], &mut o.input, "Control with mouse and keyboard", "Turn off to only watch");
        if last == 0 {
            c[0].add_space(8.0);
        }
        text(&mut c[last], "Phone and window", regular(12.5), p.dim);
        switch(
            &mut c[last],
            &mut o.stay_awake,
            "Keep the phone awake",
            "While it's plugged in and mirroring",
        );
        switch(&mut c[last], &mut o.screen_off, "Turn the phone's screen off", "It keeps running, just dark");
        switch(&mut c[last], &mut o.show_touches, "Show touches", "Dots where fingers touch, for demos");
        switch(&mut c[last], &mut o.pinned, "Keep the window on top", "");
        switch(&mut c[last], &mut o.fullscreen, "Start in full screen", "");
    });
}

fn first_run(ui: &mut Ui) {
    card(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 12.0;
        heading(ui, "Plug in your phone to get started");
        ui.add_space(2.0);
        setup_steps(ui);
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            spinner(ui, pal(ui).dim);
            dim(ui, "Watching for a phone. It appears here by itself.");
        });
    });
}

pub(super) fn setup_steps(ui: &mut Ui) {
    step(
        ui,
        1,
        "Unlock Developer options",
        "On the phone, open Settings, then About phone, and tap Build number seven times.",
    );
    step(ui, 2, "Turn on USB debugging", "It's in Settings, System, Developer options. On Xiaomi phones, also turn on USB debugging (Security settings).");
    step(
        ui,
        3,
        "Connect the USB cable and tap Allow",
        "The phone asks once whether it can trust this computer.",
    );
}
