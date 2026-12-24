//! Annex-B splitting plus just enough SPS parsing to know a stream's real
//! (cropped) size and to build `avcC` / `hvcC` decoder records.

use crate::bits::Bits;
use crate::Codec;

/// Iterate the NAL bodies (start codes stripped) of an Annex-B buffer.
pub fn nals(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut next = find_start(data, 0);
    std::iter::from_fn(move || loop {
        let (_, body) = next?;
        next = find_start(data, body);
        let end = next.map_or(data.len(), |(code, _)| code);
        // Zero bytes before the next start code are padding, not payload.
        let mut nal = &data[body..end];
        while let [rest @ .., 0] = nal {
            nal = rest;
        }
        if !nal.is_empty() {
            return Some(nal);
        }
    })
}

/// (offset of the start code, offset just after it).
fn find_start(data: &[u8], from: usize) -> Option<(usize, usize)> {
    data.get(from..)?.windows(3).position(|w| w == [0, 0, 1]).map(|i| (from + i, from + i + 3))
}

/// Annex-B -> 4-byte length-prefixed, the form MP4 samples use.
pub fn to_length_prefixed(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 16);
    for nal in nals(data) {
        out.extend_from_slice(&(nal.len() as u32).to_be_bytes());
        out.extend_from_slice(nal);
    }
    out
}

/// Everything a container needs to describe the video stream.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct VideoConfig {
    pub codec: Codec,
    /// Display size, after the SPS conformance crop.
    pub width: u32,
    pub height: u32,
    /// Contents of the `avcC` / `hvcC` box.
    pub record: Vec<u8>,
}

impl VideoConfig {
    /// Parse a codec-config packet (VPS/SPS/PPS in Annex-B form).
    pub fn parse(codec: Codec, config: &[u8]) -> Option<Self> {
        match codec {
            Codec::H264 => parse_h264(config),
            Codec::H265 => parse_h265(config),
        }
    }
}

fn parse_h264(config: &[u8]) -> Option<VideoConfig> {
    let sps = nals(config).find(|n| n[0] & 0x1f == 7)?;
    let pps = nals(config).find(|n| n[0] & 0x1f == 8)?;
    if sps.len() < 4 {
        return None;
    }
    let (width, height) = h264_size(sps)?;
    let mut record = vec![1, sps[1], sps[2], sps[3], 0xff, 0xe1];
    record.extend_from_slice(&(sps.len() as u16).to_be_bytes());
    record.extend_from_slice(sps);
    record.push(1);
    record.extend_from_slice(&(pps.len() as u16).to_be_bytes());
    record.extend_from_slice(pps);
    Some(VideoConfig { codec: Codec::H264, width, height, record })
}

fn h264_size(sps: &[u8]) -> Option<(u32, u32)> {
    let mut b = Bits::from_nal(&sps[1..]);
    let profile = b.u(8)?;
    b.skip(16); // constraint flags + level
    b.ue()?; // sps id
    let mut chroma = 1;
    let mut separate_planes = false;
    if matches!(profile, 100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135) {
        chroma = b.ue()?;
        if chroma == 3 {
            separate_planes = b.bit()? == 1;
        }
        b.ue()?; // luma depth
        b.ue()?; // chroma depth
        b.skip(1); // transform bypass
        if b.bit()? == 1 {
            for i in 0..if chroma == 3 { 12 } else { 8 } {
                if b.bit()? == 1 {
                    skip_scaling_list(&mut b, if i < 6 { 16 } else { 64 })?;
                }
            }
        }
    }
    b.ue()?; // log2_max_frame_num
    match b.ue()? {
        0 => {
            b.ue()?;
        }
        1 => {
            b.skip(1);
            b.se()?;
            b.se()?;
            for _ in 0..b.ue()?.min(255) {
                b.se()?;
            }
        }
        _ => {}
    }
    b.ue()?; // max_num_ref_frames
    b.skip(1); // gaps allowed
    let mbs_w = b.ue()?.checked_add(1)?;
    let map_h = b.ue()?.checked_add(1)?;
    let frame_mbs_only = b.bit()?;
    if frame_mbs_only == 0 {
        b.skip(1);
    }
    b.skip(1); // direct_8x8
    let (w, h) = (mbs_w.checked_mul(16)?, map_h.checked_mul(16 * (2 - frame_mbs_only))?);
    if b.bit()? == 0 {
        return Some((w, h));
    }
    let (l, r, t, bo) = (b.ue()?, b.ue()?, b.ue()?, b.ue()?);
    let array_type = if separate_planes { 0 } else { chroma };
    let (sub_w, sub_h) = subsampling(array_type);
    let unit_h = sub_h * (2 - frame_mbs_only);
    crop(w, h, l, r, t, bo, sub_w, unit_h)
}

fn skip_scaling_list(b: &mut Bits, size: u32) -> Option<()> {
    let (mut last, mut next) = (8i32, 8i32);
    for _ in 0..size {
        if next != 0 {
            next = (last + b.se()?).rem_euclid(256);
        }
        last = if next == 0 { last } else { next };
    }
    Some(())
}

fn subsampling(chroma_format_idc: u32) -> (u32, u32) {
    match chroma_format_idc {
        1 => (2, 2),
        2 => (2, 1),
        _ => (1, 1),
    }
}

#[allow(clippy::too_many_arguments)]
fn crop(w: u32, h: u32, l: u32, r: u32, t: u32, b: u32, ux: u32, uy: u32) -> Option<(u32, u32)> {
    let cw = w.checked_sub(l.checked_add(r)?.checked_mul(ux)?)?;
    let ch = h.checked_sub(t.checked_add(b)?.checked_mul(uy)?)?;
    (cw > 0 && ch > 0).then_some((cw, ch))
}

fn parse_h265(config: &[u8]) -> Option<VideoConfig> {
    let of = |t: u8| nals(config).find(move |n| n.len() > 2 && (n[0] >> 1) & 0x3f == t);
    let (vps, sps, pps) = (of(32)?, of(33)?, of(34)?);

    let mut b = Bits::from_nal(&sps[2..]);
    b.skip(4); // vps id
    let sub_layers_minus1 = b.u(3)?;
    let nested = b.bit()?;
    // general_profile_tier_level: 12 bytes copied verbatim into hvcC.
    let mut ptl = [0u8; 12];
    for p in &mut ptl {
        *p = b.u(8)? as u8;
    }
    let flags: Vec<(u32, u32)> =
        (0..sub_layers_minus1).map(|_| Some((b.bit()?, b.bit()?))).collect::<Option<_>>()?;
    if sub_layers_minus1 > 0 {
        b.skip(2 * (8 - sub_layers_minus1 as usize));
    }
    for (profile, level) in flags {
        b.skip(profile as usize * 88 + level as usize * 8);
    }
    b.ue()?; // sps id
    let chroma = b.ue()?;
    if chroma == 3 {
        b.skip(1);
    }
    let (w, h) = (b.ue()?, b.ue()?);
    let (width, height) = if b.bit()? == 1 {
        let (l, r, t, bo) = (b.ue()?, b.ue()?, b.ue()?, b.ue()?);
        let (ux, uy) = subsampling(chroma);
        crop(w, h, l, r, t, bo, ux, uy)?
    } else {
        (w, h)
    };
    let (luma_depth, chroma_depth) = (b.ue()?, b.ue()?);

    let mut record = vec![1];
    record.extend_from_slice(&ptl);
    record.extend_from_slice(&[0xf0, 0x00]); // min_spatial_segmentation: unknown
    record.push(0xfc); // parallelismType: unknown
    record.push(0xfc | (chroma as u8 & 3));
    record.push(0xf8 | (luma_depth as u8 & 7));
    record.push(0xf8 | (chroma_depth as u8 & 7));
    record.extend_from_slice(&[0, 0]); // avgFrameRate: unspecified
    record.push(((sub_layers_minus1 as u8 + 1) << 3) | ((nested as u8) << 2) | 3);
    record.push(3);
    for (kind, nal) in [(32u8, vps), (33, sps), (34, pps)] {
        record.push(0x80 | kind);
        record.extend_from_slice(&1u16.to_be_bytes());
        record.extend_from_slice(&(nal.len() as u16).to_be_bytes());
        record.extend_from_slice(nal);
    }
    Some(VideoConfig { codec: Codec::H265, width, height, record })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Real x264 High-profile parameter sets for a 728x1600 clip: 728 is not a
    // multiple of 16, so the coded size is 736 and only the crop reveals 728.
    const CONFIG_728X1600: &[u8] = include_bytes!("../testdata/h264-728x1600.config");
    const CONFIG_HEVC: &[u8] = include_bytes!("../testdata/h265-1080x1924.config");

    #[test]
    fn splits_three_and_four_byte_start_codes() {
        let data = [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 9];
        let got: Vec<&[u8]> = nals(&data).collect();
        assert_eq!(got, [&[0x67u8, 1, 2][..], &[0x68, 3], &[0x65, 9]]);
    }

    #[test]
    fn empty_and_garbage_yield_nothing() {
        assert_eq!(nals(&[]).count(), 0);
        assert_eq!(nals(&[1, 2, 3, 4]).count(), 0);
        assert_eq!(nals(&[0, 0, 1]).count(), 0);
        assert_eq!(nals(&[0, 0, 1, 0, 0, 1]).count(), 0);
    }

    #[test]
    fn length_prefixes() {
        assert_eq!(to_length_prefixed(&[0, 0, 1, 0x65, 7]), [0, 0, 0, 2, 0x65, 7]);
    }

    #[test]
    fn h264_reports_cropped_size() {
        let c = VideoConfig::parse(Codec::H264, CONFIG_728X1600).unwrap();
        assert_eq!((c.width, c.height), (728, 1600));
        assert_eq!(c.record[0], 1);
        assert_eq!(c.record[4], 0xff, "4-byte NAL lengths");
    }

    #[test]
    fn h265_reports_cropped_size() {
        let c = VideoConfig::parse(Codec::H265, CONFIG_HEVC).unwrap();
        assert_eq!((c.width, c.height), (1080, 1924));
        assert_eq!(c.record[22], 3, "VPS + SPS + PPS arrays");
    }

    #[test]
    fn truncated_config_is_rejected_not_panicking() {
        for (codec, full) in [(Codec::H264, CONFIG_728X1600), (Codec::H265, CONFIG_HEVC)] {
            for n in 0..full.len() {
                let _ = VideoConfig::parse(codec, &full[..n]);
            }
            assert!(VideoConfig::parse(codec, &[]).is_none());
        }
    }

    #[test]
    fn wrong_codec_is_rejected() {
        assert!(VideoConfig::parse(Codec::H265, CONFIG_728X1600).is_none());
    }
}
