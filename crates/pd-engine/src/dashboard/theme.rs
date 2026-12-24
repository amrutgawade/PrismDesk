//! Colours, type and spacing. Two palettes, one identity: graphite surfaces, a
//! violet accent kept for the primary action and selection, cyan for "live".

use eframe::egui::{
    self, Color32, FontData, FontDefinitions, FontFamily, FontId, Rounding, Stroke, TextStyle, Theme,
};

pub struct Pal {
    pub bg: Color32,
    pub sidebar: Color32,
    pub surface: Color32,
    /// Wells and quiet fills on top of a surface.
    pub inset: Color32,
    pub raised: Color32,
    pub border: Color32,
    pub hover: Color32,
    pub text: Color32,
    pub text2: Color32,
    pub dim: Color32,
    /// Fill of the primary button; white text on it passes AA.
    pub accent: Color32,
    pub accent_hover: Color32,
    pub accent_text: Color32,
    pub accent_weak: Color32,
    pub live: Color32,
    pub live_weak: Color32,
    pub danger: Color32,
    pub danger_weak: Color32,
    pub warn: Color32,
    pub warn_weak: Color32,
    pub switch_off: Color32,
    pub shadow: Color32,
}

const fn hex(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

static DARK: Pal = Pal {
    bg: hex(0x0e1014),
    sidebar: hex(0x0a0c0f),
    surface: hex(0x171a20),
    inset: hex(0x0f1217),
    raised: hex(0x2a303b),
    border: Color32::from_rgba_premultiplied(20, 20, 20, 20),
    hover: Color32::from_rgba_premultiplied(15, 15, 15, 15),
    text: hex(0xe8ebf0),
    text2: hex(0xb0b6c1),
    dim: hex(0x8a92a0),
    accent: hex(0x7c3aed),
    accent_hover: hex(0x8b50f3),
    accent_text: hex(0xb39bfb),
    accent_weak: hex(0x241d3a),
    live: hex(0x34e0d4),
    live_weak: hex(0x12302f),
    danger: hex(0xf87171),
    danger_weak: hex(0x351c1e),
    warn: hex(0xe5b13a),
    warn_weak: hex(0x2e2616),
    switch_off: hex(0x3d444f),
    shadow: Color32::from_rgba_premultiplied(0, 0, 0, 110),
};

static LIGHT: Pal = Pal {
    bg: hex(0xf6f7f9),
    sidebar: hex(0xeef0f3),
    surface: hex(0xffffff),
    inset: hex(0xf0f1f4),
    raised: hex(0xffffff),
    border: Color32::from_rgba_premultiplied(0, 0, 0, 24),
    hover: Color32::from_rgba_premultiplied(0, 0, 0, 12),
    text: hex(0x16181d),
    text2: hex(0x434956),
    dim: hex(0x656c79),
    accent: hex(0x7c3aed),
    accent_hover: hex(0x6d28d9),
    accent_text: hex(0x6d28d9),
    accent_weak: hex(0xeee8fd),
    live: hex(0x08706d),
    live_weak: hex(0xd9f3f1),
    danger: hex(0xc81e1e),
    danger_weak: hex(0xfdecec),
    warn: hex(0x96500a),
    warn_weak: hex(0xfdf3e0),
    switch_off: hex(0xb4bac4),
    shadow: Color32::from_rgba_premultiplied(0, 0, 0, 36),
};

pub fn pal(ui: &egui::Ui) -> &'static Pal {
    of(ui.visuals().dark_mode)
}

pub fn of(dark: bool) -> &'static Pal {
    if dark {
        &DARK
    } else {
        &LIGHT
    }
}

fn named(name: &str) -> FontFamily {
    FontFamily::Name(name.into())
}
pub fn regular(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}
pub fn medium(size: f32) -> FontId {
    FontId::new(size, named("medium"))
}
pub fn semibold(size: f32) -> FontId {
    FontId::new(size, named("semibold"))
}
pub fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}
pub fn icon(size: f32) -> FontId {
    FontId::new(size, named("icons"))
}

pub fn install(ctx: &egui::Context, animate: bool) {
    let f = crate::mirror::FONTS;
    let mut fonts = FontDefinitions::empty();
    for (name, data) in [
        ("regular", f.regular),
        ("medium", f.medium),
        ("semibold", f.semibold),
        ("mono", f.mono),
        ("icons", f.icons),
    ] {
        fonts.font_data.insert(name.into(), FontData::from_static(data));
    }
    // Phone and file names can be in any script Geist doesn't cover.
    let windir = std::env::var_os("WINDIR").unwrap_or_else(|| r"C:\Windows".into());
    let segoe = std::path::Path::new(&windir).join(r"Fonts\segoeui.ttf");
    let fallback = std::fs::read(segoe).is_ok_and(|d| {
        fonts.font_data.insert("segoe".into(), FontData::from_owned(d));
        true
    });
    for (family, font) in [
        (FontFamily::Proportional, "regular"),
        (FontFamily::Monospace, "mono"),
        (named("medium"), "medium"),
        (named("semibold"), "semibold"),
        (named("icons"), "icons"),
    ] {
        let mut chain = vec![font.to_string()];
        if fallback {
            chain.push("segoe".into());
        }
        fonts.families.insert(family, chain);
    }
    ctx.set_fonts(fonts);
    ctx.set_style_of(Theme::Dark, style(true, animate));
    ctx.set_style_of(Theme::Light, style(false, animate));
}

/// Style for the few stock egui widgets we use (text fields, sliders,
/// tooltips, scrollbars), so they sit in the same family as our own.
fn style(dark: bool, animate: bool) -> egui::Style {
    let p = of(dark);
    let mut s = egui::Style {
        visuals: if dark { egui::Visuals::dark() } else { egui::Visuals::light() },
        animation_time: if animate { 0.14 } else { 0.0 },
        ..Default::default()
    };
    s.text_styles = [
        (TextStyle::Heading, semibold(20.0)),
        (TextStyle::Body, regular(13.5)),
        (TextStyle::Button, medium(13.5)),
        (TextStyle::Small, regular(12.0)),
        (TextStyle::Monospace, mono(12.5)),
    ]
    .into();
    s.spacing.item_spacing = egui::vec2(8.0, 8.0);
    s.spacing.button_padding = egui::vec2(12.0, 7.0);
    s.spacing.slider_width = 220.0;
    s.spacing.scroll = egui::style::ScrollStyle { bar_width: 8.0, ..egui::style::ScrollStyle::floating() };
    s.interaction.tooltip_delay = 0.4;
    s.interaction.selectable_labels = false;

    let v = &mut s.visuals;
    v.override_text_color = Some(p.text);
    v.panel_fill = p.bg;
    v.window_fill = p.raised;
    v.window_stroke = Stroke::new(1.0_f32, p.border);
    v.window_rounding = Rounding::same(10.0);
    v.menu_rounding = Rounding::same(8.0);
    v.popup_shadow = egui::Shadow { offset: egui::vec2(0.0, 6.0), blur: 18.0, spread: 0.0, color: p.shadow };
    v.window_shadow = v.popup_shadow;
    v.extreme_bg_color = p.inset;
    v.selection.bg_fill = p.accent.gamma_multiply(0.45);
    v.selection.stroke = Stroke::new(1.0_f32, p.accent_text);
    v.hyperlink_color = p.accent_text;
    v.slider_trailing_fill = true;
    for (w, fill, line) in [
        (&mut v.widgets.noninteractive, p.surface, p.border),
        (&mut v.widgets.inactive, p.inset, p.border),
        (&mut v.widgets.hovered, p.inset, p.dim),
        (&mut v.widgets.active, p.inset, p.accent_text),
        (&mut v.widgets.open, p.inset, p.border),
    ] {
        w.bg_fill = fill;
        w.weak_bg_fill = fill;
        w.bg_stroke = Stroke::new(1.0_f32, line);
        w.fg_stroke = Stroke::new(1.0_f32, p.text);
        w.rounding = Rounding::same(8.0);
        w.expansion = 0.0;
    }
    s
}

/// Lucide codepoints.
pub mod ic {
    pub const ALERT: char = '\u{e193}';
    pub const ARROW_LEFT: char = '\u{e048}';
    pub const BATTERY: char = '\u{e053}';
    pub const BATTERY_CHARGING: char = '\u{e054}';
    pub const BATTERY_FULL: char = '\u{e055}';
    pub const BATTERY_LOW: char = '\u{e056}';
    pub const BATTERY_MEDIUM: char = '\u{e057}';
    pub const CAMERA: char = '\u{e064}';
    pub const CHECK: char = '\u{e06c}';
    pub const CHEVRON_DOWN: char = '\u{e06d}';
    pub const CHEVRON_RIGHT: char = '\u{e06f}';
    pub const COPY: char = '\u{e09e}';
    pub const FILM: char = '\u{e0d0}';
    pub const FOLDER: char = '\u{e247}';
    pub const HELP: char = '\u{e082}';
    pub const IMAGE: char = '\u{e0f6}';
    pub const IMAGES: char = '\u{e5c4}';
    pub const INFO: char = '\u{e0f9}';
    pub const LOCK: char = '\u{e10b}';
    pub const MONITOR_OFF: char = '\u{e1dc}';
    pub const MOON: char = '\u{e11e}';
    pub const PIN: char = '\u{e259}';
    pub const PLAY: char = '\u{e13c}';
    pub const RECORD: char = '\u{e345}';
    pub const REFRESH: char = '\u{e145}';
    pub const ROTATE: char = '\u{e149}';
    pub const SETTINGS: char = '\u{e154}';
    pub const SMARTPHONE: char = '\u{e163}';
    pub const SQUARE: char = '\u{e167}';
    pub const SUN: char = '\u{e178}';
    pub const TABLET: char = '\u{e17e}';
    pub const TRASH: char = '\u{e18e}';
    pub const UNPLUG: char = '\u{e45d}';
    pub const USB: char = '\u{e356}';
    pub const VOLUME: char = '\u{e1ab}';
    pub const VOLUME_OFF: char = '\u{e1ac}';
    pub const WIFI: char = '\u{e1ae}';
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(c: Color32) -> f32 {
        let l = |v: u8| {
            let v = f32::from(v) / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * l(c.r()) + 0.7152 * l(c.g()) + 0.0722 * l(c.b())
    }

    fn contrast(a: Color32, b: Color32) -> f32 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// Every text/background pair the UI uses meets WCAG AA (4.5:1).
    #[test]
    fn text_is_readable_in_both_themes() {
        for (theme, p) in [("dark", of(true)), ("light", of(false))] {
            for (what, fg, bg) in [
                ("text", p.text, p.surface),
                ("text2 on page", p.text2, p.bg),
                ("dim on card", p.dim, p.surface),
                ("dim on page", p.dim, p.bg),
                ("dim on inset", p.dim, p.inset),
                ("dim on sidebar", p.dim, p.sidebar),
                ("button", Color32::WHITE, p.accent),
                ("button hover", Color32::WHITE, p.accent_hover),
                ("accent text", p.accent_text, p.accent_weak),
                ("live", p.live, p.live_weak),
                ("live on card", p.live, p.surface),
                ("danger", p.danger, p.danger_weak),
                ("danger on card", p.danger, p.surface),
                ("warn", p.warn, p.warn_weak),
            ] {
                let c = contrast(fg, bg);
                assert!(c >= 4.5, "{theme} {what}: {c:.2}");
            }
        }
    }
}
