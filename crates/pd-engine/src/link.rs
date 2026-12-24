//! The line protocol between the dashboard and each mirror process, over a
//! localhost socket the dashboard opens. Commands go down, reports come up.
//! (A GUI child's stdin proved unreliable for this on Windows.)

use pd_render::{Action, Tone};

/// Dashboard -> mirror.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Command {
    Do(Action),
    Stop,
}

const COMMANDS: [(&str, Command); 8] = [
    ("snapshot", Command::Do(Action::Screenshot)),
    ("record", Command::Do(Action::Record)),
    ("mute", Command::Do(Action::Mute)),
    ("paste", Command::Do(Action::Paste)),
    ("rotate", Command::Do(Action::Rotate)),
    ("screen", Command::Do(Action::ScreenPower)),
    ("pin", Command::Do(Action::Pin)),
    ("stop", Command::Stop),
];

impl Command {
    pub fn parse(line: &str) -> Option<Self> {
        COMMANDS.iter().find(|(name, _)| *name == line.trim()).map(|(_, c)| *c)
    }
    pub fn encode(self) -> String {
        let name = COMMANDS.iter().find(|(_, c)| *c == self).map_or("", |(n, _)| n);
        format!("{name}\n")
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Rec {
    #[default]
    Off,
    /// Asked for; waiting for a keyframe.
    Pending,
    On,
}

/// Mirror -> dashboard.
#[derive(Clone, PartialEq, Debug)]
pub enum Report {
    /// Connecting, or waiting for the phone to come back; says why.
    Waiting(String),
    Live,
    Stats {
        fps: u32,
        kbps: u32,
        ms: f32,
        size: (u32, u32),
    },
    Rec(Rec),
    Muted(bool),
    ScreenOff(bool),
    /// A capture landed on disk.
    Saved(String),
    Note(Tone, String),
}

impl Report {
    pub fn encode(&self) -> String {
        let line = match self {
            Report::Waiting(why) => format!("waiting {why}"),
            Report::Live => "live".into(),
            Report::Stats { fps, kbps, ms, size } => {
                format!("stats {fps} {kbps} {ms:.1} {} {}", size.0, size.1)
            }
            Report::Rec(r) => format!("rec {}", *r as u8),
            Report::Muted(on) => format!("muted {}", u8::from(*on)),
            Report::ScreenOff(on) => format!("screenoff {}", u8::from(*on)),
            Report::Saved(path) => format!("saved {path}"),
            Report::Note(tone, text) => format!("note {} {text}", *tone as u8),
        };
        line.replace(['\n', '\r'], " ") + "\n"
    }

    pub fn parse(line: &str) -> Option<Self> {
        let line = line.trim_end_matches(['\n', '\r']);
        let (kind, rest) = line.split_once(' ').unwrap_or((line, ""));
        Some(match kind {
            "waiting" => Report::Waiting(rest.into()),
            "live" => Report::Live,
            "stats" => {
                let mut w = rest.split(' ');
                Report::Stats {
                    fps: w.next()?.parse().ok()?,
                    kbps: w.next()?.parse().ok()?,
                    ms: w.next()?.parse().ok()?,
                    size: (w.next()?.parse().ok()?, w.next()?.parse().ok()?),
                }
            }
            "rec" => Report::Rec(match rest {
                "2" => Rec::On,
                "1" => Rec::Pending,
                _ => Rec::Off,
            }),
            "muted" => Report::Muted(rest == "1"),
            "screenoff" => Report::ScreenOff(rest == "1"),
            "saved" => Report::Saved(rest.into()),
            "note" => {
                let (tone, text) = rest.split_once(' ')?;
                let tone = match tone {
                    "0" => Tone::Good,
                    "1" => Tone::Info,
                    _ => Tone::Warn,
                };
                Report::Note(tone, text.into())
            }
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_round_trip() {
        for (_, c) in COMMANDS {
            assert_eq!(Command::parse(&c.encode()), Some(c));
        }
        assert_eq!(Command::parse("format c:"), None);
    }

    #[test]
    fn reports_round_trip() {
        for r in [
            Report::Waiting("The phone is disconnected.".into()),
            Report::Live,
            Report::Stats { fps: 60, kbps: 18_250, ms: 4.5, size: (728, 1600) },
            Report::Rec(Rec::On),
            Report::Rec(Rec::Pending),
            Report::Rec(Rec::Off),
            Report::Muted(true),
            Report::ScreenOff(false),
            Report::Saved(r"C:\Users\Zoë\Videos\a b.mp4".into()),
            Report::Note(Tone::Warn, "Two words".into()),
        ] {
            assert_eq!(Report::parse(&r.encode()), Some(r));
        }
        assert_eq!(Report::parse("stats 1 2"), None);
        assert_eq!(Report::parse(""), None);
    }

    #[test]
    fn a_report_is_always_one_line() {
        assert_eq!(Report::Waiting("a\nb".into()).encode(), "waiting a b\n");
    }
}
