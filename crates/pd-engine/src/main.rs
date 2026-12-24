//! PrismDesk: low-latency Android mirroring for Windows.
//!
//! One executable, two roles. With no arguments it is the dashboard: devices,
//! settings, captures. `--mirror --serial X` is one phone's window, in a process
//! of its own so a fault in one can't touch the others.

// Release builds are GUI apps; debug builds keep a console for logs.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod aac;
mod adb;
mod control;
mod dashboard;
mod link;
mod log;
mod mirror;
mod paths;
mod recorder;
mod settings;
mod transport;

use pd_media::Codec;
use settings::{Preset, Quality, Settings};

const USAGE: &str = "\
PrismDesk                     open the dashboard
PrismDesk --mirror [options]  mirror one phone

  --serial <id>     which phone (default: the only one connected)
  --preset <name>   balanced | crisp | lowlatency
  --max-size <px>   longest edge, 0 = native
  --bitrate <Mbps>  1-100
  --fps <n>         15-165
  --codec <name>    h264 | h265
  --no-audio        don't stream sound
  --no-control      view only";

fn main() {
    #[cfg(not(debug_assertions))]
    silence_stdio();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mirroring = args.iter().any(|a| a == "--mirror");
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{USAGE}");
        return;
    }
    log::init(if mirroring { "mirror" } else { "dashboard" });
    let result = if mirroring {
        launch(&args).and_then(|l| mirror::run(l).map_err(|e| e.to_string()))
    } else {
        dashboard::run().map_err(|e| e.to_string())
    };
    if let Err(e) = result {
        log!("[fatal] {e}");
        mirror::show_error(&format!("PrismDesk ran into a problem and has to close.\n\n{e}"));
        std::process::exit(1);
    }
}

/// Saved settings for the phone, with any command-line overrides on top.
fn launch(args: &[String]) -> Result<mirror::Launch, String> {
    let flag = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1));
    let has = |name: &str| args.iter().any(|a| a == name);
    let number = |name: &str| flag(name).and_then(|v| v.parse::<u32>().ok());

    let settings = Settings::load();
    let serial = match flag("--serial") {
        Some(s) => s.clone(),
        None => only_device()?,
    };
    let mut device = settings.device(&serial);
    if let Some(p) = flag("--preset") {
        device.preset = Preset::parse(p).ok_or_else(|| format!("Unknown preset \u{201c}{p}\u{201d}."))?;
    }
    let q = device.quality();
    let custom = Quality {
        max_size: number("--max-size").unwrap_or(q.max_size),
        mbps: number("--bitrate").map_or(q.mbps, |n| n.clamp(1, 100)),
        fps: number("--fps").map_or(q.fps, |n| n.clamp(15, 165)),
        codec: flag("--codec").and_then(|c| Codec::parse(c)).unwrap_or(q.codec),
    };
    if custom != q {
        (device.preset, device.custom) = (Preset::Custom, custom);
    }
    device.audio &= !has("--no-audio");
    device.input &= !has("--no-control");
    let name = settings.names.get(&serial).cloned().unwrap_or_else(|| {
        let model = connected().into_iter().find(|d| d.serial == serial).and_then(|d| d.model);
        adb::info(&serial, model.as_deref()).map_or_else(|_| "Phone".into(), |i| i.name)
    });
    let port = flag("--ctrl-port").and_then(|p| p.parse().ok());
    Ok(mirror::Launch { serial, name, device, settings, port })
}

fn connected() -> Vec<adb::Listed> {
    let limit = std::time::Duration::from_secs(10);
    adb::run(None, &["devices", "-l"], limit).map(|t| adb::parse_devices(&t)).unwrap_or_default()
}

fn only_device() -> Result<String, String> {
    match connected().as_slice() {
        [one] => Ok(one.serial.clone()),
        [] => Err("No phone is connected.".into()),
        _ => Err("Several phones are connected. Choose one with --serial.".into()),
    }
}

/// A GUI process has no stdout, and `println!` panics when a write fails. Send
/// both streams to NUL so a stray print anywhere is harmless.
#[cfg(not(debug_assertions))]
fn silence_stdio() {
    use std::os::windows::io::IntoRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::Console::{SetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE};
    if let Ok(f) = std::fs::OpenOptions::new().write(true).open("NUL") {
        let h = HANDLE(f.into_raw_handle());
        unsafe {
            let _ = SetStdHandle(STD_OUTPUT_HANDLE, h);
            let _ = SetStdHandle(STD_ERROR_HANDLE, h);
        }
    }
}
