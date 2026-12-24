//! Decode a raw Annex-B file on the GPU and report what came out. Handy for
//! checking whether a machine can hardware-decode a stream at all.
//!
//!     cargo run -p pd-decode --example decode_file -- clip.h264

use pd_decode::Decoder;
use pd_media::Codec;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args().nth(1).ok_or("usage: decode_file <clip.h264|clip.h265>")?;
    let codec = if path.ends_with("265") || path.ends_with("hevc") { Codec::H265 } else { Codec::H264 };
    let data = std::fs::read(&path)?;
    let (device, _, _, adapter) = pd_render::create_device()?;

    let mut dec = Decoder::new(&device, codec)?;
    let (mut frames, mut out, mut first) = (0, Vec::new(), None);
    let started = std::time::Instant::now();
    let nals: Vec<_> = pd_media::nal::nals(&data).collect();
    for (i, nal) in nals.iter().enumerate() {
        let unit = [&[0, 0, 0, 1], *nal].concat();
        dec.decode(&unit, i as i64 * 166_667, &mut out)?;
        first = first.or(out.first().map(|f| f.crop));
        frames += out.drain(..).count();
    }
    dec.finish(&mut out)?;
    first = first.or(out.first().map(|f| f.crop));
    frames += out.len();

    let crop = first.ok_or("no frames decoded")?;
    println!(
        "{} on {adapter}: {frames} frames of {}x{} in {:.0?}",
        codec.label(),
        crop.width,
        crop.height,
        started.elapsed()
    );
    Ok(())
}
