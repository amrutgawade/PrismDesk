//! A running mirror process, as the dashboard sees it.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::os::windows::process::CommandExt;
use std::process::Command as Process;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::{Msg, Outbox};
use crate::adb::CREATE_NO_WINDOW;
use crate::link::{Command, Rec, Report};
use crate::log;
use crate::settings::Device;

pub enum Update {
    Linked(TcpStream),
    Report(Report),
    /// The process is gone; true if it exited normally.
    Ended(bool),
}

#[derive(Clone, PartialEq)]
pub enum Phase {
    Waiting(String),
    Live,
}

#[derive(Clone, Copy)]
pub struct Stats {
    pub fps: u32,
    pub kbps: u32,
    pub ms: f32,
    pub size: (u32, u32),
}

pub struct Session {
    pub id: u64,
    pub phase: Phase,
    pub stats: Option<Stats>,
    pub rec: Rec,
    pub rec_since: Option<Instant>,
    pub muted: bool,
    pub screen_off: bool,
    pub stopping: bool,
    /// The options it was started with, to notice when they've changed.
    pub options: Device,
    link: Option<TcpStream>,
    cancel: Arc<AtomicBool>,
}

impl Session {
    /// Start a mirror. A thread owns the process: it accepts the process's
    /// connection back to us, relays its reports, and notices when it exits.
    pub fn start(serial: &str, options: Device, out: &Outbox) -> Result<Self, String> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|e| e.to_string())?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut child = Process::new(exe)
            .args(["--mirror", "--serial", serial, "--ctrl-port", &port.to_string()])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("Couldn't start the mirror: {e}"))?;
        log!("[session {id}] {serial}, pid {}", child.id());

        let cancel = Arc::new(AtomicBool::new(false));
        let (stop, out, serial) = (cancel.clone(), out.clone(), serial.to_string());
        std::thread::spawn(move || {
            let post = |u| out.send(Msg::Session(serial.clone(), id, u));
            let stream = loop {
                if let Ok((s, _)) = listener.accept() {
                    break Some(s);
                }
                if matches!(child.try_wait(), Ok(Some(_)) | Err(_)) {
                    break None;
                }
                if stop.load(Ordering::Relaxed) {
                    let _ = child.kill();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(15));
            };
            drop(listener);
            if let Some(s) = stream {
                let _ = s.set_nonblocking(false);
                let _ = s.set_nodelay(true);
                if let Ok(w) = s.try_clone() {
                    post(Update::Linked(w));
                }
                for line in BufReader::new(s).lines().map_while(Result::ok) {
                    if let Some(r) = Report::parse(&line) {
                        if !post(Update::Report(r)) {
                            return; // the dashboard closed; the mirror lives on
                        }
                    }
                }
            }
            let clean = child.wait().is_ok_and(|s| s.success()) || stop.load(Ordering::Relaxed);
            log!("[session {id}] ended, clean={clean}");
            post(Update::Ended(clean));
        });
        Ok(Self {
            id,
            phase: Phase::Waiting("Starting".into()),
            stats: None,
            rec: Rec::Off,
            rec_since: None,
            muted: false,
            screen_off: false,
            stopping: false,
            options,
            link: None,
            cancel,
        })
    }

    pub fn is_live(&self) -> bool {
        self.phase == Phase::Live
    }

    pub fn linked(&mut self, stream: TcpStream) {
        self.link = Some(stream);
        if self.stopping {
            self.send(Command::Stop);
        }
    }

    pub fn send(&mut self, c: Command) {
        if c == Command::Stop {
            self.stopping = true;
            if self.link.is_none() {
                self.cancel.store(true, Ordering::Relaxed);
            }
        }
        if let Some(s) = &mut self.link {
            if s.write_all(c.encode().as_bytes()).is_err() {
                self.link = None;
            }
        }
    }

    pub fn apply(&mut self, r: Report) {
        match r {
            Report::Waiting(why) => {
                self.phase = Phase::Waiting(why);
                self.stats = None;
            }
            Report::Live => self.phase = Phase::Live,
            Report::Stats { fps, kbps, ms, size } => self.stats = Some(Stats { fps, kbps, ms, size }),
            Report::Rec(rec) => {
                self.rec_since = (rec == Rec::On).then(|| self.rec_since.unwrap_or_else(Instant::now));
                self.rec = rec;
            }
            Report::Muted(on) => self.muted = on,
            Report::ScreenOff(on) => self.screen_off = on,
            Report::Saved(_) | Report::Note(..) => {}
        }
    }
}
