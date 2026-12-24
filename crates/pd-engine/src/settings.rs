//! Preferences, shared by the dashboard (which edits them) and each mirror
//! process (which reads them at start). Plain `key=value` lines in
//! %APPDATA%\PrismDesk\config.txt; unknown or broken lines are ignored, so older
//! and newer versions can share a file.

use std::collections::BTreeMap;
use std::path::PathBuf;

use pd_media::Codec;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Theme {
    #[default]
    System,
    Dark,
    Light,
}

/// What we ask the phone's encoder for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Quality {
    /// Longest edge in pixels; 0 = native.
    pub max_size: u32,
    pub mbps: u32,
    pub fps: u32,
    pub codec: Codec,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Preset {
    #[default]
    Balanced,
    Crisp,
    Fast,
    Custom,
}

impl Preset {
    pub const ALL: [Preset; 4] = [Preset::Balanced, Preset::Crisp, Preset::Fast, Preset::Custom];

    pub fn label(self) -> &'static str {
        match self {
            Preset::Balanced => "Balanced",
            Preset::Crisp => "Crisp",
            Preset::Fast => "Low latency",
            Preset::Custom => "Custom",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Preset::Balanced => "Sharp and smooth. Right for almost everything.",
            Preset::Crisp => "More detail for reading and text. Uses HEVC when this PC supports it.",
            Preset::Fast => "Smaller picture at up to 90 fps, for games.",
            Preset::Custom => "Set the size, bitrate, frame rate and codec yourself.",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "balanced" => Preset::Balanced,
            "crisp" | "reading" => Preset::Crisp,
            "lowlatency" | "low" => Preset::Fast,
            "custom" => Preset::Custom,
            _ => return None,
        })
    }
}

/// Everything remembered per phone.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Device {
    pub preset: Preset,
    pub custom: Quality,
    pub audio: bool,
    pub input: bool,
    /// Keep sound playing on the phone as well (Android 13+).
    pub phone_audio: bool,
    pub stay_awake: bool,
    /// Blank the phone's panel once mirroring starts.
    pub screen_off: bool,
    pub show_touches: bool,
    pub pinned: bool,
    pub fullscreen: bool,
}

impl Default for Device {
    fn default() -> Self {
        Self {
            preset: Preset::Balanced,
            custom: Quality { max_size: 1920, mbps: 24, fps: 60, codec: Codec::H264 },
            audio: true,
            input: true,
            phone_audio: false,
            stay_awake: true,
            screen_off: false,
            show_touches: false,
            pinned: false,
            fullscreen: false,
        }
    }
}

impl Device {
    pub fn quality(&self) -> Quality {
        let q = |max_size, mbps, fps, codec| Quality { max_size, mbps, fps, codec };
        match self.preset {
            Preset::Balanced => q(1600, 20, 60, Codec::H264),
            Preset::Crisp => q(1920, 28, 60, Codec::H265),
            Preset::Fast => q(1366, 15, 90, Codec::H264),
            Preset::Custom => self.custom,
        }
    }

    fn set(&mut self, field: &str, val: &str) {
        let on = val.eq_ignore_ascii_case("true");
        let num = |min: u32, max: u32| val.parse::<u32>().ok().map(|n| n.clamp(min, max));
        match field {
            "preset" => {
                if let Some(p) = val.parse().ok().and_then(|i: usize| Preset::ALL.get(i)) {
                    self.preset = *p;
                }
            }
            "audio" => self.audio = on,
            "input" => self.input = on,
            "phone_audio" => self.phone_audio = on,
            "awake" => self.stay_awake = on,
            "screen_off" => self.screen_off = on,
            "touches" => self.show_touches = on,
            "pinned" => self.pinned = on,
            "fullscreen" => self.fullscreen = on,
            "size" => self.custom.max_size = num(0, 4320).unwrap_or(self.custom.max_size),
            "mbps" => self.custom.mbps = num(1, 100).unwrap_or(self.custom.mbps),
            "fps" => self.custom.fps = num(15, 165).unwrap_or(self.custom.fps),
            "codec" => self.custom.codec = Codec::parse(val).unwrap_or(self.custom.codec),
            _ => {}
        }
    }

    fn fields(&self) -> [(&'static str, String); 13] {
        let preset = Preset::ALL.iter().position(|p| *p == self.preset).unwrap_or(0);
        [
            ("preset", preset.to_string()),
            ("audio", self.audio.to_string()),
            ("input", self.input.to_string()),
            ("phone_audio", self.phone_audio.to_string()),
            ("awake", self.stay_awake.to_string()),
            ("screen_off", self.screen_off.to_string()),
            ("touches", self.show_touches.to_string()),
            ("pinned", self.pinned.to_string()),
            ("fullscreen", self.fullscreen.to_string()),
            ("size", self.custom.max_size.to_string()),
            ("mbps", self.custom.mbps.to_string()),
            ("fps", self.custom.fps.to_string()),
            ("codec", self.custom.codec.as_str().into()),
        ]
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Settings {
    pub theme: Theme,
    pub pictures: PathBuf,
    pub videos: PathBuf,
    /// Show the toolbar in mirror windows.
    pub toolbar: bool,
    pub devices: BTreeMap<String, Device>,
    /// Friendly names, so a mirror can title itself before asking the phone.
    pub names: BTreeMap<String, String>,
    /// Network addresses that worked before, most recent first.
    pub addresses: Vec<String>,
    /// Dashboard window size in points.
    pub window: Option<(u32, u32)>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: Theme::System,
            pictures: crate::paths::default_pictures(),
            videos: crate::paths::default_videos(),
            toolbar: true,
            devices: BTreeMap::new(),
            names: BTreeMap::new(),
            addresses: Vec::new(),
            window: None,
        }
    }
}

fn file() -> PathBuf {
    let base = std::env::var_os("APPDATA").map_or_else(std::env::temp_dir, PathBuf::from);
    base.join("PrismDesk").join("config.txt")
}

impl Settings {
    pub fn load() -> Self {
        std::fs::read_to_string(file()).map(|t| Self::parse(&t)).unwrap_or_default()
    }

    /// Best-effort and atomic: a crash can't leave a half-written file.
    pub fn save(&self) {
        let path = file();
        let tmp = path.with_extension("tmp");
        let saved = std::fs::create_dir_all(path.parent().unwrap())
            .and_then(|()| std::fs::write(&tmp, self.to_text()))
            .and_then(|()| std::fs::rename(&tmp, &path));
        if let Err(e) = saved {
            crate::log!("[settings] save: {e}");
        }
    }

    pub fn device(&self, serial: &str) -> Device {
        self.devices.get(serial).cloned().unwrap_or_default()
    }

    /// Remember a working address, newest first, at most six.
    pub fn remember_address(&mut self, addr: &str) {
        self.addresses.retain(|a| a != addr);
        self.addresses.insert(0, addr.to_string());
        self.addresses.truncate(6);
    }

    fn parse(text: &str) -> Self {
        let mut s = Settings::default();
        for line in text.lines().map(str::trim) {
            let Some((key, val)) = line.split_once('=') else { continue };
            let (key, val) = (key.trim(), val.trim());
            if line.starts_with('#') {
                continue;
            }
            match key {
                "theme" => {
                    s.theme = match val {
                        "dark" => Theme::Dark,
                        "light" => Theme::Light,
                        _ => Theme::System,
                    }
                }
                "pictures" if !val.is_empty() => s.pictures = val.into(),
                "videos" if !val.is_empty() => s.videos = val.into(),
                "toolbar" => s.toolbar = val != "false",
                "address" => s.addresses.push(val.into()),
                "window" => {
                    s.window =
                        val.split_once('x').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)));
                }
                // Per-device: <field>.<serial>. Serials may contain dots.
                _ => match key.split_once('.') {
                    Some(("name", serial)) => {
                        s.names.insert(serial.into(), val.into());
                    }
                    Some((field, serial)) if !serial.is_empty() => {
                        s.devices.entry(serial.into()).or_default().set(field, val);
                    }
                    _ => {}
                },
            }
        }
        s
    }

    fn to_text(&self) -> String {
        let theme = match self.theme {
            Theme::System => "system",
            Theme::Dark => "dark",
            Theme::Light => "light",
        };
        let mut lines = vec![
            "# PrismDesk config (managed by the app)".to_string(),
            format!("theme={theme}"),
            format!("toolbar={}", self.toolbar),
        ];
        let defaults = Settings::default();
        if self.pictures != defaults.pictures {
            lines.push(format!("pictures={}", self.pictures.display()));
        }
        if self.videos != defaults.videos {
            lines.push(format!("videos={}", self.videos.display()));
        }
        if let Some((w, h)) = self.window {
            lines.push(format!("window={w}x{h}"));
        }
        lines.extend(self.addresses.iter().map(|a| format!("address={a}")));
        let ok = |serial: &str| !serial.is_empty() && !serial.contains(['=', '\n', '\r']);
        for (serial, name) in self.names.iter().filter(|(s, _)| ok(s)) {
            lines.push(format!("name.{serial}={}", name.replace(['\n', '\r'], " ")));
        }
        for (serial, d) in self.devices.iter().filter(|(s, _)| ok(s)) {
            lines.extend(d.fields().map(|(k, v)| format!("{k}.{serial}={v}")));
        }
        lines.join("\n") + "\n"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_v0_1_file() {
        let s = Settings::parse(
            "# PrismDesk config (managed by the app)\ntheme=light\n\
             preset.NVJ7=2\naudio.NVJ7=false\ninput.NVJ7=true\n",
        );
        assert_eq!(s.theme, Theme::Light);
        let d = s.device("NVJ7");
        assert_eq!((d.preset, d.audio, d.input), (Preset::Fast, false, true));
        assert!(d.stay_awake, "new options take their defaults");
    }

    #[test]
    fn round_trips() {
        let mut s =
            Settings { theme: Theme::Dark, toolbar: false, window: Some((900, 640)), ..Default::default() };
        s.videos = r"D:\Clips=1".into();
        s.names.insert("192.168.1.42:5555".into(), "Pixel 9 Pro".into());
        let d = s.devices.entry("192.168.1.42:5555".into()).or_default();
        d.preset = Preset::Custom;
        d.custom = Quality { max_size: 0, mbps: 50, fps: 120, codec: Codec::H265 };
        d.screen_off = true;
        s.remember_address("192.168.1.42:5555");
        assert_eq!(Settings::parse(&s.to_text()), s);
    }

    #[test]
    fn garbage_is_ignored_and_numbers_are_clamped() {
        let s = Settings::parse("???\n=\npreset.=1\npreset.A=99\nmbps.A=9999\nfps.A=abc\nwindow=1x\n");
        let d = s.device("A");
        assert_eq!((d.preset, d.custom.mbps, d.custom.fps), (Preset::Balanced, 100, 60));
        assert_eq!((s.devices.len(), s.window), (1, None));
    }

    #[test]
    fn addresses_are_recent_first_and_unique() {
        let mut s = Settings::default();
        for i in 0..8 {
            s.remember_address(&format!("10.0.0.{i}:5555"));
        }
        s.remember_address("10.0.0.5:5555");
        assert_eq!(s.addresses.len(), 6);
        assert_eq!(s.addresses[0], "10.0.0.5:5555");
        assert_eq!(s.addresses.iter().filter(|a| *a == "10.0.0.5:5555").count(), 1);
    }
}
