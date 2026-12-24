//! Captures: screenshots and recordings, newest first.

use std::collections::HashMap;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};

use eframe::egui::{
    self, pos2, vec2, Align2, Color32, CursorIcon, Rect, Rounding, Sense, Stroke, Ui, WidgetInfo, WidgetType,
};
use pd_render::Tone;

use super::theme::{ic, icon, medium, pal, regular};
use super::widgets::{body, card, dim, heading, icon_button, segmented, title, Btn, Kind};
use super::{win, App, Msg, Outbox};
use crate::settings::Settings;

#[derive(Clone, PartialEq)]
pub struct Capture {
    pub path: PathBuf,
    video: bool,
    device: String,
    when: String,
    size: String,
    modified: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    All,
    Pictures,
    Videos,
}

pub struct Captures {
    /// None until the first listing arrives.
    items: Option<Vec<Capture>>,
    thumbs: HashMap<PathBuf, Option<egui::TextureHandle>>,
    ask: Sender<PathBuf>,
    filter: Filter,
}

impl Captures {
    pub fn new(out: &Outbox) -> Self {
        let (ask, jobs) = mpsc::channel::<PathBuf>();
        let out = out.clone();
        std::thread::spawn(move || {
            win::com();
            for path in jobs {
                let image = win::thumbnail(&path, 480, 300);
                if !out.send(Msg::Thumb(path, image)) {
                    return;
                }
            }
        });
        Self { items: None, thumbs: HashMap::new(), ask, filter: Filter::All }
    }

    pub fn refresh(&mut self, s: &Settings, out: &Outbox) {
        let dirs = [s.pictures.clone(), s.videos.clone()];
        out.spawn(move || Msg::Captures(list(&dirs)));
    }

    pub fn loaded(&mut self, items: Vec<Capture>) {
        // A changed file (a recording that just finished) needs a new picture.
        let old = self.items.take().unwrap_or_default();
        self.thumbs.retain(|path, _| {
            let time = |l: &[Capture]| l.iter().find(|c| c.path == *path).map(|c| c.modified);
            time(&items).is_some() && time(&items) == time(&old)
        });
        self.items = Some(items);
    }

    pub fn thumb(&mut self, ctx: &egui::Context, path: PathBuf, image: Option<egui::ColorImage>) {
        let texture = image.map(|i| ctx.load_texture("thumb", i, egui::TextureOptions::LINEAR));
        self.thumbs.insert(path, texture);
    }
}

fn list(dirs: &[PathBuf]) -> Vec<Capture> {
    let mut out: Vec<Capture> = Vec::new();
    for dir in dirs {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let (path, Ok(meta)) = (e.path(), e.metadata()) else { continue };
            let video = match path.extension().and_then(|e| e.to_str()) {
                Some("png") => false,
                Some("mp4") => true,
                _ => continue,
            };
            // The same folder may be set for both kinds.
            if !meta.is_file() || out.iter().any(|c| c.path == path) {
                continue;
            }
            out.push(Capture {
                video,
                device: device_of(&path),
                when: win::when(meta.last_write_time()),
                size: size(meta.len()),
                modified: meta.last_write_time(),
                path,
            });
        }
    }
    out.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| b.path.cmp(&a.path)));
    out
}

/// "Pixel 9 Pro 2026-12-25 02.24.01.png" -> "Pixel 9 Pro"
fn device_of(path: &Path) -> String {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let words: Vec<&str> = stem.split(' ').collect();
    let date = words.iter().rposition(|w| w.len() == 10 && w.chars().filter(|c| *c == '-').count() == 2);
    match date {
        Some(i) if i > 0 => words[..i].join(" "),
        _ => stem.into_owned(),
    }
}

fn size(bytes: u64) -> String {
    let mb = bytes as f64 / 1_048_576.0;
    if mb >= 1024.0 {
        format!("{:.1} GB", mb / 1024.0)
    } else if mb >= 1.0 {
        format!("{mb:.1} MB")
    } else {
        format!("{} KB", bytes.div_ceil(1024))
    }
}

enum Act {
    Open,
    Reveal,
    Copy,
    Delete,
}

impl App {
    pub(super) fn captures_page(&mut self, ui: &mut Ui) {
        title(ui, "Captures", |ui| {
            for (label, name, dir) in [
                ("Recordings", "Open the recordings folder", &self.settings.videos),
                ("Screenshots", "Open the screenshots folder", &self.settings.pictures),
            ] {
                let b = Btn::new(Kind::Ghost, label).icon(ic::FOLDER).spoken(name.into());
                if ui.add(b).on_hover_text(dir.display().to_string()).clicked() {
                    let _ = std::fs::create_dir_all(dir);
                    if let Err(e) = win::open(dir) {
                        self.out.send(Msg::Toast(Tone::Warn, e));
                    }
                }
            }
        });
        ui.add_space(14.0);
        let Some(items) = &self.captures.items else { return };
        if items.is_empty() {
            card(ui, |ui| {
                heading(ui, "Nothing captured yet");
                body(ui, "While a phone is mirroring, press Ctrl+S for a screenshot or Ctrl+R to record. They show up here.");
            });
            return;
        }
        let filters =
            [(Filter::All, "All"), (Filter::Pictures, "Screenshots"), (Filter::Videos, "Recordings")];
        segmented(ui, "filter", &mut self.captures.filter, &filters);
        ui.add_space(10.0);

        let filter = self.captures.filter;
        let shown: Vec<Capture> = items
            .iter()
            .filter(|c| filter == Filter::All || c.video == (filter == Filter::Videos))
            .cloned()
            .collect();
        if shown.is_empty() {
            dim(ui, "None of these yet.");
            return;
        }
        const GAP: f32 = 14.0;
        let width = ui.available_width();
        let columns = ((width + GAP) / (230.0 + GAP)).floor().max(1.0);
        let w = (width - GAP * (columns - 1.0)) / columns;
        let mut act = None;
        ui.spacing_mut().item_spacing = vec2(GAP, GAP);
        for line in shown.chunks(columns as usize) {
            ui.horizontal(|ui| {
                for c in line {
                    if let Some(a) = self.capture_tile(ui, c, w) {
                        act = Some((a, c.path.clone()));
                    }
                }
            });
        }
        if let Some((a, path)) = act {
            self.capture_action(a, path);
        }
    }

    fn capture_tile(&mut self, ui: &mut Ui, c: &Capture, w: f32) -> Option<Act> {
        let p = pal(ui);
        let picture_h = (w * 0.8).round();
        let (rect, _) = ui.allocate_exact_size(vec2(w, picture_h + 58.0), Sense::hover());
        if !ui.is_rect_visible(rect) {
            return None; // off-screen: no thumbnail work
        }
        let id = ui.id().with(&c.path);
        let picture = Rect::from_min_size(rect.min, vec2(w, picture_h));
        let r = ui.interact(picture, id, Sense::click());
        r.widget_info(|| {
            let kind = if c.video { "recording" } else { "screenshot" };
            WidgetInfo::labeled(
                WidgetType::ImageButton,
                true,
                format!("Open {kind}, {}, {}", c.device, c.when),
            )
        });

        let round = Rounding::same(12.0);
        ui.painter().rect(rect, round, p.surface, Stroke::new(1.0_f32, p.border));
        let inner = picture.shrink(5.0);
        let thumb = self.captures.thumbs.get(&c.path).cloned().unwrap_or_else(|| {
            self.captures.thumbs.insert(c.path.clone(), None); // asked; don't ask twice
            let _ = self.captures.ask.send(c.path.clone());
            None
        });
        let soft = Rounding::same(8.0);
        ui.painter().rect_filled(inner, soft, p.inset);
        match thumb {
            Some(t) => {
                // Whole picture, never cropped: phones are tall, tiles are wide.
                let size = t.size_vec2();
                let s = (inner.width() / size.x).min(inner.height() / size.y);
                let at = Rect::from_center_size(inner.center(), size * s);
                let r = if at.width() > inner.width() - 1.0 { soft } else { Rounding::same(3.0) };
                egui::Image::new((t.id(), at.size())).rounding(r).paint_at(ui, at);
            }
            None => {
                let ch = if c.video { ic::FILM } else { ic::IMAGE };
                ui.painter().text(inner.center(), Align2::CENTER_CENTER, ch, icon(26.0), p.dim);
            }
        }
        if c.video {
            let at = inner.center();
            ui.painter().circle_filled(at, 18.0, Color32::from_black_alpha(170));
            // Nudged right: a triangle's middle is not its bounding box's.
            ui.painter().text(
                at + vec2(1.5, 0.0),
                Align2::CENTER_CENTER,
                ic::PLAY,
                icon(16.0),
                Color32::WHITE,
            );
        }
        let hover = ui.ctx().animate_bool_with_time(id.with("h"), r.hovered(), ui.style().animation_time);
        let edge =
            Stroke::new(1.5_f32, p.accent_text.gamma_multiply(if r.has_focus() { 1.0 } else { hover }));
        ui.painter().rect_stroke(inner, soft, edge);

        let text_at = pos2(rect.left() + 13.0, picture.bottom() + 3.0);
        let clip = Rect::from_min_max(text_at, pos2(rect.right() - 84.0, rect.bottom()));
        let paint = ui.painter().with_clip_rect(clip.intersect(ui.clip_rect()));
        paint.text(text_at, Align2::LEFT_TOP, &c.device, medium(13.0), p.text);
        paint.text(text_at + vec2(0.0, 19.0), Align2::LEFT_TOP, &c.when, regular(12.0), p.dim);
        paint.text(text_at + vec2(0.0, 34.0), Align2::LEFT_TOP, &c.size, regular(12.0), p.dim);

        let mut act = None;
        let bar =
            Rect::from_min_max(pos2(rect.right() - 78.0, picture.bottom() + 8.0), rect.max - vec2(6.0, 10.0));
        let mut b = ui.new_child(
            egui::UiBuilder::new().max_rect(bar).layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        b.spacing_mut().item_spacing.x = 0.0;
        if icon_button(&mut b, ic::COPY, "Copy file", p.dim).clicked() {
            act = Some(Act::Copy);
        }
        if icon_button(&mut b, ic::TRASH, "Move to Recycle Bin", p.dim).clicked() {
            act = Some(Act::Delete);
        }

        let r = r.on_hover_cursor(CursorIcon::PointingHand);
        r.context_menu(|ui| {
            for (label, a) in [
                ("Open", Act::Open),
                ("Show in folder", Act::Reveal),
                ("Copy file", Act::Copy),
                ("Move to Recycle Bin", Act::Delete),
            ] {
                if ui.button(label).clicked() {
                    act = Some(a);
                    ui.close_menu();
                }
            }
        });
        if r.clicked() {
            act = Some(Act::Open);
        }
        act
    }

    fn capture_action(&mut self, act: Act, path: PathBuf) {
        match act {
            Act::Open => {
                if let Err(e) = win::open(&path) {
                    self.toast(Tone::Warn, e, None);
                }
            }
            Act::Reveal => win::reveal(&path),
            Act::Copy => {
                use clipboard_win::{formats::FileList, Clipboard, Setter};
                let name = path.display().to_string();
                let done = Clipboard::new_attempts(10)
                    .and_then(|_c| clipboard_win::empty().and_then(|()| FileList.write_clipboard(&[name])));
                match done {
                    Ok(()) => self.toast(Tone::Good, "Copied. Paste it into a chat or folder.", None),
                    Err(_) => self.toast(Tone::Warn, "The clipboard is busy. Try again.", None),
                }
            }
            Act::Delete => {
                let dirs = [self.settings.pictures.clone(), self.settings.videos.clone()];
                self.out.spawn(move || {
                    win::com();
                    match win::recycle(&path) {
                        Ok(()) => Msg::Captures(list(&dirs)),
                        Err(e) => Msg::Toast(Tone::Warn, e),
                    }
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_name_comes_from_the_file_name() {
        let d = |s: &str| device_of(Path::new(s));
        assert_eq!(d(r"C:\v\Pixel 9 Pro 2026-12-25 02.24.01.png"), "Pixel 9 Pro");
        assert_eq!(d(r"C:\v\Pixel 9 Pro 2026-12-25 02.24.01 (2).mp4"), "Pixel 9 Pro");
        assert_eq!(d(r"C:\v\holiday.mp4"), "holiday");
    }

    #[test]
    fn sizes_are_short() {
        assert_eq!(
            (size(1), size(523_187), size(1_688_259)),
            ("1 KB".into(), "511 KB".into(), "1.6 MB".into())
        );
        assert_eq!(size(3 << 30), "3.0 GB");
    }

    #[test]
    fn lists_newest_first_and_only_captures() {
        let dir = std::env::temp_dir().join(format!("pd-list-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["A 2026-01-01 10.00.00.png", "B 2026-01-02 10.00.00.mp4", "notes.txt"] {
            std::fs::write(dir.join(name), b"x").unwrap();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let l = list(&[dir.clone(), dir.clone()]);
        let names: Vec<_> = l.iter().map(|c| (c.device.as_str(), c.video)).collect();
        assert_eq!(names, [("B", true), ("A", false)]);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
