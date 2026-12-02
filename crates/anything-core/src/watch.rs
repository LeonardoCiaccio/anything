//! File system change notifications.
//!
//! * On Windows (ReadDirectoryChangesW) and macOS (FSEvents) one recursive
//!   watch per indexed root covers the whole tree.
//! * On Linux, inotify watches single directories. A watch is installed for
//!   every directory the scanner visits, so excluded and hidden trees cost
//!   nothing. The kernel limits the number of watches per user; when the
//!   limit is reached the watcher reports itself as *saturated* and the
//!   engine falls back to periodic rescans for the uncovered part.

use std::path::{Path, PathBuf};

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};

/// A batch of changed paths.
#[derive(Debug, Default)]
pub struct FsEvents {
    pub paths: Vec<PathBuf>,
    /// Events were lost; everything should be rescanned.
    pub rescan: bool,
}

pub struct FsWatcher {
    watcher: RecommendedWatcher,
    watched: usize,
    limit: usize,
    saturated: bool,
}

/// Does this platform need one watch per directory?
pub const PER_DIRECTORY: bool = cfg!(any(target_os = "linux", target_os = "android"));

fn watch_limit() -> usize {
    if !PER_DIRECTORY {
        return usize::MAX;
    }
    let system = std::fs::read_to_string("/proc/sys/fs/inotify/max_user_watches")
        .ok()
        .and_then(|s| s.trim().parse::<usize>().ok())
        .unwrap_or(8192);
    // Leave room for other applications (editors, file managers, …).
    system / 10 * 9
}

impl FsWatcher {
    pub fn new(on_event: impl Fn(FsEvents) + Send + 'static) -> Result<FsWatcher, String> {
        let handler = move |result: notify::Result<notify::Event>| match result {
            Ok(event) => {
                if matches!(event.kind, EventKind::Access(_)) {
                    return;
                }
                let rescan = event.need_rescan();
                if rescan || !event.paths.is_empty() {
                    on_event(FsEvents {
                        paths: event.paths,
                        rescan,
                    });
                }
            }
            Err(e) => log::debug!("file watcher error: {e}"),
        };
        let watcher = notify::recommended_watcher(handler).map_err(|e| e.to_string())?;
        Ok(FsWatcher {
            watcher,
            watched: 0,
            limit: watch_limit(),
            saturated: false,
        })
    }

    /// The watch limit was reached: some directories are not watched.
    pub fn is_saturated(&self) -> bool {
        self.saturated
    }

    pub fn watched(&self) -> usize {
        self.watched
    }

    fn add(&mut self, path: &str, mode: RecursiveMode) -> bool {
        if self.saturated {
            return false;
        }
        if self.watched >= self.limit {
            self.saturated = true;
            log::warn!("file watch limit reached ({} directories)", self.watched);
            return false;
        }
        match self.watcher.watch(Path::new(path), mode) {
            Ok(()) => {
                self.watched += 1;
                true
            }
            Err(e) => {
                let out_of_watches = matches!(e.kind, notify::ErrorKind::MaxFilesWatch)
                    || matches!(&e.kind, notify::ErrorKind::Io(io) if io.raw_os_error() == Some(28));
                if out_of_watches {
                    self.saturated = true;
                    log::warn!("file watch limit reached ({} directories)", self.watched);
                } else {
                    log::debug!("cannot watch {path}: {e}");
                }
                false
            }
        }
    }

    /// Start watching an indexed root. On per-directory platforms this is a
    /// no-op: directories are added one by one with [`Self::watch_dir`].
    pub fn watch_root(&mut self, path: &str) {
        if !PER_DIRECTORY {
            self.add(path, RecursiveMode::Recursive);
        }
    }

    /// Watch a single directory (per-directory platforms only).
    pub fn watch_dir(&mut self, path: &str) {
        if PER_DIRECTORY {
            self.add(path, RecursiveMode::NonRecursive);
        }
    }

    pub fn unwatch(&mut self, path: &str) {
        if self.watcher.unwatch(Path::new(path)).is_ok() {
            self.watched = self.watched.saturating_sub(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    #[test]
    fn reports_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let (tx, rx) = mpsc::channel();
        let mut watcher = FsWatcher::new(move |events| {
            let _ = tx.send(events);
        })
        .unwrap();
        let root_str = root.to_str().unwrap();
        watcher.watch_root(root_str);
        watcher.watch_dir(root_str);
        assert_eq!(watcher.watched(), 1);
        assert!(!watcher.is_saturated());

        let file = root.join("new-file.txt");
        std::fs::write(&file, "hello").unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut seen = false;
        while !seen && Instant::now() < deadline {
            if let Ok(events) = rx.recv_timeout(Duration::from_millis(200)) {
                seen = events.paths.iter().any(|p| p.ends_with("new-file.txt"));
            }
        }
        assert!(seen, "no event for the created file");

        watcher.unwatch(root_str);
        assert_eq!(watcher.watched(), 0);
    }
}
