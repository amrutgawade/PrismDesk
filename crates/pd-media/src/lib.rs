//! PrismDesk media layer: bitstream parsing and MP4 muxing.
//!
//! Pure Rust, no dependencies and no unsafe, so everything here is testable
//! without a GPU, a phone or Windows.

#![forbid(unsafe_code)]

mod bits;
pub mod mp4;
pub mod nal;

/// The video codecs a device can stream to us.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Codec {
    H264,
    H265,
}

impl Codec {
    /// The name scrcpy uses on its command line.
    pub fn as_str(self) -> &'static str {
        match self {
            Codec::H264 => "h264",
            Codec::H265 => "h265",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "h264" | "avc" => Some(Codec::H264),
            "h265" | "hevc" => Some(Codec::H265),
            _ => None,
        }
    }

    /// Human-readable name for the UI.
    pub fn label(self) -> &'static str {
        match self {
            Codec::H264 => "H.264",
            Codec::H265 => "HEVC",
        }
    }
}
