//! Pure geometry for the mirror window: where the video sits, where the toolbar
//! buttons are, and how a click maps back to a pixel on the phone. Shared by the
//! window thread (hit-testing) and the renderer (drawing) so they always agree.

use crate::Action;

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }
}

/// Toolbar presentation.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Bar {
    /// Takes its own strip beside the video.
    Docked,
    /// Fullscreen: floats over the video while the pointer is at the edge.
    Floating,
    Hidden,
}

/// Toolbar width in DIPs.
pub const BAR_WIDTH: f32 = 48.0;
const PAD: f32 = 6.0;
const BUTTON_MAX: f32 = 38.0;
const BUTTON_MIN: f32 = 24.0;
const GAP: f32 = 13.0;

/// Toolbar contents, top to bottom; groups are separated by a hairline.
pub const GROUPS: [&[Action]; 4] = [
    &[Action::Back, Action::Home, Action::Recents],
    &[Action::VolumeUp, Action::VolumeDown, Action::Rotate, Action::ScreenPower],
    &[Action::Screenshot, Action::Record, Action::Mute],
    &[Action::Pin, Action::Fullscreen],
];

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Layout {
    pub client: (f32, f32),
    /// Physical pixels per DIP.
    pub scale: f32,
    pub bar: Bar,
}

impl Layout {
    pub fn new(client: (u32, u32), scale: f32, bar: Bar) -> Self {
        Self { client: (client.0 as f32, client.1 as f32), scale, bar }
    }

    /// The region the video may use.
    pub fn stage(&self) -> Rect {
        let bar = if self.bar == Bar::Docked { (BAR_WIDTH * self.scale).round() } else { 0.0 };
        Rect { x: 0.0, y: 0.0, w: (self.client.0 - bar).max(1.0), h: self.client.1.max(1.0) }
    }

    /// The video, centered and scaled to fit the stage.
    pub fn video(&self, (vw, vh): (u32, u32)) -> Rect {
        let stage = self.stage();
        if vw == 0 || vh == 0 {
            return stage;
        }
        let (vw, vh) = (vw as f32, vh as f32);
        let s = (stage.w / vw).min(stage.h / vh);
        // Snap to whole pixels: a half-pixel viewport blurs a 1:1 picture.
        let (w, h) = ((vw * s).round(), (vh * s).round());
        Rect { x: ((stage.w - w) / 2.0).floor(), y: ((stage.h - h) / 2.0).floor(), w, h }
    }

    /// Window client point -> video pixel. With `clamp`, points outside snap to
    /// the nearest edge (for drags that wander off); otherwise they are None.
    pub fn to_video(self, size: (u32, u32), x: f32, y: f32, clamp: bool) -> Option<(u32, u32)> {
        if size.0 == 0 || size.1 == 0 {
            return None;
        }
        let r = self.video(size);
        if !clamp && !r.contains(x, y) {
            return None;
        }
        let map = |p: f32, o: f32, len: f32, n: u32| {
            (((p - o) / len * n as f32) as i64).clamp(0, i64::from(n) - 1) as u32
        };
        Some((map(x, r.x, r.w, size.0), map(y, r.y, r.h, size.1)))
    }

    pub fn bar_rect(&self) -> Option<Rect> {
        let w = (BAR_WIDTH * self.scale).round();
        (self.bar != Bar::Hidden).then_some(Rect { x: self.client.0 - w, y: 0.0, w, h: self.client.1 })
    }

    /// Button rectangles, plus the y positions of the group separators. When the
    /// window is short, buttons compress; if they still don't fit, trailing
    /// groups are dropped rather than overlapped.
    pub fn buttons(&self) -> (Vec<(Action, Rect)>, Vec<f32>) {
        let Some(bar) = self.bar_rect() else { return (Vec::new(), Vec::new()) };
        let s = self.scale;
        let room = bar.h / s - PAD * 2.0;
        let height = |groups: usize| {
            let n: usize = GROUPS[..groups].iter().map(|g| g.len()).sum();
            (n, GAP * (groups as f32 - 1.0))
        };
        let shown = (1..=GROUPS.len()).rev().find(|g| {
            let (n, gaps) = height(*g);
            (room - gaps) / n as f32 >= BUTTON_MIN
        });
        let Some(shown) = shown else { return (Vec::new(), Vec::new()) };
        let (n, gaps) = height(shown);
        let size = ((room - gaps) / n as f32).min(BUTTON_MAX);

        let (mut out, mut lines) = (Vec::new(), Vec::new());
        // Float the cluster in the middle; docked, it hangs from the top.
        let mut y = if self.bar == Bar::Floating { (bar.h / s - size * n as f32 - gaps) / 2.0 } else { PAD };
        for (i, group) in GROUPS[..shown].iter().enumerate() {
            if i > 0 {
                lines.push((y + GAP / 2.0) * s);
                y += GAP;
            }
            for a in *group {
                out.push((*a, Rect { x: bar.x + 5.0 * s, y: y * s, w: bar.w - 10.0 * s, h: size * s }));
                y += size;
            }
        }
        (out, lines)
    }

    pub fn hit(&self, x: f32, y: f32) -> Option<Action> {
        self.buttons().0.into_iter().find(|(_, r)| r.contains(x, y)).map(|(a, _)| a)
    }
}

/// Client size for a window showing `video`, fitted inside `max` (physical
/// pixels), never upscaling past native resolution.
pub fn fit_client(video: (u32, u32), max: (u32, u32), bar: f32) -> (u32, u32) {
    let (vw, vh) = (video.0.max(1) as f32, video.1.max(1) as f32);
    let s = ((max.0 as f32 - bar) / vw).min(max.1 as f32 / vh).min(1.0);
    ((vw * s + bar).round() as u32, (vh * s).round() as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PHONE: (u32, u32) = (728, 1600);

    #[test]
    fn docked_bar_takes_room_from_the_video() {
        let l = Layout::new((448, 880), 1.0, Bar::Docked);
        assert_eq!(l.stage().w, 400.0);
        let v = l.video(PHONE);
        assert!(v.right() <= 400.0 && v.h <= 880.0);
        assert!((v.w / v.h - 728.0 / 1600.0).abs() < 0.002);
    }

    #[test]
    fn corners_map_to_the_first_and_last_pixel() {
        let l = Layout::new((728, 1600), 1.0, Bar::Hidden);
        assert_eq!(l.to_video(PHONE, 0.0, 0.0, false), Some((0, 0)));
        assert_eq!(l.to_video(PHONE, 727.9, 1599.9, false), Some((727, 1599)));
    }

    #[test]
    fn outside_points_need_clamping() {
        let l = Layout::new((1000, 1600), 1.0, Bar::Hidden);
        assert_eq!(l.to_video(PHONE, 1.0, 5.0, false), None);
        assert_eq!(l.to_video(PHONE, 1.0, 5.0, true), Some((0, 5)));
        assert_eq!(l.to_video(PHONE, 9e9, -9e9, true), Some((727, 0)));
        assert_eq!(l.to_video((0, 0), 1.0, 1.0, true), None);
    }

    #[test]
    fn buttons_never_overlap_or_leave_the_window() {
        for scale in [1.0, 1.25, 1.5, 2.0] {
            for h in (0..1400).step_by(20) {
                for bar in [Bar::Docked, Bar::Floating] {
                    let l = Layout::new((500, h), scale, bar);
                    let (b, _) = l.buttons();
                    for w in b.windows(2) {
                        assert!(w[0].1.bottom() <= w[1].1.y + 0.01, "{h}px at {scale}x");
                    }
                    if let Some((_, last)) = b.last() {
                        assert!(last.bottom() <= h as f32 + 0.5, "{h}px at {scale}x");
                    }
                }
            }
        }
    }

    #[test]
    fn every_action_fits_a_normal_window() {
        let l = Layout::new((448, 600), 1.0, Bar::Docked);
        assert_eq!(l.buttons().0.len(), GROUPS.iter().map(|g| g.len()).sum::<usize>());
        let (a, r) = l.buttons().0[3];
        assert_eq!(l.hit(r.x + 1.0, r.y + 1.0), Some(a));
        assert_eq!(l.hit(10.0, 10.0), None);
    }

    #[test]
    fn fit_respects_bounds_and_aspect() {
        assert_eq!(fit_client((728, 1600), (1700, 900), 48.0), (458, 900));
        assert_eq!(fit_client((1600, 728), (1200, 900), 48.0), (1200, 524));
        assert_eq!(fit_client((400, 300), (1700, 900), 0.0), (400, 300), "no upscaling");
    }
}
