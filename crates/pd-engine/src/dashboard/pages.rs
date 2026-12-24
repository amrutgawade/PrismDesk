//! Settings and Help.

use std::path::Path;
use std::time::Duration;

use eframe::egui::{self, vec2, Align, Layout, Ui};

use super::devices::setup_steps;
use super::theme::{ic, medium, mono, pal, regular, semibold};
use super::widgets::{
    body, card, dim, heading, keycap, line, link, row, segmented, switch, text, title, Btn, Kind,
};
use super::{win, App, Folder, Msg};
use crate::settings::{Settings, Theme};
use crate::{adb, log};

const SITE: &str = "https://amrutgawade.github.io/PrismDesk/";
const REPO: &str = "https://github.com/amrutgawade/PrismDesk";

const CREDITS: [(&str, &str); 9] = [
    ("scrcpy server, by Genymobile", "Apache-2.0"),
    ("egui and eframe", "MIT or Apache-2.0"),
    ("windows-rs", "MIT or Apache-2.0"),
    ("cpal", "Apache-2.0"),
    ("png", "MIT or Apache-2.0"),
    ("clipboard-win", "BSL-1.0"),
    ("QR Code generator, by Project Nayuki", "MIT"),
    ("Geist typeface, by Vercel", "OFL-1.1"),
    ("Lucide icons", "ISC"),
];

/// Keys, and what they do.
type Shortcut = (&'static [&'static str], &'static str);

const SHORTCUTS: [(&str, &[Shortcut]); 3] = [
    (
        "Capture",
        &[
            (&["Ctrl", "S"], "Save a screenshot"),
            (&["Ctrl", "Shift", "S"], "Copy a screenshot"),
            (&["Ctrl", "R"], "Start or stop recording"),
        ],
    ),
    (
        "Phone",
        &[
            (&["Right click"], "Back"),
            (&["Middle click"], "Home"),
            (&["Ctrl", "H"], "Home"),
            (&["Ctrl", "N"], "Open notifications"),
            (&["Ctrl", "L"], "Rotate"),
            (&["Ctrl", "O"], "Turn the phone's screen off or on"),
            (&["Ctrl", "P"], "Power button"),
            (&["Ctrl", "\u{2191} \u{2193}"], "Volume"),
            (&["Ctrl", "V"], "Paste text from this PC"),
            (&["Ctrl", "Drag"], "Pinch to zoom"),
        ],
    ),
    (
        "Window",
        &[
            (&["F11"], "Full screen"),
            (&["Ctrl", "M"], "Mute"),
            (&["Ctrl", "T"], "Keep on top"),
            (&["Ctrl", "B"], "Show or hide the toolbar"),
            (&["Ctrl", "I"], "Show stream statistics"),
        ],
    ),
];

const ANSWERS: [(&str, &str); 6] = [
    ("My phone doesn't appear", "Try another USB cable or port; some cables only charge. Then check that USB debugging is on, and set the phone's USB mode to File transfer."),
    ("I can see the screen but clicks do nothing", "On Xiaomi, Redmi and POCO phones, turn on USB debugging (Security settings) in Developer options, then start mirroring again."),
    ("There's no sound", "Sound needs Android 11 or newer. On Android 11, unlock the phone before you start mirroring."),
    ("It stutters over Wi-Fi", "Use the Low latency preset, prefer a 5 GHz network, or plug in the cable."),
    ("Some apps show a black picture", "Banking and streaming apps block screen capture. That's the app's choice, and PrismDesk can't change it."),
    ("How do I send a file?", "Drop it on the mirror window. APK files are installed; anything else goes to the phone's Download folder."),
];

impl App {
    pub(super) fn settings_page(&mut self, ui: &mut Ui) {
        title(ui, "Settings", |_| {});
        ui.add_space(14.0);

        card(ui, |ui| {
            heading(ui, "Appearance");
            row(ui, |ui| {
                text(ui, "Theme", medium(13.5), pal(ui).text);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let options = [(Theme::System, "System"), (Theme::Dark, "Dark"), (Theme::Light, "Light")];
                    if segmented(ui, "theme", &mut self.settings.theme, &options) {
                        let ctx = ui.ctx().clone();
                        self.apply_theme(&ctx);
                    }
                });
            });
            line(ui);
            switch(
                ui,
                &mut self.settings.toolbar,
                "Toolbar beside the phone",
                "Buttons for Back, Home, volume, captures and more. Ctrl+B shows or hides it at any time.",
            );
        });
        ui.add_space(12.0);

        card(ui, |ui| {
            heading(ui, "Where captures are saved");
            let defaults = Settings::default();
            for (label, which) in [("Screenshots", Folder::Pictures), ("Recordings", Folder::Videos)] {
                let (path, default) = match which {
                    Folder::Pictures => (self.settings.pictures.clone(), &defaults.pictures),
                    Folder::Videos => (self.settings.videos.clone(), &defaults.videos),
                };
                if which == Folder::Videos {
                    line(ui);
                }
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add(Btn::new(Kind::Secondary, "Change")).clicked() {
                            self.choose(which, &path);
                        }
                        if path != *default && ui.add(Btn::new(Kind::Ghost, "Use default")).clicked() {
                            self.out.send(Msg::Folder(which, default.clone()));
                        }
                        ui.with_layout(Layout::top_down(Align::Min), |ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            text(ui, label, medium(13.5), pal(ui).text);
                            let shown = path.display().to_string();
                            let t = egui::RichText::new(&shown).font(mono(12.0)).color(pal(ui).dim);
                            ui.add(egui::Label::new(t).truncate()).on_hover_text(shown);
                        });
                    });
                });
            }
        });
        ui.add_space(12.0);

        card(ui, |ui| {
            heading(ui, "Troubleshooting");
            dim(ui, "Restart the phone connection if a phone is stuck. Logs stay on this PC and help when reporting a problem.");
            ui.add_space(2.0);
            ui.horizontal_wrapped(|ui| {
                let b = Btn::new(Kind::Secondary, "Restart phone connection").icon(ic::REFRESH);
                if ui.add(b.busy(self.restarting)).clicked() {
                    self.restart_adb();
                }
                if ui.add(Btn::new(Kind::Secondary, "Open logs").icon(ic::FOLDER)).clicked() {
                    let _ = win::open(&log::dir());
                }
            });
        });
        ui.add_space(12.0);

        card(ui, |ui| self.about(ui));
    }

    fn choose(&self, which: Folder, start: &Path) {
        let (out, start) = (self.out.clone(), start.to_path_buf());
        std::thread::spawn(move || {
            win::com();
            let what = if which == Folder::Pictures { "Save screenshots in" } else { "Save recordings in" };
            if let Some(path) = win::pick_folder(what, &start) {
                out.send(Msg::Folder(which, path));
            }
        });
    }

    fn restart_adb(&mut self) {
        self.restarting = true;
        self.out.spawn(|| {
            let wait = Duration::from_secs(10);
            let _ = adb::run(None, &["kill-server"], wait);
            Msg::Restarted(adb::run(None, &["start-server"], wait).map(|_| ()))
        });
    }

    fn about(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        ui.horizontal(|ui| {
            ui.image((self.logo.id(), vec2(38.0, 38.0)));
            ui.add_space(4.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                text(ui, "PrismDesk", semibold(15.5), p.text);
                dim(ui, concat!("Version ", env!("CARGO_PKG_VERSION"), ", MIT licensed"));
            });
        });
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 18.0;
            link(ui, "Website", SITE);
            link(ui, "Source code", REPO);
            link(ui, "Check for updates", &format!("{REPO}/releases"));
            link(ui, "Report a problem", &format!("{REPO}/issues"));
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            dim(ui, "Designed and built by");
            link(ui, "Amrut Gawade", "https://amrut.is-a.dev/");
        });
        ui.add_space(4.0);
        egui::CollapsingHeader::new(egui::RichText::new("Open-source components").font(medium(13.5))).show(ui, |ui| {
            for (name, license) in CREDITS {
                ui.horizontal(|ui| {
                    body(ui, name);
                    dim(ui, license);
                });
            }
            dim(ui, "Phones are reached with adb from Android platform-tools. PrismDesk isn't affiliated with Google or Genymobile.");
        });
    }

    pub(super) fn help_page(&mut self, ui: &mut Ui) {
        title(ui, "Help", |_| {});
        ui.add_space(14.0);
        card(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 12.0;
            heading(ui, "Set up a phone");
            setup_steps(ui);
        });
        ui.add_space(12.0);

        card(ui, |ui| {
            heading(ui, "Shortcuts in the mirror window");
            dim(ui, "Click to tap, drag to swipe, scroll with the wheel, and just type.");
            ui.add_space(6.0);
            let two = ui.available_width() > 600.0;
            ui.columns(if two { 2 } else { 1 }, |c| {
                let last = c.len() - 1;
                for (i, (group, keys)) in SHORTCUTS.iter().enumerate() {
                    // The long middle group gets a column to itself.
                    let ui = &mut c[if i == 1 { last } else { 0 }];
                    text(ui, *group, medium(13.0), pal(ui).text);
                    for (caps, what) in *keys {
                        ui.horizontal(|ui| {
                            ui.set_min_height(26.0);
                            let start = ui.cursor().left();
                            ui.spacing_mut().item_spacing.x = 4.0;
                            for k in *caps {
                                keycap(ui, k);
                            }
                            ui.add_space((start + 132.0 - ui.cursor().left()).max(4.0));
                            let t = egui::RichText::new(*what).font(regular(13.5)).color(pal(ui).text2);
                            ui.add(egui::Label::new(t).wrap());
                        });
                    }
                    ui.add_space(8.0);
                }
            });
        });
        ui.add_space(12.0);

        card(ui, |ui| {
            heading(ui, "If something isn't right");
            ui.add_space(2.0);
            for (i, (q, a)) in ANSWERS.iter().enumerate() {
                if i > 0 {
                    line(ui);
                }
                ui.spacing_mut().item_spacing.y = 6.0;
                text(ui, *q, medium(13.5), pal(ui).text);
                body(ui, *a);
            }
        });
    }
}
