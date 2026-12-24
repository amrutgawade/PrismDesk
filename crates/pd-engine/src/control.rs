//! scrcpy 3.3.1 control-socket messages (big-endian), checked against
//! `ControlMessageReader.java` at that tag.

use std::io::{self, Read};

const POINTER_MOUSE: u64 = u64::MAX; // -1
const POINTER_VIRTUAL_FINGER: u64 = u64::MAX - 2; // -3
const BUTTON_PRIMARY: u32 = 1;
/// scrcpy's own limit; longer text is split across messages.
const TEXT_MAX: usize = 300;

/// Android keycodes used by the toolbar.
pub mod key {
    pub const HOME: i32 = 3;
    pub const VOLUME_UP: i32 = 24;
    pub const VOLUME_DOWN: i32 = 25;
    pub const POWER: i32 = 26;
    pub const APP_SWITCH: i32 = 187;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Touch {
    Down = 0,
    Up = 1,
    Move = 2,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pointer {
    Mouse,
    /// The mirrored second finger of a Ctrl+drag pinch.
    SecondFinger,
}

fn msg(kind: u8, parts: &[&[u8]]) -> Vec<u8> {
    let mut b = vec![kind];
    parts.iter().for_each(|p| b.extend_from_slice(p));
    b
}

fn position((x, y): (u32, u32), (w, h): (u32, u32)) -> [u8; 12] {
    let mut b = [0; 12];
    b[..4].copy_from_slice(&x.to_be_bytes());
    b[4..8].copy_from_slice(&y.to_be_bytes());
    b[8..10].copy_from_slice(&(w as u16).to_be_bytes());
    b[10..].copy_from_slice(&(h as u16).to_be_bytes());
    b
}

/// `size` must be the size of the video the phone is sending: the server drops
/// events for any other size, which is how it survives a rotation race.
pub fn touch(t: Touch, pointer: Pointer, at: (u32, u32), size: (u32, u32)) -> Vec<u8> {
    let id = match pointer {
        Pointer::Mouse => POINTER_MOUSE,
        Pointer::SecondFinger => POINTER_VIRTUAL_FINGER,
    };
    let pressure: u16 = if t == Touch::Up { 0 } else { u16::MAX };
    let changed = if t == Touch::Move { 0 } else { BUTTON_PRIMARY };
    let held = if t == Touch::Up { 0 } else { BUTTON_PRIMARY };
    msg(
        2,
        &[
            &[t as u8],
            &id.to_be_bytes(),
            &position(at, size),
            &pressure.to_be_bytes(),
            &changed.to_be_bytes(),
            &held.to_be_bytes(),
        ],
    )
}

/// Scroll by `h`, `v` wheel notches. The wire range [-1, 1] means [-16, 16].
pub fn scroll(at: (u32, u32), size: (u32, u32), h: f32, v: f32) -> Vec<u8> {
    let fixed = |n: f32| (((n / 16.0).clamp(-1.0, 1.0) * 32768.0) as i32).min(32767) as i16;
    msg(3, &[&position(at, size), &fixed(h).to_be_bytes(), &fixed(v).to_be_bytes(), &[0; 4]])
}

pub fn keycode(down: bool, code: i32, repeat: u32, meta: u32) -> Vec<u8> {
    msg(0, &[&[u8::from(!down)], &code.to_be_bytes(), &repeat.to_be_bytes(), &meta.to_be_bytes()])
}

/// A full press of a key.
pub fn press(code: i32) -> Vec<u8> {
    [keycode(true, code, 0, 0), keycode(false, code, 0, 0)].concat()
}

/// Back, or wake the phone if its screen is off.
pub fn back() -> Vec<u8> {
    vec![4, 0, 4, 1]
}

/// Type text. Android can only synthesize key events for characters on its
/// virtual keymap, so anything beyond ASCII (accents, Hindi, emoji) is pasted.
pub fn text(s: &str) -> Vec<u8> {
    if !s.is_ascii() {
        return clipboard(s, true);
    }
    s.as_bytes().chunks(TEXT_MAX).flat_map(|c| msg(1, &[&(c.len() as u32).to_be_bytes(), c])).collect()
}

/// Set the phone's clipboard, optionally pasting into the focused field.
pub fn clipboard(s: &str, paste: bool) -> Vec<u8> {
    msg(9, &[&[0; 8], &[u8::from(paste)], &(s.len() as u32).to_be_bytes(), s.as_bytes()])
}

pub fn notifications() -> Vec<u8> {
    vec![5]
}
pub fn display_power(on: bool) -> Vec<u8> {
    vec![10, u8::from(on)]
}
pub fn rotate() -> Vec<u8> {
    vec![11]
}
/// Restart the encoder: a fresh config packet and keyframe, right away.
pub fn reset_video() -> Vec<u8> {
    vec![17]
}

/// Read one device message; Some(text) when the phone's clipboard changed.
pub fn read_device(r: &mut impl Read) -> io::Result<Option<String>> {
    fn take<const N: usize>(r: &mut impl Read) -> io::Result<[u8; N]> {
        let mut b = [0; N];
        r.read_exact(&mut b)?;
        Ok(b)
    }
    let bad = |m| io::Error::new(io::ErrorKind::InvalidData, m);
    match take::<1>(r)?[0] {
        0 => {
            let n = u32::from_be_bytes(take(r)?) as usize;
            if n > 1 << 24 {
                return Err(bad("clipboard too large"));
            }
            let mut b = vec![0; n];
            r.read_exact(&mut b)?;
            Ok(Some(String::from_utf8_lossy(&b).into_owned()))
        }
        1 => take::<8>(r).map(|_| None),
        2 => {
            let h = take::<4>(r)?;
            let n = u16::from_be_bytes([h[2], h[3]]);
            io::copy(&mut r.take(n.into()), &mut io::sink()).map(|_| None)
        }
        // Lengths differ per type, so after an unknown one we'd be out of sync.
        _ => Err(bad("unknown device message")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn touch_layout() {
        let m = touch(Touch::Down, Pointer::Mouse, (100, 200), (728, 1600));
        assert_eq!(m.len(), 32);
        assert_eq!(m[..2], [2, 0]);
        assert_eq!(m[2..10], [0xff; 8]);
        assert_eq!(m[10..22], [0, 0, 0, 100, 0, 0, 0, 200, 0x02, 0xd8, 0x06, 0x40]);
        assert_eq!(m[22..24], [0xff, 0xff]);
        let up = touch(Touch::Up, Pointer::SecondFinger, (0, 0), (1, 1));
        assert_eq!(up[2..10], (-3i64).to_be_bytes());
        assert_eq!(up[22..24], [0, 0], "no pressure once lifted");
        assert_eq!(up[28..], [0; 4], "no buttons held");
    }

    #[test]
    fn one_notch_is_one_sixteenth_of_the_range() {
        let v = |n| i16::from_be_bytes(scroll((0, 0), (1, 1), 0.0, n)[15..17].try_into().unwrap());
        assert_eq!(scroll((0, 0), (1, 1), 0.0, 1.0).len(), 21);
        assert_eq!((v(1.0), v(-1.0)), (2048, -2048));
        assert_eq!((v(99.0), v(-99.0)), (i16::MAX, i16::MIN));
    }

    #[test]
    fn long_text_is_chunked_and_unicode_is_pasted() {
        let m = text(&"a".repeat(700));
        assert_eq!(m.len(), 700 + 3 * 5);
        assert_eq!(m[..5], [1, 0, 0, 1, 44]);
        let m = text("नमस्ते 👋");
        assert_eq!((m[0], m[9]), (9, 1), "clipboard message with paste set");
    }

    #[test]
    fn keycode_layout() {
        assert_eq!(keycode(true, 29, 2, 0x3000), [0, 0, 0, 0, 0, 29, 0, 0, 0, 2, 0, 0, 0x30, 0]);
        assert_eq!(press(3).len(), 28);
    }

    #[test]
    fn reads_device_messages() {
        let mut r: &[u8] = &[1, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 1, 0, 2, 9, 9, 0, 0, 0, 0, 2, b'h', b'i'];
        assert_eq!(read_device(&mut r).unwrap(), None);
        assert_eq!(read_device(&mut r).unwrap(), None);
        assert_eq!(read_device(&mut r).unwrap().as_deref(), Some("hi"));
        assert!(read_device(&mut r).is_err(), "end of stream");
        assert!(read_device(&mut &[0u8, 0xff, 0xff, 0xff, 0xff][..]).is_err(), "absurd length");
        assert!(read_device(&mut &[77u8][..]).is_err());
    }
}
