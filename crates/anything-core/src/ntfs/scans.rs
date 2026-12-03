//! File tables in the service of the scanner: which volume a folder is on,
//! one reading of a volume for all the folders on it that are scanned in a
//! row, and what to do when a table cannot be had.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crossbeam_channel::Sender;
use parking_lot::Mutex;

use super::{list, NtfsError, Snapshot};
use crate::config::Excluder;
use crate::walk::{classify_path, Listing, WalkOptions};

/// Where a folder really is: its volume, and the folders that lead to it
/// from the root of that volume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub drive: char,
    pub below: Vec<String>,
}

/// Where file tables come from.
pub trait Volumes: Send + Sync + std::fmt::Debug {
    /// Where `folder` is, when that is on a volume whose table can be read.
    fn place_of(&self, folder: &str) -> Option<Place>;

    /// Read the file table of a volume. `ask`: when this program may not,
    /// the person at the computer may be asked for the permission.
    /// [`NtfsError::Denied`] when it may not and nobody was asked.
    fn read(&self, drive: char, ask: bool, cancel: &AtomicBool) -> Result<Snapshot, NtfsError>;
}

/// What became of the wish to read a file table, for the status.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum FileTableUse {
    /// Not wanted, or no folder has been scanned since it was.
    #[default]
    Off,
    /// The most recent scan of a folder took its list from the file table.
    Used,
    /// It could not, for this reason, and went through the folders.
    Unavailable(String),
}

enum Reading {
    Done(Arc<Snapshot>),
    /// Not allowed, and nobody was asked.
    Denied,
    Failed(String),
}

/// The file tables of the scans that follow one another without a pause.
pub(crate) struct TableScans {
    volumes: Arc<dyn Volumes>,
    /// One reading of a volume serves all the folders on it. A question
    /// that was answered with no is not asked again either.
    read: Mutex<HashMap<char, Reading>>,
    /// From before the first table is read until the scans are over: what
    /// changes in this time may be missing from a listing.
    in_use: AtomicBool,
    latest: Mutex<FileTableUse>,
}

impl TableScans {
    pub fn new(volumes: Arc<dyn Volumes>) -> TableScans {
        TableScans {
            volumes,
            read: Mutex::new(HashMap::new()),
            in_use: AtomicBool::new(false),
            latest: Mutex::new(FileTableUse::Off),
        }
    }

    pub fn in_use(&self) -> bool {
        self.in_use.load(Ordering::Relaxed)
    }

    pub fn latest(&self) -> FileTableUse {
        self.latest.lock().clone()
    }

    /// The scans are over: the next ones read the tables anew.
    pub fn end(&self) {
        self.read.lock().clear();
        self.in_use.store(false, Ordering::Relaxed);
    }

    /// The setting was switched off.
    pub fn forget(&self) {
        *self.latest.lock() = FileTableUse::Off;
    }

    fn snapshot(
        &self,
        drive: char,
        ask: bool,
        cancel: &AtomicBool,
    ) -> Result<Arc<Snapshot>, String> {
        let mut read = self.read.lock();
        match read.get(&drive) {
            Some(Reading::Done(snapshot)) => return Ok(snapshot.clone()),
            Some(Reading::Failed(why)) => return Err(why.clone()),
            Some(Reading::Denied) if !ask => return Err(NtfsError::Denied.to_string()),
            Some(Reading::Denied) | None => {}
        }
        self.in_use.store(true, Ordering::Relaxed);
        let reading = match self.volumes.read(drive, ask, cancel) {
            Ok(snapshot) => Reading::Done(Arc::new(snapshot)),
            Err(NtfsError::Cancelled) => return Err(NtfsError::Cancelled.to_string()),
            // Worth another try when somebody may be asked.
            Err(NtfsError::Denied) if !ask => Reading::Denied,
            Err(e) => Reading::Failed(e.to_string()),
        };
        let result = match &reading {
            Reading::Done(snapshot) => Ok(snapshot.clone()),
            Reading::Denied => Err(NtfsError::Denied.to_string()),
            Reading::Failed(why) => Err(why.clone()),
        };
        read.insert(drive, reading);
        result
    }

    /// Send the listings of everything below the folder `root`, taken from
    /// the file table of its volume. `Err` says why that cannot be done;
    /// nothing has been sent then, and the folders have to be gone through
    /// one by one.
    #[allow(clippy::too_many_arguments)]
    pub fn list(
        &self,
        root: &str,
        ask: bool,
        excluder: &Excluder,
        options: &WalkOptions,
        out: &Sender<Listing>,
        cancel: &AtomicBool,
        before_read: &dyn Fn(&str),
    ) -> Result<Option<u64>, String> {
        let listed = self.list_unnoted(root, ask, excluder, options, out, cancel, before_read);
        if !cancel.load(Ordering::Relaxed) {
            *self.latest.lock() = match &listed {
                Ok(_) => FileTableUse::Used,
                Err(why) => FileTableUse::Unavailable(why.clone()),
            };
        }
        listed
    }

    #[allow(clippy::too_many_arguments)]
    fn list_unnoted(
        &self,
        root: &str,
        ask: bool,
        excluder: &Excluder,
        options: &WalkOptions,
        out: &Sender<Listing>,
        cancel: &AtomicBool,
        before_read: &dyn Fn(&str),
    ) -> Result<Option<u64>, String> {
        let Some(place) = self.volumes.place_of(root) else {
            return Err(format!("{root} is not on an NTFS drive of this computer"));
        };
        let snapshot = self.snapshot(place.drive, ask, cancel)?;
        let Some(start) = snapshot.find_dir(place.below.iter().map(String::as_str)) else {
            return Err(format!(
                "{root} was not found in the file table of its drive"
            ));
        };
        Ok(list(
            &snapshot,
            start,
            root,
            excluder,
            options,
            out,
            cancel,
            before_read,
            &|dir, name| classify_path(dir, name, options),
        ))
    }
}
