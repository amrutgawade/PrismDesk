//! Getting a phone onto Wi-Fi: from the cable in one click, by QR code or
//! pairing code (Android 11+), or by address.

use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{pos2, vec2, Align, Color32, Key, Layout, Rect, Rounding, Sense, Ui};
use qrcodegen::{QrCode, QrCodeEcc};

use super::theme::{ic, medium, pal};
use super::widgets::{
    body, callout, card, dim, field, glyph, heading, icon_button, row, segmented, spinner, step, text, title,
    Btn, Kind,
};
use super::{App, Msg, Outbox, Page};
use crate::adb::{self, State};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Tab {
    #[default]
    Qr,
    Code,
    Address,
}

#[derive(Default)]
pub struct Connect {
    tab: Tab,
    address: String,
    pair_address: String,
    code: String,
    /// What's being connected right now (a serial or address).
    pub busy: Option<String>,
    pub error: Option<String>,
    qr: Option<Qr>,
}

/// Progress of a QR pairing.
#[derive(Clone, PartialEq, Eq)]
pub enum Scan {
    Waiting,
    Pairing,
}

struct Qr {
    id: u64,
    code: QrCode,
    scan: Scan,
    stop: Arc<AtomicBool>,
}

impl Drop for Qr {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Connect {
    /// The page closed: stop looking for scans.
    pub fn leave(&mut self) {
        self.qr = None;
        self.error = None;
    }

    pub fn on_scan(&mut self, id: u64, scan: Scan) {
        if let Some(q) = self.qr.as_mut().filter(|q| q.id == id) {
            q.scan = scan;
            self.error = None;
        }
    }
}

impl Qr {
    /// Make a one-time code and watch the network for the phone that scans it.
    /// Scanning makes the phone advertise a pairing service under our name.
    fn start(out: &Outbox) -> Option<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let (name, secret) = (format!("prismdesk-{:06}", random() % 1_000_000), token(10));
        let code = QrCode::encode_text(&payload(&name, &secret), QrCodeEcc::Medium).ok()?;
        let stop = Arc::new(AtomicBool::new(false));
        let (quit, out) = (stop.clone(), out.clone());
        std::thread::spawn(move || {
            while !quit.load(Ordering::Relaxed) {
                let hit = adb::discover()
                    .into_iter()
                    .find(|(n, service, _)| *n == name && service.starts_with("_adb-tls-pairing"));
                if let Some((_, _, addr)) = hit {
                    out.send(Msg::Qr(id, Scan::Pairing));
                    let result = adb::pair(&addr, &secret);
                    if !quit.load(Ordering::Relaxed) || result.is_ok() {
                        out.send(Msg::Connected(result));
                    }
                    return;
                }
                std::thread::sleep(Duration::from_millis(1200));
            }
        });
        Some(Self { id, code, scan: Scan::Waiting, stop })
    }
}

/// What Android's "Pair device with QR code" scanner expects.
fn payload(name: &str, secret: &str) -> String {
    format!("WIFI:T:ADB;S:{name};P:{secret};;")
}

/// The standard library seeds every `RandomState` from the OS generator; plenty
/// for a code that lives a minute on one screen.
fn random() -> u64 {
    std::collections::hash_map::RandomState::new().build_hasher().finish()
}

fn token(len: usize) -> String {
    const SET: &[u8] = b"abcdefghijkmnpqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    (0..len).map(|_| SET[(random() % SET.len() as u64) as usize] as char).collect()
}

impl App {
    pub(super) fn connect_page(&mut self, ui: &mut Ui) {
        row(ui, |ui| {
            if icon_button(ui, ic::ARROW_LEFT, "Back to devices", pal(ui).text2).clicked() {
                self.go(Page::Devices);
            }
            title(ui, "Connect over Wi-Fi", |_| {});
        });
        ui.add_space(4.0);
        body(ui, "The phone and this PC need to be on the same network.");
        ui.add_space(12.0);

        self.cable_card(ui);

        card(ui, |ui| {
            let tabs = [(Tab::Qr, "QR code"), (Tab::Code, "Pairing code"), (Tab::Address, "IP address")];
            if segmented(ui, "tab", &mut self.connect.tab, &tabs) {
                self.connect.error = None;
            }
            ui.add_space(10.0);
            match self.connect.tab {
                Tab::Qr => self.qr_tab(ui),
                Tab::Code => self.code_tab(ui),
                Tab::Address => self.address_tab(ui),
            }
            if let Some(e) = &self.connect.error {
                ui.add_space(8.0);
                let p = pal(ui);
                callout(ui, ic::ALERT, p.warn, p.warn_weak, e);
            }
        });
    }

    /// The easiest way, when a phone is already plugged in.
    fn cable_card(&mut self, ui: &mut Ui) {
        let wired: Vec<String> = self
            .phones
            .iter()
            .flatten()
            .filter(|d| d.state == State::Ready && !adb::is_wireless(&d.serial))
            .map(|d| d.serial.clone())
            .collect();
        if wired.is_empty() {
            return;
        }
        card(ui, |ui| {
            heading(ui, "Already plugged in");
            dim(ui, "Switch to Wi-Fi in one click, then unplug the cable.");
            ui.add_space(4.0);
            for serial in &wired {
                row(ui, |ui| {
                    let p = pal(ui);
                    glyph(ui, ic::SMARTPHONE, 17.0, p.text2);
                    text(ui, self.name(serial), medium(13.5), p.text);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let busy = self.connect.busy.as_ref() == Some(serial);
                        let b = Btn::new(Kind::Primary, "Go wireless")
                            .icon(ic::WIFI)
                            .spoken(format!("Go wireless with {}", self.name(serial)))
                            .busy(busy)
                            .enabled(self.connect.busy.is_none());
                        if ui.add(b).clicked() {
                            let s = serial.clone();
                            self.attempt(serial.clone(), move || adb::go_wireless(&s));
                        }
                    });
                });
            }
        });
        ui.add_space(12.0);
    }

    fn qr_tab(&mut self, ui: &mut Ui) {
        // A failed attempt used the code up, so make a fresh one.
        if self.connect.qr.is_none()
            || (self.connect.error.is_some() && self.connect.busy.is_none() && self.scanned())
        {
            self.connect.qr = Qr::start(&self.out);
        }
        let Some(qr) = &self.connect.qr else { return };
        let scan = qr.scan.clone();
        let steps = |ui: &mut Ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 12.0;
                step(ui, 1, "Open Developer options on the phone", "Needs Android 11 or newer.");
                step(ui, 2, "Turn on Wireless debugging and open it", "Tap the words, not only the switch.");
                step(ui, 3, "Tap Pair device with QR code", "Then point the camera here.");
                ui.horizontal(|ui| {
                    let p = pal(ui);
                    spinner(ui, if scan == Scan::Pairing { p.accent_text } else { p.dim });
                    dim(
                        ui,
                        if scan == Scan::Pairing {
                            "Phone found. Pairing"
                        } else {
                            "Waiting for the phone to scan"
                        },
                    );
                });
            });
        };
        if ui.available_width() > 520.0 {
            ui.horizontal_top(|ui| {
                draw_qr(ui, &qr.code);
                ui.add_space(20.0);
                steps(ui);
            });
        } else {
            draw_qr(ui, &qr.code);
            ui.add_space(8.0);
            steps(ui);
        }
    }

    fn scanned(&self) -> bool {
        self.connect.qr.as_ref().is_some_and(|q| q.scan == Scan::Pairing)
    }

    fn code_tab(&mut self, ui: &mut Ui) {
        body(ui, "In Wireless debugging, tap Pair device with pairing code. Enter what the phone shows.");
        ui.add_space(6.0);
        let p = pal(ui);
        let mut go = false;
        ui.horizontal_wrapped(|ui| {
            ui.vertical(|ui| {
                text(ui, "IP address and port", medium(12.5), p.text2);
                field(ui, &mut self.connect.pair_address, "192.168.1.42:37129", "IP address and port", 210.0);
            });
            ui.vertical(|ui| {
                text(ui, "Pairing code", medium(12.5), p.text2);
                let r = field(ui, &mut self.connect.code, "123456", "Pairing code", 100.0);
                go = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                self.connect.code.retain(|c| c.is_ascii_digit());
                self.connect.code.truncate(6);
            });
            ui.vertical(|ui| {
                text(ui, " ", medium(12.5), p.text2);
                let ok = self.connect.code.len() == 6 && !self.connect.pair_address.trim().is_empty();
                let busy = self.connect.busy.is_some();
                go |= ui.add(Btn::new(Kind::Primary, "Pair").busy(busy).enabled(ok)).clicked();
                go &= ok && !busy;
            });
        });
        if go {
            let (addr, code) = (self.connect.pair_address.trim().to_string(), self.connect.code.clone());
            self.attempt(addr.clone(), move || adb::pair(&addr, &code));
        }
    }

    fn address_tab(&mut self, ui: &mut Ui) {
        body(ui, "For phones that are already paired, or older phones switched to Wi-Fi with adb tcpip. The address is on the Wireless debugging screen.");
        ui.add_space(6.0);
        let p = pal(ui);
        text(ui, "IP address and port", medium(12.5), p.text2);
        let mut go = false;
        ui.horizontal(|ui| {
            let r = field(ui, &mut self.connect.address, "192.168.1.42:5555", "IP address and port", 210.0);
            go = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            let ok = !self.connect.address.trim().is_empty();
            let busy = self.connect.busy.is_some();
            go |= ui.add(Btn::new(Kind::Primary, "Connect").busy(busy).enabled(ok)).clicked();
            go &= ok && !busy;
        });
        if go {
            self.connect_to(self.connect.address.trim().to_string());
        }
    }

    pub(super) fn connect_to(&mut self, address: String) {
        self.attempt(address.clone(), move || adb::connect(&address));
    }

    fn attempt(&mut self, what: String, f: impl FnOnce() -> Result<String, String> + Send + 'static) {
        self.connect.busy = Some(what);
        self.connect.error = None;
        self.out.spawn(move || Msg::Connected(f()));
    }
}

/// Always dark on white with a quiet zone, whatever the theme: that is what
/// phone cameras read reliably.
fn draw_qr(ui: &mut Ui, code: &QrCode) {
    const QUIET: i32 = 3;
    let modules = code.size() + QUIET * 2;
    // Whole physical pixels per module keep the edges sharp.
    let ppp = ui.ctx().pixels_per_point();
    let cell = (204.0 * ppp / modules as f32).floor() / ppp;
    let (r, _) = ui.allocate_exact_size(vec2(1.0, 1.0) * cell * modules as f32, Sense::hover());
    let snap = |v: f32| (v * ppp).round() / ppp;
    let origin = pos2(snap(r.left()), snap(r.top()));
    let paint = ui.painter();
    paint.rect_filled(r, Rounding::same(10.0), Color32::WHITE);
    for y in 0..code.size() {
        let mut x = 0;
        while x < code.size() {
            let from = x;
            while code.get_module(x, y) {
                x += 1;
            }
            if x > from {
                // One rectangle per run, so there are no seams inside it.
                let at = origin + vec2((from + QUIET) as f32, (y + QUIET) as f32) * cell;
                paint.rect_filled(
                    Rect::from_min_size(at, vec2((x - from) as f32 * cell, cell)),
                    0.0,
                    Color32::BLACK,
                );
            }
            x += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_payload_is_what_android_scans() {
        assert_eq!(payload("prismdesk-1", "abc"), "WIFI:T:ADB;S:prismdesk-1;P:abc;;");
    }

    #[test]
    fn secrets_differ_and_need_no_escaping() {
        let (a, b) = (token(10), token(10));
        assert_ne!(a, b);
        assert!(a.len() == 10 && a.chars().all(|c| c.is_ascii_alphanumeric()));
    }
}
