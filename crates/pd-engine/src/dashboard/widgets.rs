//! The dashboard's own controls. All of them are real egui widgets underneath:
//! focusable with Tab, named for screen readers, with hover/press/focus states.

use eframe::egui::{
    self, pos2, vec2, Align2, Color32, CursorIcon, FontId, Id, Margin, Rect, Response, RichText, Rounding,
    Sense, Stroke, Ui, Vec2, WidgetInfo, WidgetType,
};

use super::theme::{ic, icon, medium, mono, pal, regular, semibold, Pal};

/// Blend two opaque-ish colours.
fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    Color32::from_rgba_premultiplied(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()), l(a.a(), b.a()))
}

fn anim(ui: &Ui, id: Id, on: bool) -> f32 {
    ui.ctx().animate_bool_with_time(id, on, ui.style().animation_time)
}

fn focus_ring(ui: &Ui, r: &Response, rect: Rect, radius: f32) {
    if r.has_focus() {
        let line = Stroke::new(2.0_f32, pal(ui).accent_text);
        ui.painter().rect_stroke(rect.expand(2.0), Rounding::same(radius + 2.0), line);
    }
}

// ---------------------------------------------------------------- text

pub fn text(ui: &mut Ui, s: impl Into<String>, font: FontId, color: Color32) -> Response {
    ui.label(RichText::new(s).font(font).color(color))
}
/// Page title, with room for actions on the right.
pub fn title(ui: &mut Ui, s: &str, actions: impl FnOnce(&mut Ui)) {
    row(ui, |ui| {
        text(ui, s, semibold(21.0), pal(ui).text);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), actions);
    });
}
pub fn heading(ui: &mut Ui, s: &str) {
    text(ui, s, semibold(14.5), pal(ui).text);
}
pub fn body(ui: &mut Ui, s: impl Into<String>) {
    text(ui, s, regular(13.5), pal(ui).text2);
}
pub fn dim(ui: &mut Ui, s: impl Into<String>) -> Response {
    text(ui, s, regular(12.5), pal(ui).dim)
}
pub fn glyph(ui: &mut Ui, ch: char, size: f32, color: Color32) -> Response {
    let (r, resp) = ui.allocate_exact_size(Vec2::splat(size + 2.0), Sense::hover());
    ui.painter().text(r.center(), Align2::CENTER_CENTER, ch, icon(size), color);
    resp
}

// ---------------------------------------------------------------- buttons

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Primary,
    Secondary,
    Ghost,
    Danger,
}

pub struct Btn<'a> {
    label: &'a str,
    kind: Kind,
    icon: Option<char>,
    enabled: bool,
    busy: bool,
    spoken: Option<String>,
}

impl<'a> Btn<'a> {
    pub fn new(kind: Kind, label: &'a str) -> Self {
        Self { label, kind, icon: None, enabled: true, busy: false, spoken: None }
    }
    pub fn icon(mut self, ch: char) -> Self {
        self.icon = Some(ch);
        self
    }
    pub fn enabled(mut self, on: bool) -> Self {
        self.enabled = on;
        self
    }
    /// What a screen reader says, when the label alone is ambiguous.
    pub fn spoken(mut self, name: String) -> Self {
        self.spoken = Some(name);
        self
    }
    /// Shows a spinner in place of the icon and ignores clicks.
    pub fn busy(mut self, on: bool) -> Self {
        self.busy = on;
        self
    }
}

impl egui::Widget for Btn<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        let p = pal(ui);
        let on = self.enabled && !self.busy;
        let galley = ui.painter().layout_no_wrap(self.label.into(), medium(13.5), Color32::PLACEHOLDER);
        let lead = if self.icon.is_some() || self.busy { 22.0 } else { 0.0 };
        let size = vec2(galley.size().x + lead + 28.0, 36.0);
        let (rect, r) = ui.allocate_exact_size(size, if on { Sense::click() } else { Sense::hover() });
        let name = self.spoken.as_deref().unwrap_or(self.label);
        r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, on, name));

        let hover = anim(ui, r.id, on && r.hovered());
        let (fill, fill_hot, fg, line) = match self.kind {
            Kind::Primary => (p.accent, p.accent_hover, Color32::WHITE, Color32::TRANSPARENT),
            Kind::Secondary => (p.raised, mix(p.raised, p.text, 0.08), p.text, p.border),
            Kind::Ghost => (Color32::TRANSPARENT, p.hover, p.text2, Color32::TRANSPARENT),
            Kind::Danger => {
                (p.danger_weak, mix(p.danger_weak, p.danger, 0.14), p.danger, Color32::TRANSPARENT)
            }
        };
        let fade = if self.enabled { 1.0 } else { 0.45 };
        // A hair smaller while held, so a press is felt before anything happens.
        let shape = if r.is_pointer_button_down_on() { rect.shrink2(size * 0.015) } else { rect };
        let paint = ui.painter();
        paint.rect(
            shape,
            Rounding::same(9.0),
            mix(fill, fill_hot, hover).gamma_multiply(fade),
            Stroke::new(1.0_f32, line.gamma_multiply(fade)),
        );
        let fg = fg.gamma_multiply(fade);
        let mid = shape.center().y;
        if self.busy {
            spinner_at(ui, pos2(rect.left() + 21.0, mid), 6.5, fg);
        } else if let Some(ch) = self.icon {
            paint.text(pos2(rect.left() + 21.0, mid), Align2::CENTER_CENTER, ch, icon(15.0), fg);
        }
        let at = pos2(rect.left() + 14.0 + lead, mid - galley.size().y / 2.0);
        ui.painter().galley_with_override_text_color(at, galley, fg);
        focus_ring(ui, &r, shape, 9.0);
        if on {
            r.on_hover_cursor(CursorIcon::PointingHand)
        } else {
            r
        }
    }
}

/// Square icon-only button; `tip` is both the tooltip and its spoken name.
pub fn icon_button(ui: &mut Ui, ch: char, tip: &str, color: Color32) -> Response {
    let (rect, r) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::click());
    r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, tip));
    let hover = anim(ui, r.id, r.hovered());
    let p = pal(ui);
    ui.painter().rect_filled(rect, Rounding::same(8.0), p.hover.gamma_multiply(hover));
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, ch, icon(16.0), color);
    focus_ring(ui, &r, rect, 8.0);
    r.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(tip)
}

/// Icon above a short label, for the live controls. `active` tints it.
pub fn tile(ui: &mut Ui, ch: char, label: &str, active: Option<Color32>, width: f32) -> Response {
    let p = pal(ui);
    let (rect, r) = ui.allocate_exact_size(vec2(width, 54.0), Sense::click());
    r.widget_info(|| WidgetInfo::selected(WidgetType::Button, true, active.is_some(), label));
    let hover = anim(ui, r.id, r.hovered());
    let shape = if r.is_pointer_button_down_on() { rect.shrink(1.0) } else { rect };
    ui.painter().rect_filled(shape, Rounding::same(8.0), mix(p.inset, mix(p.inset, p.text, 0.07), hover));
    let color = active.unwrap_or(mix(p.text2, p.text, hover));
    let c = shape.center();
    ui.painter().text(pos2(c.x, c.y - 9.0), Align2::CENTER_CENTER, ch, icon(17.0), color);
    ui.painter().text(pos2(c.x, c.y + 13.0), Align2::CENTER_CENTER, label, medium(11.5), color);
    focus_ring(ui, &r, shape, 8.0);
    r.on_hover_cursor(CursorIcon::PointingHand)
}

/// Sidebar entry. Collapsed, only the icon shows and the label is a tooltip.
pub fn nav(ui: &mut Ui, ch: char, label: &str, selected: bool, wide: bool, dot: bool) -> bool {
    let p = pal(ui);
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 38.0), Sense::click());
    r.widget_info(|| WidgetInfo::selected(WidgetType::SelectableLabel, true, selected, label));
    let hover = anim(ui, r.id, r.hovered() && !selected);
    let on = anim(ui, r.id.with("on"), selected);
    let fill = mix(p.hover.gamma_multiply(hover), p.accent_weak, on);
    ui.painter().rect_filled(rect, Rounding::same(9.0), fill);
    let fg = mix(mix(p.text2, p.text, hover), p.accent_text, on);
    let x = if wide { rect.left() + 21.0 } else { rect.center().x };
    ui.painter().text(pos2(x, rect.center().y), Align2::CENTER_CENTER, ch, icon(17.0), fg);
    if wide {
        let at = pos2(rect.left() + 40.0, rect.center().y);
        let fg = mix(mix(p.text2, p.text, hover), p.text, on);
        ui.painter().text(at, Align2::LEFT_CENTER, label, medium(13.5), fg);
    }
    if dot {
        let at = if wide {
            pos2(rect.right() - 16.0, rect.center().y)
        } else {
            pos2(x + 10.0, rect.center().y - 9.0)
        };
        ui.painter().circle_filled(at, 3.5, p.live);
    }
    focus_ring(ui, &r, rect, 9.0);
    let r = r.on_hover_cursor(CursorIcon::PointingHand);
    let r = if wide { r } else { r.on_hover_text(label) };
    r.clicked()
}

// ---------------------------------------------------------------- choices

/// One of a few. The thumb slides to the choice.
pub fn segmented<T: PartialEq + Copy>(ui: &mut Ui, id: &str, value: &mut T, options: &[(T, &str)]) -> bool {
    let p = pal(ui);
    let id = ui.id().with(id);
    let galleys: Vec<_> = options
        .iter()
        .map(|(_, l)| ui.painter().layout_no_wrap((*l).into(), medium(13.0), Color32::PLACEHOLDER))
        .collect();
    const PAD: f32 = 3.0;
    let widths: Vec<f32> = galleys.iter().map(|g| (g.size().x + 26.0).round()).collect();
    let (rect, _) =
        ui.allocate_exact_size(vec2(widths.iter().sum::<f32>() + PAD * 2.0, 34.0), Sense::hover());
    ui.painter().rect(rect, Rounding::same(9.0), p.inset, Stroke::new(1.0_f32, p.border));

    let (mut x, mut cells) = (rect.left() + PAD, Vec::new());
    for w in &widths {
        cells.push(Rect::from_min_size(pos2(x, rect.top() + PAD), vec2(*w, rect.height() - PAD * 2.0)));
        x += w;
    }
    if let Some(i) = options.iter().position(|(v, _)| v == value) {
        let t = ui.style().animation_time;
        let left = ui.ctx().animate_value_with_time(id.with("x"), cells[i].left() - rect.left(), t);
        let w = ui.ctx().animate_value_with_time(id.with("w"), cells[i].width(), t);
        let thumb = Rect::from_min_size(pos2(rect.left() + left, cells[i].top()), vec2(w, cells[i].height()));
        ui.painter().rect(thumb, Rounding::same(6.0), p.raised, Stroke::new(1.0_f32, p.border));
    }
    let mut changed = false;
    for (i, ((v, label), galley)) in options.iter().zip(galleys).enumerate() {
        let r = ui.interact(cells[i], id.with(i), Sense::click());
        let on = v == value;
        r.widget_info(|| WidgetInfo::selected(WidgetType::RadioButton, true, on, label));
        let fg = if on { p.text } else { mix(p.dim, p.text, anim(ui, r.id, r.hovered())) };
        ui.painter().galley_with_override_text_color(cells[i].center() - galley.size() / 2.0, galley, fg);
        focus_ring(ui, &r, cells[i], 6.0);
        if r.on_hover_cursor(CursorIcon::PointingHand).clicked() && !on {
            *value = *v;
            changed = true;
        }
    }
    changed
}

/// A labelled on/off row; the whole row is the target.
pub fn switch(ui: &mut Ui, on: &mut bool, label: &str, hint: &str) -> bool {
    let p = pal(ui);
    let width = ui.available_width();
    let wrap = (width - 60.0).max(60.0);
    let name = ui.painter().layout(label.into(), medium(13.5), p.text, wrap);
    let sub = (!hint.is_empty()).then(|| ui.painter().layout(hint.into(), regular(12.5), p.dim, wrap));
    let text_h = name.size().y + sub.as_ref().map_or(0.0, |g| g.size().y + 2.0);
    let (rect, mut r) = ui.allocate_exact_size(vec2(width, text_h.max(22.0) + 12.0), Sense::click());
    if r.clicked() {
        *on = !*on;
        r.mark_changed();
    }
    r.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, true, *on, label));

    let top = rect.center().y - text_h / 2.0;
    let below = top + name.size().y + 2.0;
    ui.painter().galley(pos2(rect.left(), top), name, p.text);
    if let Some(sub) = sub {
        ui.painter().galley(pos2(rect.left(), below), sub, p.dim);
    }
    let t = anim(ui, r.id, *on);
    let track = Rect::from_center_size(pos2(rect.right() - 20.0, rect.center().y), vec2(38.0, 22.0));
    let hot = anim(ui, r.id.with("h"), r.hovered());
    let fill = mix(mix(p.switch_off, p.dim, hot * 0.4), p.accent, t);
    ui.painter().rect_filled(track, Rounding::same(11.0), fill);
    let knob = pos2(egui::lerp(track.left() + 11.0..=track.right() - 11.0, t), track.center().y);
    ui.painter().circle_filled(knob, 8.0, Color32::WHITE);
    focus_ring(ui, &r, track, 11.0);
    r.on_hover_cursor(CursorIcon::PointingHand).changed()
}

// ---------------------------------------------------------------- surfaces

pub fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let p = pal(ui);
    egui::Frame::none()
        .fill(p.surface)
        .stroke(Stroke::new(1.0_f32, p.border))
        .rounding(Rounding::same(14.0))
        .inner_margin(Margin::same(18.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// A row as tall as a button, so labels line up with the controls beside them.
pub fn row<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let size = vec2(ui.available_width(), 36.0);
    ui.allocate_ui_with_layout(size, egui::Layout::left_to_right(egui::Align::Center), add).inner
}

pub fn line(ui: &mut Ui) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(r, 0.0, pal(ui).border);
}

/// A tinted strip for things worth noticing.
pub fn callout(ui: &mut Ui, ch: char, fg: Color32, fill: Color32, msg: &str) {
    egui::Frame::none()
        .fill(fill)
        .rounding(Rounding::same(9.0))
        .inner_margin(Margin::symmetric(12.0, 10.0))
        .show(ui, |ui| {
            ui.horizontal_top(|ui| {
                glyph(ui, ch, 15.0, fg);
                let color = pal(ui).text;
                ui.add(egui::Label::new(RichText::new(msg).font(regular(13.0)).color(color)).wrap());
                ui.set_min_width(ui.available_width());
            });
        });
}

/// Small coloured status word, e.g. "Live".
pub fn badge(ui: &mut Ui, label: &str, fg: Color32, fill: Color32) {
    egui::Frame::none()
        .fill(fill)
        .rounding(Rounding::same(6.0))
        .inner_margin(Margin::symmetric(7.0, 2.0))
        .show(ui, |ui| text(ui, label, medium(11.5), fg));
}

pub fn keycap(ui: &mut Ui, label: &str) {
    let p = pal(ui);
    egui::Frame::none()
        .fill(p.inset)
        .stroke(Stroke::new(1.0_f32, p.border))
        .rounding(Rounding::same(5.0))
        .inner_margin(Margin::symmetric(7.0, 3.0))
        .show(ui, |ui| text(ui, label, mono(11.5), p.text));
}

pub fn field(ui: &mut Ui, value: &mut String, hint: &str, label: &str, width: f32) -> Response {
    let color = pal(ui).dim;
    let r = ui.add(
        egui::TextEdit::singleline(value)
            .hint_text(RichText::new(hint).font(mono(13.0)).color(color.gamma_multiply(0.8)))
            .font(mono(13.0))
            .margin(Margin::symmetric(11.0, 9.5))
            .desired_width(width),
    );
    r.widget_info(|| WidgetInfo::labeled(WidgetType::TextEdit, true, label));
    r
}

/// Numbered instruction. Only for real sequences.
pub fn step(ui: &mut Ui, n: usize, head: &str, detail: &str) {
    ui.horizontal_top(|ui| {
        let p = pal(ui);
        let (r, _) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::hover());
        ui.painter().circle_filled(r.center(), 12.0, p.accent_weak);
        ui.painter().text(r.center(), Align2::CENTER_CENTER, n, semibold(12.5), p.accent_text);
        ui.add_space(4.0);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            ui.add_space(3.0);
            text(ui, head, medium(13.5), p.text);
            if !detail.is_empty() {
                dim(ui, detail);
            }
        });
    });
}

pub fn spinner_at(ui: &Ui, c: egui::Pos2, r: f32, color: Color32) {
    let t = ui.input(|i| i.time);
    let n = 9;
    for i in 0..n {
        let a = f64::from(i) / f64::from(n) * std::f64::consts::TAU;
        let age = (t * 1.1 - f64::from(i) / f64::from(n)).rem_euclid(1.0) as f32;
        let at = c + vec2(a.cos() as f32, a.sin() as f32) * r;
        ui.painter().circle_filled(at, r * 0.2, color.gamma_multiply(1.0 - age * 0.85));
    }
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
}

pub fn spinner(ui: &mut Ui, color: Color32) {
    let (r, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
    spinner_at(ui, r.center(), 6.5, color);
}

/// Text that opens something outside the app.
pub fn link(ui: &mut Ui, label: &str, url: &str) {
    let color = pal(ui).accent_text;
    ui.hyperlink_to(RichText::new(label).font(medium(13.0)).color(color), url).on_hover_text(url);
}

pub fn battery(level: u8, charging: bool, p: &Pal) -> (char, Color32) {
    match level {
        _ if charging => (ic::BATTERY_CHARGING, p.dim),
        0..=15 => (ic::BATTERY_LOW, p.danger),
        16..=50 => (ic::BATTERY, p.dim),
        51..=80 => (ic::BATTERY_MEDIUM, p.dim),
        _ => (ic::BATTERY_FULL, p.dim),
    }
}
