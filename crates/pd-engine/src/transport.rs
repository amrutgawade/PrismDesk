//! Starts scrcpy's server on the phone and connects its sockets.
//!
//! Always an `adb reverse` tunnel: the phone dials out to us, which (unlike
//! `adb forward`) can't race the server's startup.

use std::io::{self, BufRead, Read};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::settings::Quality;
use crate::{adb, log};

const SCRCPY_VERSION: &str = "3.3.1";
const DEVICE_JAR: &str = "/data/local/tmp/scrcpy-server.jar";
/// Far above any real access unit; guards against a desynced stream.
const MAX_PACKET: usize = 64 << 20;

pub struct Options {
    pub serial: String,
    pub quality: Quality,
    pub audio: bool,
    pub phone_audio: bool,
    pub stay_awake: bool,
    pub show_touches: bool,
}

/// A running server with its sockets. Dropping it stops the server and removes
/// the tunnel.
pub struct Session {
    pub video: Option<TcpStream>,
    pub audio: Option<TcpStream>,
    pub control: TcpStream,
    _server: Server,
    _tunnel: Tunnel,
}

/// One packet off a media socket.
pub struct Packet {
    pub data: Vec<u8>,
    pub pts_us: u64,
    pub config: bool,
    pub key: bool,
    pub at: Instant,
}

/// Bring up a session. Blocks for up to a few seconds, so call it off the
/// render thread. `on_line` receives each line the server prints.
pub fn start(o: &Options, on_line: impl Fn(&str) + Send + Sync + 'static) -> Result<Session, String> {
    let serial = Some(o.serial.as_str());
    let quick = Duration::from_secs(8);
    let state = adb::run(serial, &["get-state"], quick).or_else(|why| {
        adb::redial(&o.serial).ok_or(why)??;
        adb::run(serial, &["get-state"], quick)
    })?;
    if state.trim() != "device" {
        return Err(adb::explain(&state));
    }
    let jar = crate::paths::server_jar()
        .ok_or("scrcpy-server is missing from the PrismDesk folder. Please reinstall.")?;
    adb::run(serial, &["push", &jar.to_string_lossy(), DEVICE_JAR], Duration::from_secs(20))?;

    // An ephemeral port per mirror, so any number can run side by side.
    let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|e| e.to_string())?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let scid = format!("{:08x}", session_id());
    let socket = format!("localabstract:scrcpy_{scid}");
    adb::run(serial, &["reverse", &socket, &format!("tcp:{port}")], quick)?;
    let tunnel = Tunnel { serial: o.serial.clone(), socket };

    let mut server = Server::spawn(o, &scid, on_line)?;
    // The server dials in a fixed order: video, audio, control.
    let mut accept = || accept(&listener, &mut server);
    let video = accept()?;
    let audio = if o.audio { Some(accept()?) } else { None };
    let control = accept()?;
    Ok(Session { video: Some(video), audio, control, _server: server, _tunnel: tunnel })
}

fn session_id() -> u32 {
    let t = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    (t.subsec_nanos() ^ t.as_secs() as u32 ^ std::process::id().rotate_left(16)) & 0x7fff_ffff
}

fn server_args(o: &Options, scid: &str) -> Vec<String> {
    let q = &o.quality;
    let mut a = vec![
        "shell".into(),
        format!("CLASSPATH={DEVICE_JAR}"),
        "app_process".into(),
        "/".into(),
        "com.genymobile.scrcpy.Server".into(),
        SCRCPY_VERSION.into(),
        format!("scid={scid}"),
        "log_level=info".into(),
        format!("video_codec={}", q.codec.as_str()),
        format!("video_bit_rate={}", u64::from(q.mbps) * 1_000_000),
        format!("max_size={}", q.max_size),
        format!("max_fps={}", q.fps),
        format!("audio={}", o.audio),
        // Raw PCM: nothing to decode, and USB has bandwidth to spare.
        "audio_codec=raw".into(),
        format!("stay_awake={}", o.stay_awake),
        format!("show_touches={}", o.show_touches),
        "send_device_meta=false".into(),
        "send_codec_meta=false".into(),
        "send_dummy_byte=false".into(),
    ];
    if o.audio && o.phone_audio {
        a.extend(["audio_source=playback".into(), "audio_dup=true".into()]);
    }
    a
}

struct Server {
    child: Child,
    /// The most recent error the server printed, for a useful message.
    error: Arc<Mutex<Option<String>>>,
}

impl Server {
    fn spawn(
        o: &Options,
        scid: &str,
        on_line: impl Fn(&str) + Send + Sync + 'static,
    ) -> Result<Self, String> {
        let mut child = adb::command(Some(&o.serial))
            .args(server_args(o, scid))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        adb::tether(&child);
        let error = Arc::new(Mutex::new(None));
        let on_line = Arc::new(on_line);
        let pipes: [Option<Box<dyn Read + Send>>; 2] =
            [child.stdout.take().map(|p| Box::new(p) as _), child.stderr.take().map(|p| Box::new(p) as _)];
        for pipe in pipes.into_iter().flatten() {
            let (error, on_line) = (error.clone(), on_line.clone());
            std::thread::spawn(move || {
                for line in io::BufReader::new(pipe).lines().map_while(Result::ok) {
                    log!("[phone] {line}");
                    if let Some((_, e)) = line.split_once("ERROR: ") {
                        *error.lock().unwrap() = Some(e.to_string());
                    }
                    on_line(&line);
                }
            });
        }
        Ok(Self { child, error })
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Tunnel {
    serial: String,
    socket: String,
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        // Detached: a vanished phone would make this wait out its deadline.
        let _ = adb::command(Some(&self.serial)).args(["reverse", "--remove", &self.socket]).spawn();
    }
}

fn accept(listener: &TcpListener, server: &mut Server) -> Result<TcpStream, String> {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        match listener.accept() {
            Ok((s, _)) => {
                s.set_nonblocking(false).map_err(|e| e.to_string())?;
                s.set_nodelay(true).ok(); // never trade latency for packing
                return Ok(s);
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e.to_string()),
        }
        let exited = !matches!(server.child.try_wait(), Ok(None));
        if exited || Instant::now() > deadline {
            std::thread::sleep(Duration::from_millis(50)); // let the last output land
            let why = server.error.lock().unwrap().take();
            return Err(why.unwrap_or_else(|| "The phone didn't answer. Unlock it and try again.".into()));
        }
        std::thread::sleep(Duration::from_millis(4));
    }
}

/// Read one framed packet: 8 bytes of flags + PTS, 4 of length, then data.
pub fn read_packet(r: &mut impl Read) -> io::Result<Packet> {
    let mut h = [0u8; 12];
    r.read_exact(&mut h)?;
    let flags = u64::from_be_bytes(h[..8].try_into().unwrap());
    let len = u32::from_be_bytes(h[8..].try_into().unwrap()) as usize;
    if len > MAX_PACKET {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "oversized packet"));
    }
    let mut data = vec![0; len];
    r.read_exact(&mut data)?;
    Ok(Packet {
        data,
        pts_us: flags & ((1 << 62) - 1),
        config: flags >> 63 == 1,
        key: (flags >> 62) & 1 == 1,
        at: Instant::now(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pd_media::Codec;

    #[test]
    fn packet_header() {
        let mut b = (1u64 << 62 | 123_456).to_be_bytes().to_vec();
        b.extend([0, 0, 0, 2, 7, 8]);
        let p = read_packet(&mut &b[..]).unwrap();
        assert_eq!((p.pts_us, p.key, p.config, p.data), (123_456, true, false, vec![7, 8]));
        let huge = [0u8, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, 0xff, 0xff];
        assert_eq!(read_packet(&mut &huge[..]).err().unwrap().kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn server_gets_what_was_asked() {
        let o = Options {
            serial: "X".into(),
            quality: Quality { max_size: 0, mbps: 100, fps: 120, codec: Codec::H265 },
            audio: true,
            phone_audio: true,
            stay_awake: false,
            show_touches: false,
        };
        let a = server_args(&o, "0000002a");
        for want in ["video_codec=h265", "video_bit_rate=100000000", "scid=0000002a", "audio_dup=true"] {
            assert!(a.iter().any(|x| x == want), "{want}");
        }
        let a = server_args(&Options { audio: false, ..o }, "1");
        assert!(!a.iter().any(|x| x.starts_with("audio_dup")));
    }
}
