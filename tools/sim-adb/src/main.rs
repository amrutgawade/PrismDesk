//! A drop-in fake `adb.exe` that also plays the part of the phone.
//!
//! Point PrismDesk at it with `PRISMDESK_ADB=<path to sim-adb.exe>` and it will
//! list simulated devices and stream a looping H.264 clip, a test tone and a
//! working control socket — the full pipeline with no hardware. See
//! `tools/sim.ps1`, which generates the clips and wires everything up.
//!
//! State lives in `PRISMDESK_SIM_DIR` (default `%TEMP%\prismdesk-sim`):
//!   devices.txt          body of `adb devices -l`; edit it live to plug/unplug
//!   portrait.h264        clip for the natural orientation
//!   landscape.h264       clip used after a rotate request
//!   control-<serial>.log every control message the client sent, decoded
//!   adb.log              every command line received

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const DEFAULT_DEVICES: &str = "\
SIM0PIXEL9PRO          device product:caiman model:Pixel_9_Pro device:caiman transport_id:1
SIM1GALAXYTAB          device product:gts9 model:SM_X710 device:gts9 transport_id:2
SIM2LOCKED             unauthorized transport_id:3
";

fn dir() -> PathBuf {
    std::env::var_os("PRISMDESK_SIM_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("prismdesk-sim"))
}

fn devices() -> String {
    fs::read_to_string(dir().join("devices.txt")).unwrap_or_else(|_| DEFAULT_DEVICES.into())
}

fn append(name: &str, line: &str) {
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(dir().join(name)) {
        let _ = writeln!(f, "{line}");
    }
}

fn main() {
    let _ = fs::create_dir_all(dir());
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    append("adb.log", &args.join(" "));
    let mut serial = String::from("SIM0PIXEL9PRO");
    if args.first().map(String::as_str) == Some("-s") && args.len() >= 2 {
        serial = args[1].clone();
        args.drain(..2);
    }
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    let state = devices()
        .lines()
        .find(|l| l.split_whitespace().next() == Some(&serial))
        .and_then(|l| l.split_whitespace().nth(1).map(str::to_owned));

    match a.as_slice() {
        ["devices", ..] => print!("List of devices attached\n{}\n", devices()),
        ["track-devices", ..] => track(),
        ["get-state"] => match state.as_deref() {
            Some(s) => println!("{s}"),
            None => fail(&format!("error: device '{serial}' not found")),
        },
        ["push", src, dst] => {
            std::thread::sleep(Duration::from_millis(120));
            println!("{src} -> {dst}: 1 file pushed, 0 skipped.");
        }
        ["install", ..] => {
            std::thread::sleep(Duration::from_millis(900));
            println!("Performing Streamed Install\nSuccess");
        }
        ["reverse", "--remove", _] => {}
        ["reverse", sock, tcp] => {
            let _ = fs::write(dir().join(port_file(sock)), tcp.trim_start_matches("tcp:"));
        }
        ["tcpip", port] => println!("restarting in TCP mode port: {port}"),
        ["connect", target] => {
            let mut d = devices();
            if !d.contains(target) {
                d.push_str(&format!(
                    "{target}      device product:caiman model:Pixel_9_Pro device:caiman transport_id:9\n"
                ));
                let _ = fs::write(dir().join("devices.txt"), d);
            }
            println!("connected to {target}");
        }
        ["disconnect", target] => {
            let d: String =
                devices().lines().filter(|l| !l.starts_with(target)).map(|l| format!("{l}\n")).collect();
            let _ = fs::write(dir().join("devices.txt"), d);
            println!("disconnected {target}");
        }
        ["pair", target, code] => {
            if code.len() >= 6 && *code != "000000" {
                println!("Successfully paired to {target} [guid=adb-SIM0PIXEL9PRO-abc123]");
            } else {
                fail("Failed: Wrong password or connection was dropped.");
            }
        }
        ["mdns", "services"] => {
            println!("List of discovered mdns services");
            print!("{}", fs::read_to_string(dir().join("mdns.txt")).unwrap_or_default());
        }
        ["shell", rest @ ..] => shell(&serial, &rest.join(" ")),
        other => fail(&format!("sim-adb: unhandled {other:?}")),
    }
}

fn fail(msg: &str) -> ! {
    eprintln!("{msg}");
    std::process::exit(1)
}

fn port_file(sock: &str) -> String {
    format!("port-{}", sock.rsplit('_').next().unwrap_or("x"))
}

/// `adb track-devices -l`: a 4-hex-digit length then the list, on every change.
fn track() {
    let mut last = None;
    loop {
        let d = devices();
        if last.as_ref() != Some(&d) {
            let mut out = std::io::stdout();
            if write!(out, "{:04x}{d}", d.len()).and_then(|_| out.flush()).is_err() {
                return;
            }
            last = Some(d);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn shell(serial: &str, cmd: &str) {
    if let Some(i) = cmd.find("scid=") {
        let scid: String = cmd[i + 5..].chars().take_while(|c| !c.is_whitespace()).collect();
        return server(serial, &scid, cmd);
    }
    let tablet = serial.contains("TAB");
    if cmd.contains("getprop") {
        // One line per property, in the order asked for.
        for prop in cmd.split("getprop ").skip(1) {
            let prop = prop.split([';', ' ']).next().unwrap_or("").trim();
            println!(
                "{}",
                match (prop, tablet) {
                    ("ro.product.marketname", false) => "Pixel 9 Pro",
                    ("ro.product.marketname", true) => "Galaxy Tab S9",
                    ("ro.product.manufacturer", false) => "Google",
                    ("ro.product.manufacturer", true) => "samsung",
                    ("ro.build.characteristics", true) => "tablet",
                    ("ro.build.characteristics", false) => "nosdcard",
                    ("ro.build.version.release", false) => "16",
                    ("ro.build.version.release", true) => "15",
                    ("ro.build.version.sdk", false) => "36",
                    ("ro.build.version.sdk", true) => "35",
                    ("ro.serialno", false) => "SIM0PIXEL9PRO",
                    ("ro.serialno", true) => "SIM1GALAXYTAB",
                    _ => "",
                }
            );
        }
    }
    if cmd.contains("dumpsys battery") {
        println!("  AC powered: false\n  USB powered: true");
        println!("  level: {}\n  scale: 100", if tablet { 41 } else { 87 });
    }
    if cmd.contains("wm size") {
        println!("Physical size: {}", if tablet { "1600x2560" } else { "1280x2856" });
    }
    if cmd.contains("ip route") || cmd.contains("ip -f inet") {
        println!("192.168.1.0/24 dev wlan0 proto kernel scope link src 192.168.1.42");
    }
}

// ---------------------------------------------------------------- the "phone"

struct Clip {
    config: Vec<u8>,
    frames: Vec<(Vec<u8>, bool)>,
}

/// Split an Annex-B clip encoded with one slice per picture into access units.
fn load_clip(name: &str) -> Option<Clip> {
    let data = fs::read(dir().join(name)).ok()?;
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 < data.len() {
        if data[i..i + 3] == [0, 0, 1] {
            starts.push(if i > 0 && data[i - 1] == 0 { i - 1 } else { i });
            i += 3;
        } else {
            i += 1;
        }
    }
    let (mut config, mut frames) = (Vec::new(), Vec::new());
    for (k, &s) in starts.iter().enumerate() {
        let nal = &data[s..*starts.get(k + 1).unwrap_or(&data.len())];
        let body = if nal[2] == 1 { nal[3] } else { nal[4] };
        match body & 0x1f {
            7 | 8 if frames.is_empty() => config.extend_from_slice(nal),
            5 => frames.push((nal.to_vec(), true)),
            1 => frames.push((nal.to_vec(), false)),
            _ => {}
        }
    }
    Some(Clip { config, frames })
}

fn packet(out: &mut TcpStream, data: &[u8], pts_us: u64, config: bool, key: bool) -> std::io::Result<()> {
    let flags = if config { 1u64 << 63 } else { pts_us | (u64::from(key) << 62) };
    let mut b = Vec::with_capacity(12 + data.len());
    b.extend_from_slice(&flags.to_be_bytes());
    b.extend_from_slice(&(data.len() as u32).to_be_bytes());
    b.extend_from_slice(data);
    out.write_all(&b)
}

fn server(serial: &str, scid: &str, cmd: &str) {
    let port_path = dir().join(format!("port-{scid}"));
    let port: u16 = match fs::read_to_string(&port_path).ok().and_then(|p| p.trim().parse().ok()) {
        Some(p) => p,
        None => fail("[server] ERROR: no reverse tunnel"),
    };
    let _ = fs::remove_file(port_path);
    println!("[server] INFO: Device: [Simulated] {serial} (Android 16)");
    let dial = || TcpStream::connect(("127.0.0.1", port)).unwrap_or_else(|e| fail(&format!("dial: {e}")));

    let mut video = dial();
    let audio = (!cmd.contains("audio=false")).then(dial);
    let control = (!cmd.contains("control=false")).then(dial);
    let clips = [load_clip("portrait.h264"), load_clip("landscape.h264")];
    if clips[0].is_none() {
        fail("[server] ERROR: portrait.h264 missing - run tools\\sim.ps1");
    }

    let epoch = Instant::now();
    const BOOT_US: u64 = 5_000_000_000; // device clocks never start at zero
    if let Some(mut a) = audio {
        std::thread::spawn(move || {
            let mut n = 0u64;
            loop {
                // A soft 440/550 Hz stereo tone, 1024 frames per packet.
                let mut pcm = Vec::with_capacity(4096);
                for i in 0..1024u64 {
                    let t = (n * 1024 + i) as f64 / 48000.0;
                    for f in [440.0, 550.0] {
                        let s = ((t * f * std::f64::consts::TAU).sin() * 900.0) as i16;
                        pcm.extend_from_slice(&s.to_le_bytes());
                    }
                }
                let at = n * 1024 * 1_000_000 / 48000;
                if packet(&mut a, &pcm, BOOT_US + at, false, true).is_err() {
                    return;
                }
                n += 1;
                let due = Duration::from_micros(at);
                std::thread::sleep(due.saturating_sub(epoch.elapsed()));
            }
        });
    }

    let rotate = Arc::new(AtomicBool::new(false));
    let reset = Arc::new(AtomicBool::new(false));
    if let Some(c) = control {
        let (rotate, reset, serial) = (rotate.clone(), reset.clone(), serial.to_owned());
        std::thread::spawn(move || control_loop(c, &serial, &rotate, &reset));
    }

    let mut which = 0usize;
    let (mut i, mut send_config) = (0usize, true);
    loop {
        // Unplugging = the device line disappearing from devices.txt.
        if i.is_multiple_of(10) && !devices().contains(serial) {
            return;
        }
        if rotate.swap(false, Ordering::Relaxed) && clips[1 - which].is_some() {
            which = 1 - which;
            (i, send_config) = (0, true);
        }
        if reset.swap(false, Ordering::Relaxed) {
            (i, send_config) = (0, true);
        }
        let clip = clips[which].as_ref().unwrap();
        if send_config {
            if packet(&mut video, &clip.config, 0, true, false).is_err() {
                return;
            }
            send_config = false;
        }
        let (data, key) = &clip.frames[i];
        let pts = BOOT_US + epoch.elapsed().as_micros() as u64;
        if packet(&mut video, data, pts, false, *key).is_err() {
            return;
        }
        i = (i + 1) % clip.frames.len();
        std::thread::sleep(Duration::from_micros(16_000));
    }
}

/// Decode every control message, so tests can assert on what the client sent
/// and a malformed message is caught (the stream would desync into "BAD").
fn control_loop(mut c: TcpStream, serial: &str, rotate: &AtomicBool, reset: &AtomicBool) {
    let log = format!("control-{}.log", serial.replace([':', '.'], "_"));
    let _ = fs::remove_file(dir().join(&log));
    fn take<const N: usize>(c: &mut TcpStream) -> Option<[u8; N]> {
        let mut b = [0u8; N];
        c.read_exact(&mut b).ok().map(|_| b)
    }
    fn u32_at(b: &[u8], o: usize) -> u32 {
        u32::from_be_bytes(b[o..o + 4].try_into().unwrap())
    }
    fn u16_at(b: &[u8], o: usize) -> u16 {
        u16::from_be_bytes(b[o..o + 2].try_into().unwrap())
    }
    fn text(c: &mut TcpStream) -> Option<String> {
        let n = u32::from_be_bytes(take::<4>(c)?) as usize;
        let mut b = vec![0u8; n];
        c.read_exact(&mut b).ok()?;
        Some(String::from_utf8_lossy(&b).into_owned())
    }
    let mut step = || -> Option<String> {
        let [t] = take::<1>(&mut c)?;
        Some(match t {
            0 => {
                let b = take::<13>(&mut c)?;
                format!(
                    "KEY action={} code={} repeat={} meta={:#x}",
                    b[0],
                    u32_at(&b, 1),
                    u32_at(&b, 5),
                    u32_at(&b, 9)
                )
            }
            1 => format!("TEXT {:?}", text(&mut c)?),
            2 => {
                let b = take::<31>(&mut c)?;
                format!(
                    "TOUCH action={} id={:x} x={} y={} size={}x{}",
                    b[0],
                    u64::from_be_bytes(b[1..9].try_into().unwrap()),
                    u32_at(&b, 9),
                    u32_at(&b, 13),
                    u16_at(&b, 17),
                    u16_at(&b, 19)
                )
            }
            3 => {
                let b = take::<20>(&mut c)?;
                format!(
                    "SCROLL x={} y={} h={} v={}",
                    u32_at(&b, 0),
                    u32_at(&b, 4),
                    u16_at(&b, 12) as i16,
                    u16_at(&b, 14) as i16
                )
            }
            4 => format!("BACK_OR_SCREEN_ON action={}", take::<1>(&mut c)?[0]),
            5 => "EXPAND_NOTIFICATIONS".into(),
            6 => "EXPAND_SETTINGS".into(),
            7 => "COLLAPSE_PANELS".into(),
            8 => format!("GET_CLIPBOARD key={}", take::<1>(&mut c)?[0]),
            9 => {
                let b = take::<9>(&mut c)?;
                format!("SET_CLIPBOARD paste={} {:?}", b[8], text(&mut c)?)
            }
            10 => format!("DISPLAY_POWER on={}", take::<1>(&mut c)?[0]),
            11 => {
                rotate.store(true, Ordering::Relaxed);
                "ROTATE".into()
            }
            17 => {
                reset.store(true, Ordering::Relaxed);
                "RESET_VIDEO".into()
            }
            other => {
                append(&log, &format!("BAD type={other}"));
                return None;
            }
        })
    };
    while let Some(line) = step() {
        append(&log, &line);
    }
}
