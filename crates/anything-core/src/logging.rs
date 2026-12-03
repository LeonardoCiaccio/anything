//! A minimal logger for the `log` facade: optional log file (size-capped)
//! and optional stderr output.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;

use log::{Level, LevelFilter, Log, Metadata, Record};
use parking_lot::Mutex;

/// The log file is started afresh once it exceeds this size.
const MAX_LOG_BYTES: u64 = 4 << 20;

struct Logger {
    level: LevelFilter,
    file: Option<Mutex<File>>,
    stderr: bool,
}

impl Log for Logger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        // Dependencies are chatty; only their warnings are of interest.
        let target = metadata.target();
        if target.starts_with("anything") {
            metadata.level() <= self.level
        } else if target.starts_with("zbus") {
            // The D-Bus library warns about services that a desktop need
            // not have, and about its own connection closing at exit.
            metadata.level() <= Level::Error
        } else {
            metadata.level() <= Level::Warn.min(self.level.to_level().unwrap_or(Level::Error))
        }
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let now = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
        let line = format!("{now} {:5} {}\n", record.level(), record.args());
        if let Some(file) = &self.file {
            let _ = file.lock().write_all(line.as_bytes());
        }
        if self.stderr {
            let _ = std::io::stderr().write_all(line.as_bytes());
        }
    }

    fn flush(&self) {
        if let Some(file) = &self.file {
            let _ = file.lock().flush();
        }
    }
}

/// Install the logger. Later calls are ignored.
pub fn init(level: LevelFilter, file: Option<&Path>, stderr: bool) {
    let file = file.and_then(|path| {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let too_big = std::fs::metadata(path).is_ok_and(|m| m.len() > MAX_LOG_BYTES);
        OpenOptions::new()
            .create(true)
            .append(!too_big)
            .write(true)
            .truncate(too_big)
            .open(path)
            .ok()
            .map(Mutex::new)
    });
    let logger = Logger {
        level,
        file,
        stderr,
    };
    if log::set_boxed_logger(Box::new(logger)).is_ok() {
        log::set_max_level(level);
    }
}
