//! Mux a raw one-slice-per-frame Annex-B clip into MP4, to check the muxer
//! against real players:  mux <in.h264|in.h265> <out.mp4> [fps] [--crash]
//! `--crash` stops without finalizing, leaving the fragmented file on disk.

use pd_media::{mp4::Muxer, nal, nal::VideoConfig, Codec};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (input, output) = (&args[0], &args[1]);
    let fps: u64 = args.get(2).and_then(|f| f.parse().ok()).unwrap_or(60);
    let codec = Codec::parse(input.rsplit('.').next().unwrap()).expect("extension names the codec");
    let data = std::fs::read(input).unwrap();

    let mut config = Vec::new();
    let mut frames: Vec<(Vec<u8>, bool)> = Vec::new();
    for n in nal::nals(&data) {
        let (kind, is_config, is_slice, key) = match codec {
            Codec::H264 => {
                (n[0] & 0x1f, matches!(n[0] & 0x1f, 7 | 8), matches!(n[0] & 0x1f, 1..=5), n[0] & 0x1f == 5)
            }
            Codec::H265 => {
                let t = (n[0] >> 1) & 0x3f;
                (t, matches!(t, 32..=34), t < 32, (16..24).contains(&t))
            }
        };
        let _ = kind;
        let annexb = [&[0, 0, 0, 1], n].concat();
        if is_config && frames.is_empty() {
            config.extend(annexb);
        } else if is_slice {
            frames.push((annexb, key));
        }
    }
    let config = VideoConfig::parse(codec, &config).expect("parameter sets");
    println!("{}x{} {} frames", config.width, config.height, frames.len());
    let mut m = Muxer::new(std::fs::File::create(output).unwrap(), config, false).unwrap();
    let total = frames.len() as u64;
    for (i, (f, key)) in (0u64..).zip(frames) {
        m.video(&f, i * 1_000_000 / fps, key).unwrap();
    }
    if !args.iter().any(|a| a == "--crash") {
        m.finish(total * 1_000_000 / fps).unwrap();
    }
}
