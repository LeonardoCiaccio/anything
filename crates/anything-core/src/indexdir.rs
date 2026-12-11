//! The folder of the content index, for a system on which a file can be
//! refused for a moment.
//!
//! On Windows a file that some other program has open cannot be replaced,
//! and other programs do open the files of the index: virus scanners and
//! the like look at every file right after it was written. tantivy writes
//! the list of its files (`.managed.json`) anew for every file it creates,
//! by renaming a temporary file over the old list, so a scanner that is
//! still looking at the list of a millisecond ago makes the creation of a
//! file fail with "Access is denied". To tantivy that is the end of the
//! index writer. To this directory it is a reason to wait a little and try
//! again.

use std::fmt;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tantivy::directory::error::{DeleteError, LockError, OpenReadError, OpenWriteError};
use tantivy::directory::{
    Directory, DirectoryLock, FileHandle, Lock, WatchCallback, WatchHandle, WritePtr,
};

/// How long to wait before each further attempt: two seconds in all, which
/// is far longer than a scanner looks at a small file.
const WAITS_MS: [u64; 8] = [10, 20, 40, 80, 160, 320, 640, 640];

/// Writes to refuse, for tests of what happens when the folder cannot be
/// written to.
#[derive(Clone, Debug, Default)]
pub struct Faults(Arc<AtomicU32>);

impl Faults {
    /// Refuse the next `attempts` attempts to write.
    pub fn refuse(&self, attempts: u32) {
        self.0.store(attempts, Ordering::SeqCst);
    }

    fn take(&self) -> bool {
        let mut left = self.0.load(Ordering::SeqCst);
        while left > 0 {
            match self
                .0
                .compare_exchange(left, left - 1, Ordering::SeqCst, Ordering::SeqCst)
            {
                Ok(_) => return true,
                Err(now) => left = now,
            }
        }
        false
    }
}

/// A directory that tries again when writing is refused.
#[derive(Clone)]
pub struct PatientDirectory {
    inner: Box<dyn Directory>,
    faults: Faults,
}

impl PatientDirectory {
    pub fn new(inner: impl Into<Box<dyn Directory>>, faults: Faults) -> PatientDirectory {
        PatientDirectory {
            inner: inner.into(),
            faults,
        }
    }

    fn refused(&self) -> Option<io::Error> {
        self.faults
            .take()
            .then(|| io::Error::new(io::ErrorKind::PermissionDenied, "refused for a test"))
    }
}

impl fmt::Debug for PatientDirectory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PatientDirectory({:?})", self.inner)
    }
}

/// Is this the error of a file that is in somebody's hands right now?
fn passing(error: &io::Error) -> bool {
    // Windows: access denied, sharing violation, lock violation.
    error.kind() == io::ErrorKind::PermissionDenied
        || (cfg!(windows) && matches!(error.raw_os_error(), Some(5 | 32 | 33)))
}

/// Do `attempt` until it succeeds, fails for good, or has been refused for
/// too long.
fn patiently<T, E>(
    mut attempt: impl FnMut() -> Result<T, E>,
    passing: impl Fn(&E) -> bool,
) -> Result<T, E> {
    let mut waits = WAITS_MS.iter();
    loop {
        match attempt() {
            Err(error) if passing(&error) => match waits.next() {
                Some(&ms) => std::thread::sleep(Duration::from_millis(ms)),
                None => return Err(error),
            },
            result => return result,
        }
    }
}

impl Directory for PatientDirectory {
    fn get_file_handle(&self, path: &Path) -> Result<Arc<dyn FileHandle>, OpenReadError> {
        self.inner.get_file_handle(path)
    }

    fn delete(&self, path: &Path) -> Result<(), DeleteError> {
        // Not tried again: a file that a search still reads stays refused
        // for as long as the search takes, and tantivy comes back for it.
        self.inner.delete(path)
    }

    fn exists(&self, path: &Path) -> Result<bool, OpenReadError> {
        self.inner.exists(path)
    }

    fn open_write(&self, path: &Path) -> Result<WritePtr, OpenWriteError> {
        patiently(
            || match self.refused() {
                Some(error) => Err(OpenWriteError::wrap_io_error(error, path.to_path_buf())),
                None => self.inner.open_write(path),
            },
            |error| matches!(error, OpenWriteError::IoError { io_error, .. } if passing(io_error)),
        )
    }

    fn atomic_read(&self, path: &Path) -> Result<Vec<u8>, OpenReadError> {
        self.inner.atomic_read(path)
    }

    fn atomic_write(&self, path: &Path, data: &[u8]) -> io::Result<()> {
        patiently(
            || match self.refused() {
                Some(error) => Err(error),
                None => self.inner.atomic_write(path, data),
            },
            passing,
        )
    }

    fn sync_directory(&self) -> io::Result<()> {
        self.inner.sync_directory()
    }

    fn acquire_lock(&self, lock: &Lock) -> Result<DirectoryLock, LockError> {
        self.inner.acquire_lock(lock)
    }

    fn watch(&self, watch_callback: WatchCallback) -> tantivy::Result<WatchHandle> {
        self.inner.watch(watch_callback)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tantivy::directory::{RamDirectory, TerminatingWrite};

    #[test]
    fn a_refusal_that_passes_is_waited_out() {
        let faults = Faults::default();
        let directory = PatientDirectory::new(RamDirectory::create(), faults.clone());

        faults.refuse(3);
        directory.atomic_write(Path::new("list"), b"one").unwrap();
        assert_eq!(directory.atomic_read(Path::new("list")).unwrap(), b"one");

        faults.refuse(2);
        let mut file = directory.open_write(Path::new("segment")).unwrap();
        file.write_all(b"two").unwrap();
        file.terminate().unwrap();
        assert_eq!(directory.atomic_read(Path::new("segment")).unwrap(), b"two");
        // Every refusal was used up by an attempt.
        assert!(!faults.take());
    }

    #[test]
    fn a_refusal_that_stays_is_an_error() {
        let faults = Faults::default();
        let directory = PatientDirectory::new(RamDirectory::create(), faults.clone());
        faults.refuse(u32::MAX);
        let error = directory
            .atomic_write(Path::new("list"), b"one")
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(matches!(
            directory.open_write(Path::new("segment")),
            Err(OpenWriteError::IoError { .. })
        ));
        faults.refuse(0);
        assert!(!directory.exists(Path::new("list")).unwrap());
    }

    #[test]
    fn other_errors_are_not_tried_again() {
        let directory = PatientDirectory::new(RamDirectory::create(), Faults::default());
        directory
            .open_write(Path::new("segment"))
            .unwrap()
            .terminate()
            .unwrap();
        let started = std::time::Instant::now();
        assert!(matches!(
            directory.open_write(Path::new("segment")),
            Err(OpenWriteError::FileAlreadyExists(_))
        ));
        assert!(started.elapsed() < Duration::from_millis(500));
    }
}
