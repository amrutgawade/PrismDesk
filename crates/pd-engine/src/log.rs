//! A small always-on log file, so a failure on someone else's PC leaves a
//! trail. One file per run in %LOCALAPPDATA%\PrismDesk\logs; old runs pruned.

use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

const KEEP: usize = 12;

static LOG: OnceLock<(Mutex<File>, Instant)> = OnceLock::new();

pub fn dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map_or_else(std::env::temp_dir, PathBuf::from);
    base.join("PrismDesk").join("logs")
}

/// Open this process's log and route panics into it.
pub fn init(role: &str) {
    let dir = dir();
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let mut old: Vec<PathBuf> = fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "log"))
        .collect();
    old.sort(); // names start with the date
    for p in old.iter().rev().skip(KEEP - 1) {
        let _ = fs::remove_file(p);
    }
    let name = format!("{} {role}-{}.log", crate::paths::timestamp(), std::process::id());
    if let Ok(f) = File::create(dir.join(name)) {
        let _ = LOG.set((Mutex::new(f), Instant::now()));
    }
    line(&format!("PrismDesk {} {role}", env!("CARGO_PKG_VERSION")));

    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        line(&format!("PANIC {info}"));
        previous(info);
    }));
}

pub fn line(msg: &str) {
    if cfg!(debug_assertions) {
        println!("{msg}");
    }
    if let Some((file, start)) = LOG.get() {
        if let Ok(mut f) = file.lock() {
            let _ = writeln!(f, "{:9.3} {msg}", start.elapsed().as_secs_f64());
        }
    }
}

/// `log!("connected to {serial}")`
#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => { $crate::log::line(&format!($($arg)*)) };
}
