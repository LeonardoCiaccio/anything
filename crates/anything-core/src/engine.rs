//! The engine: owns the file table and the content index, keeps them in sync
//! with the file system, and answers searches.
//!
//! All index maintenance happens on one *coordinator* thread, driven by
//! channels:
//!
//! ```text
//!  walker threads ──listings──▶ ┌─────────────┐ ──jobs──▶ extraction threads
//!  file watcher ────events────▶ │ coordinator │ ◀─texts── (worker processes)
//!  UI / CLI ───────commands───▶ └─────────────┘ ──scans─▶ reading threads
//!                                 │        │    ◀─texts── (text recognition)
//!                          file table   content index
//! ```
//!
//! Searches run on the caller's thread against the same table (behind a
//! read/write lock) and the content index (lock-free snapshots).
//!
//! ### Two lanes
//!
//! Text is extracted in the first lane, which is fast: thousands of files
//! a minute. What it finds to be pictures of text — scanned pages, and
//! picture files — goes to the second lane, text recognition, which takes
//! seconds for a page. The second lane has few threads of its own and never
//! holds up the first; it reads the newest documents first, remembers every
//! page it has read (see [`crate::ocr::cache`]), and can be interrupted at
//! any page.
//!
//! ### Crash consistency
//!
//! Entry ids tie the two stores together, so the order of writes matters:
//!
//! 1. the file table is saved before a content commit whenever entries were
//!    created since the last save (ids referenced by the content index are
//!    never handed out twice);
//! 2. an entry is marked *indexed* only after the commit that contains its
//!    text;
//! 3. at start-up, documents without a matching entry are dropped and
//!    entries whose document is missing are queued again.

use std::collections::{HashSet, VecDeque};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use crossbeam_channel::{bounded, never, select, unbounded, Receiver, Sender, TrySendError};
use parking_lot::{Condvar, Mutex, RwLock};

use crate::config::{
    normalize_excluded_folder, normalize_root, path_is_within, Config, DataPaths, Excluder,
};
use crate::content::{ContentError, ContentIndex, ContentPlan};
use crate::extract::{ExtractError, ExtractOptions, Extracted};
use crate::filetypes::ContentKind;
use crate::ntfs::{FileTableUse, TableScans, Volumes};
use crate::ocr::cache::{Cache, Key};
use crate::ocr::{PageText, Pages, Recognizer};
use crate::query::Now;
use crate::search::{
    self, Preview, SearchError, SearchRequest, SearchResults, SortKey, Suggestion,
};
use crate::table::{split_path, ContentState, EntryInfo, FileTable, Meta};
use crate::textmatch::Snippet;
use crate::usage::Usage;
use crate::walk::{
    default_walk_threads, is_hidden_name, read_listing, system_time_ns, walk, Listing, WalkOptions,
};
use crate::watch::{FsEvents, FsWatcher, PER_DIRECTORY};
use crate::worker::Extractor;

/// Changes reported by the file watcher are applied after this delay, so
/// that bursts are handled in one go.
const DEBOUNCE: Duration = Duration::from_millis(400);
/// A modified file is read once it has been left alone for this long.
const SETTLE_NS: i64 = 1_500_000_000;
/// Jobs prepared per refill of the extraction queue.
const REFILL_BATCH: usize = 4096;
/// Entries applied to the table per lock acquisition while scanning.
const APPLY_BATCH: usize = 20_000;
const MAX_UNCOMMITTED_DOCS: usize = 50_000;
const MAX_UNCOMMITTED_BYTES: usize = 192 << 20;
const TABLE_SAVE_INTERVAL: Duration = Duration::from_secs(30);
const STATUS_INTERVAL: Duration = Duration::from_millis(150);
const RECENT_ERRORS: usize = 200;
/// Jobs prepared per refill of the reading queue.
const READ_BATCH: usize = 256;
/// What was read is committed at least this often while only text
/// recognition is at work: a document every few seconds is no reason to
/// commit every few seconds.
const READING_COMMIT_INTERVAL: Duration = Duration::from_secs(20);
/// How often to look for a recogniser while there is none.
const RECOGNIZER_CHECK_INTERVAL: Duration = Duration::from_secs(120);
/// What has been recognised is kept up to this size on disk.
const READING_CACHE_BYTES: u64 = 2 << 30;
/// Version of what the index holds; see `upgrade_index`.
const INDEX_FORMAT: u32 = 2;

#[derive(Debug)]
pub enum EngineError {
    Io(io::Error),
    Content(ContentError),
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EngineError::Io(e) => write!(f, "{e}"),
            EngineError::Content(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for EngineError {}

impl From<io::Error> for EngineError {
    fn from(e: io::Error) -> Self {
        EngineError::Io(e)
    }
}

impl From<ContentError> for EngineError {
    fn from(e: ContentError) -> Self {
        EngineError::Content(e)
    }
}

#[derive(Clone, Debug)]
pub struct EngineOptions {
    pub paths: DataPaths,
    /// Never modify the index (search only).
    pub read_only: bool,
    /// Executable to run as extraction worker (see [`crate::worker`]);
    /// `None` parses documents inside this process.
    pub worker_exe: Option<PathBuf>,
    /// Follow file system changes and rescan periodically. Without it the
    /// index is only brought up to date at start-up and on request.
    pub live: bool,
    /// What reads scans and pictures.
    pub recognition: Recognition,
    /// Where the file tables of volumes come from, for the folders that
    /// the configuration wants listed from them.
    pub file_tables: FileTables,
}

/// Where the file tables of volumes come from.
#[derive(Clone, Debug, Default)]
pub enum FileTables {
    /// Nowhere: folders are always gone through one by one.
    #[default]
    Off,
    /// From the volumes of this computer (Windows; nowhere elsewhere).
    /// When this program may not read a volume and a scan was asked for by
    /// the person using it, `helper` is started with the rights of an
    /// administrator, for which Windows asks; `None` never asks. See
    /// [`crate::ntfs`].
    System { helper: Option<PathBuf> },
    /// From here.
    With(Arc<dyn Volumes>),
}

impl FileTables {
    fn volumes(&self) -> Option<Arc<dyn Volumes>> {
        match self {
            FileTables::Off => None,
            #[cfg(windows)]
            FileTables::System { helper } => Some(Arc::new(crate::ntfs::windows::SystemVolumes {
                helper: helper.clone(),
            })),
            #[cfg(not(windows))]
            FileTables::System { .. } => None,
            FileTables::With(volumes) => Some(volumes.clone()),
        }
    }
}

/// Where text recognition comes from.
#[derive(Clone, Debug, Default)]
pub enum Recognition {
    /// Whatever this computer has (see [`Recognizer::detect`]).
    #[default]
    Detect,
    /// Nothing: scans and pictures stay unread.
    Off,
    /// This recogniser.
    With(Recognizer),
}

impl EngineOptions {
    /// Options for an interactive application using the default locations
    /// and its own executable as extraction worker.
    pub fn for_app() -> EngineOptions {
        EngineOptions {
            paths: DataPaths::default_locations(),
            read_only: false,
            worker_exe: std::env::current_exe().ok(),
            live: true,
            recognition: Recognition::Detect,
            file_tables: FileTables::System {
                helper: std::env::current_exe().ok(),
            },
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum WatchStatus {
    #[default]
    Off,
    Active,
    /// The system's watch limit was reached; changes in some folders are
    /// only picked up by periodic rescans.
    Limited,
}

/// A snapshot of what the engine is doing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    /// The index is owned by another running instance; this one only reads.
    pub read_only: bool,
    /// Anything in progress or queued.
    pub busy: bool,
    /// Folder currently being scanned.
    pub scanning: Option<String>,
    /// Entries seen by the scan in progress.
    pub scanned_entries: u64,
    /// Files and folders in the index.
    pub entries: usize,
    pub folders: usize,
    /// Content indexing: files waiting, done, and without extractable text.
    pub content_pending: usize,
    pub content_indexed: usize,
    pub content_failed: usize,
    /// File most recently processed by the content indexer.
    pub current_file: Option<String>,
    /// Files read by the content indexer since this engine was opened.
    pub files_read: u64,
    pub watch: WatchStatus,
    /// Configured folders that do not exist (unplugged drives, …).
    pub missing_roots: Vec<String>,
    /// Most recent extraction failures: (path, reason).
    pub recent_errors: Vec<(String, String)>,
    /// Size of the content index on disk.
    pub index_bytes: u64,
    /// The content index cannot be written to at the moment, and why.
    /// Reading contents is tried again by itself, and the files read in
    /// vain are read again.
    pub index_error: Option<String>,
    /// Text recognition.
    pub ocr: OcrStatus,
    /// Whether the most recent scan of a folder could take its list from
    /// the file table of the drive, when that is wanted.
    pub file_table: FileTableUse,
}

/// What text recognition is doing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OcrStatus {
    /// The configuration asks for it.
    pub enabled: bool,
    /// Who reads and in which languages, for people: "Tesseract 5.3.4
    /// (English)". `None`: nothing on this computer can.
    pub reader: Option<String>,
    /// Scans and pictures that have yet to be read.
    pub waiting: usize,
    /// Reading is going on right now.
    pub reading: bool,
    /// The document being read: its name, the page, and how many pages of
    /// it are to be read.
    pub current: Option<(String, u32, u32)>,
    /// Pages recognised since this engine was opened (remembered ones not
    /// counted).
    pub pages_read: u64,
}

enum Command {
    /// Rescan one root, or all of them.
    Rescan(Option<String>),
    /// The configuration changed.
    Reconfigure,
    Fs(FsEvents),
    Shutdown,
}

struct Shared {
    paths: DataPaths,
    config: RwLock<Config>,
    table: RwLock<FileTable>,
    content: ContentIndex,
    writable: bool,
    status: Mutex<Status>,
    activity: Activity,
    /// Bumped whenever search results may have changed.
    changes: AtomicU64,
    /// What was opened (see [`crate::usage`]); read when it is first asked
    /// for, which a program that never asks — the command line tool —
    /// never pays for. Taken after the table, never before it.
    usage: Mutex<Option<Usage>>,
}

/// Whether the engine is busy: what `Engine::wait_idle` waits for.
struct Activity {
    state: Mutex<ActivityState>,
    changed: Condvar,
}

#[derive(Default)]
struct ActivityState {
    /// The coordinator has work in progress, or a command is on its way to
    /// it.
    busy: bool,
    /// Commands that were sent to the coordinator and that it has not
    /// applied yet. Its own view of being busy cannot include them, so
    /// without this count it could report "idle" over a queued command.
    pending: usize,
    /// The coordinator has stopped: nothing is going to happen any more.
    stopped: bool,
}

impl Activity {
    fn new(busy: bool) -> Activity {
        Activity {
            state: Mutex::new(ActivityState {
                busy,
                ..Default::default()
            }),
            changed: Condvar::new(),
        }
    }

    /// Announces a command for the coordinator, before it is sent. Returns
    /// false when the coordinator has stopped and nobody would handle it.
    fn command_sent(&self) -> bool {
        let mut state = self.state.lock();
        if state.stopped {
            return false;
        }
        state.pending += 1;
        if !state.busy {
            state.busy = true;
            self.changed.notify_all();
        }
        true
    }

    /// The coordinator has applied a command: from now on its own state
    /// shows the work that the command caused.
    fn command_applied(&self) {
        let mut state = self.state.lock();
        state.pending = state.pending.saturating_sub(1);
    }

    /// Called by the coordinator with whether it has work in progress.
    fn set_working(&self, working: bool) {
        let mut state = self.state.lock();
        let busy = !state.stopped && (working || state.pending > 0);
        if state.busy != busy {
            state.busy = busy;
            self.changed.notify_all();
        }
    }

    /// The coordinator has stopped, or is about to.
    fn stopped(&self) {
        let mut state = self.state.lock();
        state.stopped = true;
        state.pending = 0;
        if state.busy {
            state.busy = false;
            self.changed.notify_all();
        }
    }

    /// Blocks while busy. Returns `false` on timeout.
    fn wait_idle(&self, timeout: Option<Duration>) -> bool {
        let deadline = timeout.map(|t| Instant::now() + t);
        let mut state = self.state.lock();
        while state.busy {
            match deadline {
                Some(deadline) => {
                    if self.changed.wait_until(&mut state, deadline).timed_out() {
                        return !state.busy;
                    }
                }
                None => self.changed.wait(&mut state),
            }
        }
        true
    }
}

impl Shared {
    fn changed(&self) {
        self.changes.fetch_add(1, Ordering::Relaxed);
    }

    /// Work with the record of what was opened. `table` is the table as
    /// the caller holds it.
    fn with_usage<R>(&self, table: &FileTable, work: impl FnOnce(&mut Usage) -> R) -> R {
        let mut slot = self.usage.lock();
        let usage = slot.get_or_insert_with(|| {
            let mut usage = Usage::load(&self.paths.usage_file());
            // The index may have been built anew since the record was
            // written.
            usage.repair(table);
            usage
        });
        work(usage)
    }

    /// The table has other rows than before, or is another table: find the
    /// files of the record in it again. Nothing to do for a record that
    /// nobody has asked for yet.
    fn usage_follows_table(&self, replaced: bool) {
        let table = self.table.read();
        if let Some(usage) = self.usage.lock().as_mut() {
            if replaced {
                usage.table_replaced();
            }
            let found = usage.repair(&table);
            if found > 0 {
                log::debug!("{found} opened files found again in the index");
            }
        }
    }
}

pub struct Engine {
    shared: Arc<Shared>,
    commands: Option<Sender<Command>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Engine {
    pub fn open(options: EngineOptions) -> Result<Engine, EngineError> {
        let paths = options.paths.clone();
        std::fs::create_dir_all(&paths.data_dir)?;
        let config = Config::load(&paths.config_file);
        let content = ContentIndex::open(&paths.content_dir())?;
        let mut writable = !options.read_only;
        if writable {
            let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
            let threads = (cores / 2).clamp(1, 4);
            match content.begin_write(threads, threads * (48 << 20)) {
                Ok(()) => {}
                Err(ContentError::Locked) => {
                    log::info!("index is in use by another instance; opening read-only");
                    writable = false;
                }
                Err(e) => return Err(e.into()),
            }
        }
        let (mut table, loaded) = match FileTable::load(&paths.table_file()) {
            Ok(table) => (table, true),
            Err(e) => {
                if e.kind() != io::ErrorKind::NotFound {
                    log::warn!("file table unusable ({e}); rebuilding the index");
                }
                (FileTable::new(), false)
            }
        };
        if writable {
            if !loaded && content.num_docs() > 0 {
                // Without the table the ids in the content index mean nothing.
                content.clear()?;
            }
            if loaded && content.is_fresh() {
                table.reset_content_states();
            }
            upgrade_index(&paths, &mut table, loaded);
        }
        let shared = Arc::new(Shared {
            paths,
            config: RwLock::new(config),
            table: RwLock::new(table),
            content,
            writable,
            status: Mutex::new(Status {
                read_only: !writable,
                busy: writable,
                ..Default::default()
            }),
            activity: Activity::new(writable),
            changes: AtomicU64::new(0),
            usage: Mutex::new(None),
        });
        let mut engine = Engine {
            shared: shared.clone(),
            commands: None,
            thread: Mutex::new(None),
        };
        if writable {
            let (tx, rx) = unbounded();
            let coordinator = Coordinator::new(shared, rx, tx.clone(), &options, loaded);
            let handle = std::thread::Builder::new()
                .name("coordinator".into())
                .spawn(move || coordinator.run())?;
            engine.commands = Some(tx);
            *engine.thread.lock() = Some(handle);
        } else {
            publish_counts(&shared);
        }
        Ok(engine)
    }

    pub fn paths(&self) -> &DataPaths {
        &self.shared.paths
    }

    pub fn is_read_only(&self) -> bool {
        !self.shared.writable
    }

    pub fn config(&self) -> Config {
        self.shared.config.read().clone()
    }

    fn send(&self, command: Command) {
        if let Some(tx) = &self.commands {
            if self.shared.activity.command_sent() && tx.send(command).is_err() {
                // The coordinator is gone without having said so.
                self.shared.activity.stopped();
            }
        }
    }

    /// Replace the configuration, persist it and bring the index in line.
    pub fn set_config(&self, mut config: Config) -> io::Result<()> {
        config.normalize();
        self.ensure_writable()?;
        config.save(&self.shared.paths.config_file)?;
        *self.shared.config.write() = config;
        self.send(Command::Reconfigure);
        Ok(())
    }

    fn ensure_writable(&self) -> io::Result<()> {
        if self.shared.writable {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "another running instance of Anything owns the index",
            ))
        }
    }

    /// Add a folder to the index. Returns its normalised path.
    pub fn add_root(&self, path: &str) -> io::Result<String> {
        self.ensure_writable()?;
        let root = normalize_root(path)?;
        let mut config = self.config();
        if !config.roots.contains(&root) {
            config.roots.push(root.clone());
            self.set_config(config)?;
        }
        Ok(root)
    }

    pub fn remove_root(&self, path: &str) -> io::Result<()> {
        let mut config = self.config();
        let normalized = normalize_root(path).unwrap_or_else(|_| path.to_string());
        config.roots.retain(|r| *r != normalized && r != path);
        self.set_config(config)
    }

    /// Leave a folder out of the index, with everything in it: what is
    /// indexed of it goes, and nothing in it is found from then on.
    /// Returns its normalised path.
    pub fn exclude_folder(&self, path: &str) -> io::Result<String> {
        self.ensure_writable()?;
        let folder = normalize_excluded_folder(path)?;
        let mut config = self.config();
        if let Some(why) = config.why_not_excluded(&folder) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, why));
        }
        if !config.excluded_folders.contains(&folder) {
            config.excluded_folders.push(folder.clone());
            self.set_config(config)?;
        }
        Ok(folder)
    }

    /// Index a folder again that was left out. Returns whether it was.
    pub fn include_folder(&self, path: &str) -> io::Result<bool> {
        let mut config = self.config();
        let normalized = normalize_excluded_folder(path).unwrap_or_else(|_| path.to_string());
        let before = config.excluded_folders.len();
        config
            .excluded_folders
            .retain(|folder| *folder != normalized && folder != path);
        if config.excluded_folders.len() == before {
            return Ok(false);
        }
        self.set_config(config)?;
        Ok(true)
    }

    /// Rescan all indexed folders now.
    pub fn rescan(&self) {
        self.send(Command::Rescan(None));
    }

    /// The files at these paths were created, changed or deleted, and the
    /// caller knows it: by its own doing, as when it moved them to the
    /// trash. Their folders are looked at again right away, whether the
    /// file system is being watched or not. Nothing happens in an engine
    /// that does not own the index: its owner sees to the index.
    pub fn paths_changed(&self, paths: Vec<PathBuf>) {
        if let Some(tx) = &self.commands {
            // As from the watcher: no answer is waited for.
            let _ = tx.send(Command::Fs(FsEvents {
                paths,
                rescan: false,
            }));
        }
    }

    /// For tests: makes writing to the content index fail.
    #[doc(hidden)]
    pub fn content_faults(&self) -> &crate::indexdir::Faults {
        self.shared.content.faults()
    }

    pub fn status(&self) -> Status {
        self.shared.status.lock().clone()
    }

    /// A counter that changes whenever the searchable data changed.
    pub fn change_count(&self) -> u64 {
        self.shared.changes.load(Ordering::Relaxed)
    }

    /// Block until scanning and indexing are finished. Returns `false` on
    /// timeout.
    pub fn wait_idle(&self, timeout: Option<Duration>) -> bool {
        self.shared.activity.wait_idle(timeout)
    }

    pub fn search(
        &self,
        request: &SearchRequest,
        cancel: &AtomicBool,
    ) -> Result<SearchResults, SearchError> {
        let table = self.shared.table.read();
        let now = Now::system();
        let used = if request.options.favor_used && request.sort == SortKey::Relevance {
            Some(
                self.shared
                    .with_usage(&table, |usage| usage.rows(&table, now.unix_secs)),
            )
        } else {
            None
        };
        search::search_favoring(
            &table,
            Some(&self.shared.content),
            request,
            used.as_deref().unwrap_or(&[]),
            now,
            cancel,
        )
    }

    /// The user chose these entries from the results: opened them, had
    /// them shown in their folder, took them elsewhere. Searches that ask
    /// for it (`SearchOptions::favor_used`) list them higher from now on.
    /// The record is written to disk at once; entries that are no longer
    /// in the index are passed over.
    pub fn record_use(&self, ids: &[u64]) -> io::Result<()> {
        let now = Now::system().unix_secs;
        let table = self.shared.table.read();
        let file = self.shared.paths.usage_file();
        self.shared.with_usage(&table, |usage| {
            let mut recorded = false;
            for &id in ids {
                if let Some(row) = table.index_of_id(id) {
                    usage.record(&table.path(row), Some(id), now);
                    recorded = true;
                }
            }
            if recorded {
                usage.save(&file)
            } else {
                Ok(())
            }
        })
    }

    /// How many files the record of what was opened holds.
    pub fn used_count(&self) -> usize {
        let table = self.shared.table.read();
        self.shared.with_usage(&table, |usage| usage.len())
    }

    /// Forget what was opened, in memory and on disk.
    pub fn forget_uses(&self) -> io::Result<()> {
        let table = self.shared.table.read();
        self.shared.with_usage(&table, |usage| usage.clear());
        match std::fs::remove_file(self.shared.paths.usage_file()) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// "Did you mean …?" for a search that found little: `found` results,
    /// as typed (see [`search::suggest`]). Not for searches that were
    /// corrected already.
    pub fn suggest(
        &self,
        request: &SearchRequest,
        found: usize,
        cancel: &AtomicBool,
    ) -> Option<Suggestion> {
        let table = self.shared.table.read();
        search::suggest(
            &table,
            Some(&self.shared.content),
            request,
            found,
            Now::system(),
            cancel,
        )
    }

    /// Details of an entry, by id. `None` if it no longer exists.
    pub fn entry(&self, id: u64) -> Option<EntryInfo> {
        let table = self.shared.table.read();
        table.index_of_id(id).map(|idx| table.info(idx))
    }

    pub fn entries(&self, ids: &[u64]) -> Vec<Option<EntryInfo>> {
        let table = self.shared.table.read();
        ids.iter()
            .map(|&id| table.index_of_id(id).map(|idx| table.info(idx)))
            .collect()
    }

    /// A one-line excerpt of the document showing the query's matches.
    pub fn snippet(&self, plan: &ContentPlan, id: u64, max_bytes: usize) -> Option<Snippet> {
        search::snippet(&self.shared.content, plan, id, max_bytes)
            .ok()
            .flatten()
    }

    /// The indexed text of a document with the query's matches located.
    pub fn preview(
        &self,
        plan: &ContentPlan,
        id: u64,
        max_bytes: usize,
        max_matches: usize,
    ) -> Option<Preview> {
        search::preview(&self.shared.content, plan, id, max_bytes, max_matches)
            .ok()
            .flatten()
    }

    /// The words that were recognised on a scanned page (counted from 0)
    /// of a file, and where on the page they are. `None` for a page that
    /// has not been read.
    pub fn recognized_page(&self, path: &Path, page: u32) -> Option<PageText> {
        Cache::new(self.shared.paths.reading_cache_dir()).find_page(path, page)
    }

    /// Pick up changes written by the instance that owns the index
    /// (read-only engines only).
    pub fn reload(&self) -> Result<(), EngineError> {
        if self.shared.writable {
            return Ok(());
        }
        self.shared.content.reload()?;
        if let Ok(table) = FileTable::load(&self.shared.paths.table_file()) {
            *self.shared.table.write() = table;
            self.shared.usage_follows_table(true);
        }
        publish_counts(&self.shared);
        self.shared.changed();
        Ok(())
    }

    /// Stop background work and flush everything to disk.
    pub fn shutdown(&self) {
        if let Some(tx) = &self.commands {
            let _ = tx.send(Command::Shutdown);
        }
        if let Some(handle) = self.thread.lock().take() {
            let _ = handle.join();
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Bring an index written by an earlier version up to date.
///
/// Format 2 keeps the pages of a PDF apart and knows which of them are
/// scans; an index from before reads its PDFs once more to find out.
fn upgrade_index(paths: &DataPaths, table: &mut FileTable, loaded: bool) {
    let marker = paths.data_dir.join("index-format");
    let found: u32 = std::fs::read_to_string(&marker)
        .ok()
        .and_then(|text| text.trim().parse().ok())
        // An index without the note is from before there was one.
        .unwrap_or(1);
    if found >= INDEX_FORMAT {
        return;
    }
    if loaded && found < 2 {
        let again = table.requeue_kind(ContentKind::Pdf);
        if again > 0 {
            log::info!("index from an earlier version: reading {again} PDF files again");
            // The note must not outlive a crash that the table does not.
            if let Err(e) = table.save(&paths.table_file()) {
                log::warn!("cannot save the file table: {e}");
                return;
            }
        }
    }
    if let Err(e) = std::fs::write(&marker, format!("{INDEX_FORMAT}\n")) {
        log::warn!("cannot write {}: {e}", marker.display());
    }
}

fn publish_counts(shared: &Shared) {
    let (entries, folders, counts) = {
        let table = shared.table.read();
        (
            table.live_count(),
            table.dir_count(),
            table.content_counts(),
        )
    };
    let mut status = shared.status.lock();
    status.entries = entries;
    status.folders = folders;
    status.content_pending = counts.pending;
    status.content_indexed = counts.indexed;
    status.content_failed = counts.failed;
    status.ocr.waiting = counts.unread;
    status.index_bytes = shared.content.disk_usage();
}

// ---------------------------------------------------------------------------
// Coordinator
// ---------------------------------------------------------------------------

#[derive(Debug, PartialEq, Eq)]
enum ScanTask {
    /// Full scan of a root; entries that are gone are removed at the end.
    Root {
        path: String,
        /// The person using the program asked for it, and may be asked
        /// for what it takes.
        may_ask: bool,
    },
    /// Scan of directories that are new to the table.
    Subtrees(Vec<String>),
}

struct ActiveScan {
    label: String,
    /// Root directory index for full scans.
    root: Option<u32>,
    listings: Receiver<Listing>,
    cancel: Arc<AtomicBool>,
    /// Directories that could not be read; their known contents are kept.
    failed_dirs: Vec<String>,
    entries: u64,
}

struct Job {
    id: u64,
    path: PathBuf,
    name: String,
    dir: String,
    kind: ContentKind,
    size: u64,
    mtime: i64,
}

struct JobResult {
    job: Job,
    outcome: Outcome,
}

/// What a pool thread made of a job.
enum Outcome {
    /// From the first lane: what the document says, and which of its pages
    /// only text recognition can read.
    Text(Result<Extracted, ExtractError>),
    /// From the second lane: the document with its scanned pages read.
    Read(Result<Reading, ExtractError>),
    /// Reading was called off (its pool is being stopped). The job remains
    /// to be done.
    CalledOff,
    /// The recogniser itself does not work. The job remains to be done.
    NoReader(String),
}

struct Reading {
    /// The document's own text with the recognised pages filled in.
    text: String,
    /// What went wrong on the way, if something did.
    problem: Option<String>,
}

struct Pool {
    jobs: Sender<Job>,
    results: Receiver<JobResult>,
    threads: usize,
}

/// Who reads, and how: shared by the threads of a [`ReaderPool`].
struct Reader {
    recognizer: Recognizer,
    languages: Vec<String>,
    /// Names the recogniser and the languages (see [`Recognizer::id`]).
    id: String,
    /// At most this many pages of a document are read; 0 is no limit.
    max_pages: u32,
    cache: Cache,
    /// Set when the pool is stopped: stop at the next page.
    called_off: AtomicBool,
    progress: Arc<Progress>,
}

/// How reading is getting on; outlives the pools.
#[derive(Default)]
struct Progress {
    /// The document being read: name, page, pages to read.
    current: Mutex<Option<(String, u32, u32)>>,
    pages_read: AtomicU64,
    /// Counts the changes of `current`.
    steps: AtomicU64,
}

struct ReaderPool {
    jobs: Sender<Job>,
    results: Receiver<JobResult>,
    threads: usize,
    reader: Arc<Reader>,
}

/// A content state to apply once the commit containing the document is done.
struct Mark {
    id: u64,
    size: u64,
    mtime: i64,
    /// The state the entry was in when the job was done; if it is in
    /// another by now, the mark is void.
    from: ContentState,
    state: ContentState,
    /// From the second lane.
    read: bool,
}

struct Coordinator {
    shared: Arc<Shared>,
    commands: Receiver<Command>,
    /// Handed to the file watcher callback.
    command_tx: Sender<Command>,
    worker_exe: Option<PathBuf>,
    live: bool,
    table_loaded: bool,

    config: Config,
    excluder: Arc<Excluder>,
    walk_options: WalkOptions,

    scan_queue: VecDeque<ScanTask>,
    scan: Option<ActiveScan>,
    last_full_scan: Instant,
    missing_roots: Vec<String>,

    watcher: Option<Arc<Mutex<FsWatcher>>>,
    dirty: HashSet<String>,
    dirty_since: Option<Instant>,

    /// File tables to list folders from, where there are any.
    tables: Option<Arc<TableScans>>,
    /// Folders in which something changed while a file table was in use.
    /// A table shows a volume as it was when it was read; what has changed
    /// since is looked at once more when the scans are over.
    changed_meanwhile: HashSet<String>,

    pool: Option<Pool>,
    queue: VecDeque<Job>,
    in_flight: HashSet<u64>,
    need_refill: bool,
    refill_at: Option<Instant>,
    /// Writing to the content index failed; nothing is read until writing
    /// has been started again (`mend_index`).
    content_broken: bool,
    /// Why, for people.
    index_error: Option<String>,
    /// Failures in a row, without a commit in between.
    index_failures: u32,
    index_retry_at: Option<Instant>,

    /// The second lane: text recognition.
    recognition: Recognition,
    recognizer: Option<Recognizer>,
    recognizer_checked: Instant,
    readers: Option<ReaderPool>,
    reading_queue: VecDeque<Job>,
    being_read: HashSet<u64>,
    /// Something may have joined the documents to read.
    need_reading_refill: bool,
    /// The last refill left documents for the next.
    reading_backlog: bool,
    reading_refill_at: Option<Instant>,
    progress: Arc<Progress>,
    progress_seen: u64,
    /// Who reads, for people.
    reader_name: Option<String>,
    /// How many of `marks` are from the second lane.
    read_marks: usize,

    marks: Vec<Mark>,
    /// Ids in `marks`: extracted, waiting for the next commit. Their table
    /// entries are still `Pending` and must not be queued again.
    awaiting_commit: HashSet<u64>,
    files_read: u64,
    deletes_pending: bool,
    uncommitted_bytes: usize,
    last_commit: Instant,
    commit_interval: Duration,

    table_dirty: bool,
    last_table_save: Instant,
    saved_next_id: Option<u64>,

    current_file: Option<String>,
    recent_errors: VecDeque<(String, String)>,
    last_status: Instant,
    status_dirty: bool,
    /// Publish the status in this round, however recent the last one is.
    publish_now: bool,
    was_busy: bool,
}

fn spawn_pool(threads: usize, worker_exe: Option<PathBuf>) -> Pool {
    let (job_tx, job_rx) = bounded::<Job>(threads * 2);
    let (result_tx, result_rx) = bounded::<JobResult>(threads * 2);
    for i in 0..threads {
        let job_rx = job_rx.clone();
        let result_tx = result_tx.clone();
        let exe = worker_exe.clone();
        let spawned = std::thread::Builder::new()
            .name(format!("extract-{i}"))
            // Room for in-process parsing of deeply nested documents.
            .stack_size(64 << 20)
            .spawn(move || {
                let mut extractor = Extractor::new(exe);
                let options = ExtractOptions::default();
                for job in job_rx {
                    let outcome = Outcome::Text(
                        extractor.extract_document(&job.path, job.kind, &options, job.size),
                    );
                    if result_tx.send(JobResult { job, outcome }).is_err() {
                        break;
                    }
                }
            });
        if let Err(e) = spawned {
            log::error!("cannot start extraction thread: {e}");
        }
    }
    Pool {
        jobs: job_tx,
        results: result_rx,
        threads,
    }
}

fn spawn_readers(threads: usize, worker_exe: Option<PathBuf>, reader: Arc<Reader>) -> ReaderPool {
    // Hardly any buffer: what waits in it can no longer be overtaken by a
    // newer document.
    let (job_tx, job_rx) = bounded::<Job>(1);
    let (result_tx, result_rx) = bounded::<JobResult>(threads * 2);
    for i in 0..threads {
        let job_rx = job_rx.clone();
        let result_tx = result_tx.clone();
        let exe = worker_exe.clone();
        let reader = reader.clone();
        let spawned = std::thread::Builder::new()
            .name(format!("read-{i}"))
            // Room for drawing pages in-process.
            .stack_size(64 << 20)
            .spawn(move || {
                let mut extractor = Extractor::new(exe);
                for job in job_rx {
                    let outcome = if reader.called_off.load(Ordering::Relaxed) {
                        Outcome::CalledOff
                    } else {
                        read_document(&reader, &mut extractor, &job)
                    };
                    if result_tx.send(JobResult { job, outcome }).is_err() {
                        break;
                    }
                }
            });
        if let Err(e) = spawned {
            log::error!("cannot start a text recognition thread: {e}");
        }
    }
    ReaderPool {
        jobs: job_tx,
        results: result_rx,
        threads,
        reader,
    }
}

/// Read the scanned pages of a document (or a picture) and put them where
/// they belong in its text.
fn read_document(reader: &Reader, extractor: &mut Extractor, job: &Job) -> Outcome {
    let options = ExtractOptions::default();
    // What the document says by itself, and what is left to read.
    let (mut pages, mut wanted) = if job.kind == ContentKind::Image {
        (Pages::default(), vec![0])
    } else {
        match extractor.extract_document(&job.path, job.kind, &options, job.size) {
            Ok(document) => (Pages::of(&document.text), document.scanned_pages),
            Err(e) => return Outcome::Read(Err(e)),
        }
    };
    let limit = match reader.max_pages {
        0 => usize::MAX,
        limit => limit as usize,
    };
    let key = match Key::for_file(&job.path, &reader.id) {
        Ok(key) => key,
        Err(e) => return Outcome::Read(Err(e.into())),
    };
    let known = reader.cache.load(&key);
    if let (ContentKind::Image, Some(count)) = (job.kind, known.count) {
        // A fax or a scan of several sheets in one file, met before.
        wanted = (0..count.max(1)).collect();
    }
    let mut problem = None;
    let (mut read, mut failed) = (0usize, 0usize);
    let mut next = 0;
    while next < wanted.len().min(limit) {
        if reader.called_off.load(Ordering::Relaxed) {
            return Outcome::CalledOff;
        }
        let page = wanted[next];
        *reader.progress.current.lock() = Some((
            job.name.clone(),
            next as u32 + 1,
            wanted.len().min(limit) as u32,
        ));
        reader.progress.steps.fetch_add(1, Ordering::Relaxed);
        let words = match known.pages.get(&page) {
            Some(words) => Some(words.clone()),
            None => {
                match extractor.recognize(&job.path, page, &reader.recognizer, &reader.languages) {
                    Ok(result) => {
                        if job.kind == ContentKind::Image && next == 0 && result.pages > 1 {
                            // A fax or a scan of several sheets in one file.
                            wanted = (0..result.pages).collect();
                        }
                        if let Err(e) =
                            reader
                                .cache
                                .add_page(&key, page, result.pages, &result.text)
                        {
                            log::debug!("cannot remember what was read: {e}");
                        }
                        reader.progress.pages_read.fetch_add(1, Ordering::Relaxed);
                        Some(result.text)
                    }
                    Err(ExtractError::Unavailable(message)) => return Outcome::NoReader(message),
                    // The file is gone, or cannot be opened.
                    Err(ExtractError::Io(e)) => return Outcome::Read(Err(ExtractError::Io(e))),
                    Err(e) => {
                        failed += 1;
                        problem = Some(format!("page {}: {e}", page + 1));
                        None
                    }
                }
            }
        };
        if let Some(words) = words {
            read += 1;
            pages.fill(page, &words.text());
        }
        next += 1;
    }
    let text = pages.into_text(options.max_text_bytes);
    if read == 0 && failed > 0 && text.trim().is_empty() {
        return Outcome::Read(Err(ExtractError::Parse(problem.unwrap_or_default())));
    }
    if problem.is_none() && wanted.len() > limit {
        problem = Some(format!(
            "only the first {limit} of {} scanned pages were read (the limit is in the settings)",
            wanted.len()
        ));
    }
    Outcome::Read(Ok(Reading { text, problem }))
}

/// The state in which an entry of this kind waits for text recognition.
fn awaiting_state(kind: ContentKind) -> ContentState {
    if kind == ContentKind::Image {
        // Pictures have no text of their own to extract first.
        ContentState::Pending
    } else {
        ContentState::Scanned
    }
}

/// Cheap documents first, then the slow formats; newest first within a class.
fn job_class(kind: ContentKind) -> u8 {
    match kind {
        ContentKind::Text | ContentKind::Html => 0,
        ContentKind::Pdf | ContentKind::Epub => 2,
        _ => 1,
    }
}

impl Coordinator {
    fn new(
        shared: Arc<Shared>,
        commands: Receiver<Command>,
        command_tx: Sender<Command>,
        options: &EngineOptions,
        table_loaded: bool,
    ) -> Coordinator {
        let config = shared.config.read().clone();
        let now = Instant::now();
        Coordinator {
            excluder: Arc::new(Excluder::new(&[], &[])),
            walk_options: WalkOptions::from_config(&config),
            config: Config {
                // Force the first `apply_config` to see every root as new.
                roots: Vec::new(),
                ..config
            },
            shared,
            commands,
            command_tx,
            worker_exe: options.worker_exe.clone(),
            live: options.live,
            table_loaded,
            scan_queue: VecDeque::new(),
            scan: None,
            last_full_scan: now,
            missing_roots: Vec::new(),
            watcher: None,
            dirty: HashSet::new(),
            dirty_since: None,
            tables: options
                .file_tables
                .volumes()
                .map(|volumes| Arc::new(TableScans::new(volumes))),
            changed_meanwhile: HashSet::new(),
            pool: None,
            queue: VecDeque::new(),
            in_flight: HashSet::new(),
            need_refill: true,
            refill_at: None,
            content_broken: false,
            index_error: None,
            index_failures: 0,
            index_retry_at: None,
            recognition: options.recognition.clone(),
            recognizer: None,
            recognizer_checked: now,
            readers: None,
            reading_queue: VecDeque::new(),
            being_read: HashSet::new(),
            need_reading_refill: true,
            reading_backlog: false,
            reading_refill_at: None,
            progress: Arc::new(Progress::default()),
            progress_seen: 0,
            reader_name: None,
            read_marks: 0,
            marks: Vec::new(),
            awaiting_commit: HashSet::new(),
            files_read: 0,
            deletes_pending: false,
            uncommitted_bytes: 0,
            last_commit: now,
            commit_interval: Duration::from_secs(2),
            table_dirty: false,
            last_table_save: now,
            saved_next_id: None,
            current_file: None,
            recent_errors: VecDeque::new(),
            last_status: now - STATUS_INTERVAL,
            status_dirty: true,
            publish_now: false,
            was_busy: true,
        }
    }

    fn run(mut self) {
        // However this thread ends, nobody may be left waiting for it.
        struct Stopped(Arc<Shared>);
        impl Drop for Stopped {
            fn drop(&mut self) {
                self.0.activity.stopped();
            }
        }
        let _stopped = Stopped(self.shared.clone());

        self.startup();
        loop {
            let never_listing = never();
            let never_result = never();
            let listings = self.scan.as_ref().map(|s| s.listings.clone());
            let results = self.pool.as_ref().map(|p| p.results.clone());
            let never_read = never();
            let readings = self.readers.as_ref().map(|p| p.results.clone());
            let wait = if self.is_indexing() {
                Duration::from_millis(50)
            } else if self.is_reading() {
                // Results wake the loop by themselves.
                Duration::from_millis(250)
            } else {
                Duration::from_millis(1000)
            };
            select! {
                recv(self.commands) -> command => match command {
                    Ok(Command::Shutdown) | Err(_) => break,
                    Ok(command) => {
                        if self.handle_commands(command) {
                            break;
                        }
                    }
                },
                recv(listings.as_ref().unwrap_or(&never_listing)) -> listing => match listing {
                    Ok(first) => self.apply_listings(first),
                    Err(_) => self.finish_scan(),
                },
                recv(results.as_ref().unwrap_or(&never_result)) -> result => {
                    if let Ok(result) = result {
                        self.handle_results(result);
                    }
                },
                recv(readings.as_ref().unwrap_or(&never_read)) -> result => {
                    if let Ok(result) = result {
                        self.handle_result(result);
                        self.status_dirty = true;
                    }
                },
                default(wait) => {}
            }
            self.housekeeping();
        }
        self.shutdown();
    }

    /// Scanning, or the first lane at work: everything but text
    /// recognition, which can go on for hours.
    fn is_indexing(&self) -> bool {
        self.scan.is_some()
            || !self.scan_queue.is_empty()
            || !self.dirty.is_empty()
            || !self.queue.is_empty()
            || !self.in_flight.is_empty()
            || (self.need_refill && !self.content_broken && self.config.index_contents)
            || self.marks.len() > self.read_marks
            || self.deletes_pending
    }

    /// Text recognition at work.
    fn is_reading(&self) -> bool {
        self.reading_ahead() || self.read_marks > 0
    }

    /// There are, or may be, documents left for text recognition.
    fn reading_ahead(&self) -> bool {
        self.readers.is_some()
            && !self.content_broken
            && (self.need_reading_refill
                || self.reading_backlog
                || !self.reading_queue.is_empty()
                || !self.being_read.is_empty())
    }

    // -- start-up -------------------------------------------------------------

    fn startup(&mut self) {
        if self.table_loaded {
            self.saved_next_id = Some(self.shared.table.read().next_id());
        }
        self.reconcile_content();
        self.apply_config(false);
        // What was read long ago of files that no longer exist is thrown
        // out once the cache has grown large.
        let cache = Cache::new(self.shared.paths.reading_cache_dir());
        let tidy = std::thread::Builder::new()
            .name("tidy".into())
            .spawn(move || {
                let removed = cache.prune(READING_CACHE_BYTES);
                if removed > 0 {
                    log::info!("text recognition cache: {removed} old entries removed");
                }
            });
        if let Err(e) = tidy {
            log::debug!("cannot start the tidying thread: {e}");
        }
    }

    /// Drop documents without a matching entry and re-queue entries whose
    /// document is missing (see the module documentation).
    fn reconcile_content(&mut self) {
        let mut doc_ids = match self.shared.content.all_ids() {
            Ok(ids) => ids,
            Err(e) => {
                log::error!("cannot read the content index: {e}");
                return;
            }
        };
        doc_ids.sort_unstable();
        let mut orphans = Vec::new();
        let mut requeued = 0usize;
        {
            let mut table = self.shared.table.write();
            for &id in &doc_ids {
                let keep = table
                    .index_of_id(id)
                    .is_some_and(|idx| table.kind(idx).is_some());
                if !keep {
                    orphans.push(id);
                }
            }
            for idx in 0..table.len() as u32 {
                if table.is_live(idx)
                    && table.content_state(idx) == ContentState::Indexed
                    && doc_ids.binary_search(&table.id(idx)).is_err()
                {
                    table.set_content_state(idx, ContentState::Pending);
                    requeued += 1;
                }
            }
        }
        if !orphans.is_empty() || requeued > 0 {
            log::info!(
                "index reconciliation: {} stale documents removed, {requeued} files queued again",
                orphans.len()
            );
        }
        self.delete_docs(orphans);
        if requeued > 0 {
            self.table_dirty = true;
            self.work_arrived();
        }
    }

    /// Entries may have joined those waiting for either lane.
    fn work_arrived(&mut self) {
        self.need_refill = true;
        self.need_reading_refill = true;
    }

    // -- configuration --------------------------------------------------------

    /// `asked`: the person using the program changed the configuration
    /// just now.
    fn apply_config(&mut self, asked: bool) {
        let new = self.shared.config.read().clone();
        let old = std::mem::replace(&mut self.config, new.clone());
        let config_dir = self
            .shared
            .paths
            .config_file
            .parent()
            .map(Path::to_path_buf);
        let mut always: Vec<&Path> = vec![&self.shared.paths.data_dir];
        if let Some(dir) = &config_dir {
            always.push(dir);
        }
        self.excluder = Arc::new(Excluder::for_config(&new, &always));
        self.walk_options = WalkOptions::from_config(&new);

        let policy_changed = old.exclude != new.exclude
            || old.excluded_folders != new.excluded_folders
            || old.index_hidden != new.index_hidden
            || old.index_contents != new.index_contents
            || old.index_unknown_as_text != new.index_unknown_as_text
            || old.reads_pictures() != new.reads_pictures()
            || old.max_file_size_mb != new.max_file_size_mb;
        let roots_removed = old.roots.iter().any(|r| !new.roots.contains(r));

        if policy_changed || roots_removed {
            // Whatever is being scanned was started under the old rules.
            if let Some(scan) = self.scan.take() {
                scan.cancel.store(true, Ordering::Relaxed);
            }
            self.scan_queue.clear();
        }

        // Watching.
        let want_watch = self.live && new.watch;
        if !want_watch {
            self.watcher = None;
        } else if self.watcher.is_none() {
            let tx = self.command_tx.clone();
            match FsWatcher::new(move |events| {
                let _ = tx.send(Command::Fs(events));
            }) {
                Ok(watcher) => self.watcher = Some(Arc::new(Mutex::new(watcher))),
                Err(e) => log::warn!("file watching unavailable: {e}"),
            }
        }

        // Roots that are no longer configured disappear from the index.
        let mut removed_docs = Vec::new();
        {
            let mut table = self.shared.table.write();
            let known: Vec<String> = table
                .roots()
                .into_iter()
                .map(|d| table.dirs()[d as usize].path.to_string())
                .collect();
            for root in known {
                if new.roots.contains(&root) {
                    continue;
                }
                if let Some(watcher) = &self.watcher {
                    let mut watcher = watcher.lock();
                    if PER_DIRECTORY {
                        for dir in table.dirs().iter().filter(|d| !d.deleted) {
                            if path_is_within(&dir.path, &root) {
                                watcher.unwatch(&dir.path);
                            }
                        }
                    } else {
                        watcher.unwatch(&root);
                    }
                }
                table.remove_root(&root, &mut removed_docs);
                self.table_dirty = true;
            }
        }
        self.delete_docs(removed_docs);
        self.dirty
            .retain(|dir| new.roots.iter().any(|r| path_is_within(dir, r)));

        for root in &new.roots {
            let is_new = !old.roots.contains(root);
            if is_new {
                if let Some(watcher) = &self.watcher {
                    watcher.lock().watch_root(root);
                }
            }
            if is_new || policy_changed || roots_removed {
                self.queue_root(root.clone(), asked);
            }
        }
        if !new.ntfs_fast_scan {
            if let Some(tables) = &self.tables {
                tables.forget();
            }
        }

        // Extraction threads.
        let threads = new.effective_content_threads();
        if !new.index_contents {
            self.stop_pool();
        } else if self.pool.as_ref().is_none_or(|p| p.threads != threads) {
            self.stop_pool();
            self.pool = Some(spawn_pool(threads, self.worker_exe.clone()));
            self.need_refill = true;
        }
        self.setup_recognition();
        self.shared.changed();
        self.status_dirty = true;
    }

    fn stop_pool(&mut self) {
        // Dropping the job sender lets the threads finish their current
        // document and exit; unfinished jobs are queued again later.
        self.pool = None;
        self.queue.clear();
        self.in_flight.clear();
    }

    /// Find the recogniser and start, restart or stop the reading threads
    /// as the configuration wants them.
    fn setup_recognition(&mut self) {
        self.recognizer_checked = Instant::now();
        if !(self.config.index_contents && self.config.ocr) {
            self.recognizer = None;
            self.reader_name = None;
            self.stop_readers();
            return;
        }
        // Looked for anew each time: it may have been installed, or given
        // another language, since.
        let found = match &self.recognition {
            Recognition::Detect => Recognizer::detect(),
            Recognition::Off => None,
            Recognition::With(recognizer) => Some(recognizer.clone()),
        };
        if found != self.recognizer {
            match &found {
                Some(recognizer) => log::info!(
                    "text recognition: {} ({})",
                    recognizer.name,
                    recognizer.available.join(", ")
                ),
                None => log::info!("text recognition: nothing on this computer can do it"),
            }
            self.recognizer = found;
        }
        let Some(recognizer) = self.recognizer.clone() else {
            self.reader_name = None;
            self.stop_readers();
            return;
        };
        let languages = recognizer.languages(&self.config.ocr_languages);
        let id = recognizer.id(&languages);
        self.reader_name = Some(recognizer.describe(&languages));
        let threads = self.config.effective_ocr_threads();
        let max_pages = self.config.ocr_max_pages;
        let unchanged = self.readers.as_ref().is_some_and(|pool| {
            pool.threads == threads && pool.reader.id == id && pool.reader.max_pages == max_pages
        });
        if unchanged {
            return;
        }
        self.stop_readers();
        let cache = Cache::new(self.shared.paths.reading_cache_dir());
        if let Err(e) = cache.note_reader(&id) {
            log::warn!("text recognition cache: {e}");
        }
        let reader = Arc::new(Reader {
            recognizer,
            languages,
            id,
            max_pages,
            cache,
            called_off: AtomicBool::new(false),
            progress: self.progress.clone(),
        });
        self.readers = Some(spawn_readers(threads, self.worker_exe.clone(), reader));
        self.need_reading_refill = true;
    }

    fn stop_readers(&mut self) {
        if let Some(pool) = self.readers.take() {
            // A long document is given up at its next page; what was read
            // of it is remembered.
            pool.reader.called_off.store(true, Ordering::Relaxed);
        }
        self.reading_queue.clear();
        self.being_read.clear();
        *self.progress.current.lock() = None;
    }

    /// The recogniser stopped working under our hands.
    fn recognizer_lost(&mut self, message: &str) {
        if self.readers.is_some() {
            log::warn!("text recognition stopped working: {message}");
        }
        self.recognizer = None;
        self.reader_name = None;
        self.stop_readers();
        self.recognizer_checked = Instant::now();
        self.status_dirty = true;
    }

    /// Without a recogniser, look for one now and then: it may have been
    /// installed in the meantime.
    fn look_for_recognizer(&mut self) {
        if self.recognizer.is_some()
            || !(self.config.index_contents && self.config.ocr)
            || matches!(self.recognition, Recognition::Off)
            || self.recognizer_checked.elapsed() < RECOGNIZER_CHECK_INTERVAL
        {
            return;
        }
        if self.shared.status.lock().ocr.waiting == 0 {
            self.recognizer_checked = Instant::now();
            return;
        }
        self.setup_recognition();
        self.status_dirty = true;
    }

    fn queue_scan(&mut self, task: ScanTask) {
        if !self.scan_queue.contains(&task) {
            self.scan_queue.push_back(task);
        }
    }

    /// Queue a full scan of a root. A scan of it that waits already is not
    /// queued twice, but may ask if either may.
    fn queue_root(&mut self, path: String, may_ask: bool) {
        for task in &mut self.scan_queue {
            if let ScanTask::Root {
                path: queued,
                may_ask: queued_may_ask,
            } = task
            {
                if *queued == path {
                    *queued_may_ask |= may_ask;
                    return;
                }
            }
        }
        self.scan_queue.push_back(ScanTask::Root { path, may_ask });
    }

    /// Returns true when a shutdown was requested.
    fn handle_commands(&mut self, first: Command) -> bool {
        let mut next = Some(first);
        let mut handled = 0;
        while let Some(command) = next.take() {
            match command {
                Command::Shutdown => return true,
                Command::Reconfigure => {
                    self.apply_config(true);
                    self.command_applied();
                }
                Command::Rescan(root) => {
                    let roots = match root {
                        Some(root) => vec![root],
                        None => self.config.roots.clone(),
                    };
                    for root in roots {
                        self.queue_root(root, true);
                    }
                    self.command_applied();
                }
                Command::Fs(events) => self.note_fs_events(events),
            }
            handled += 1;
            if handled < 10_000 {
                next = self.commands.try_recv().ok();
            }
        }
        false
    }

    /// A command from `Engine::send` has been dealt with. Whoever waits for
    /// it gets a fresh status together with the news.
    fn command_applied(&mut self) {
        self.shared.activity.command_applied();
        self.publish_now = true;
    }

    // -- scanning -------------------------------------------------------------

    fn start_next_scan(&mut self) {
        while self.scan.is_none() {
            let Some(task) = self.scan_queue.pop_front() else {
                return;
            };
            let mut table_scan = None;
            let (label, root, start) = match task {
                ScanTask::Root { path, may_ask } => {
                    if !self.config.roots.contains(&path) {
                        continue;
                    }
                    if !Path::new(&path).is_dir() {
                        // An unplugged drive must not wipe its index.
                        if !self.missing_roots.contains(&path) {
                            log::warn!("indexed folder is not available: {path}");
                            self.missing_roots.push(path);
                        }
                        continue;
                    }
                    self.missing_roots.retain(|r| *r != path);
                    let root = {
                        let mut table = self.shared.table.write();
                        let root = table.ensure_root(&path);
                        table.begin_scan(root);
                        root
                    };
                    if self.config.ntfs_fast_scan {
                        table_scan = self.tables.clone().map(|tables| (tables, may_ask));
                    }
                    (path.clone(), Some(root), vec![path])
                }
                ScanTask::Subtrees(paths) => {
                    let label = paths.first().cloned().unwrap_or_default();
                    (label, None, paths)
                }
            };
            let (tx, rx) = bounded::<Listing>(512);
            let cancel = Arc::new(AtomicBool::new(false));
            let excluder = self.excluder.clone();
            let options = self.walk_options;
            let watcher = self.watcher.clone();
            let thread_cancel = cancel.clone();
            let spawned = std::thread::Builder::new()
                .name("walker".into())
                .spawn(move || {
                    let before_read = |dir: &str| {
                        if let Some(watcher) = &watcher {
                            watcher.lock().watch_dir(dir);
                        }
                    };
                    // From the file table of the drive where that is wanted
                    // and can be had; otherwise, folder by folder.
                    if let Some((tables, may_ask)) = table_scan {
                        let listed = tables.list(
                            &start[0],
                            may_ask,
                            &excluder,
                            &options,
                            &tx,
                            &thread_cancel,
                            &before_read,
                        );
                        match listed {
                            Ok(_) => return,
                            Err(why) => log::info!(
                                "{}: not from the file table ({why}), going through the folders",
                                start[0]
                            ),
                        }
                        if thread_cancel.load(Ordering::Relaxed) {
                            return;
                        }
                    }
                    walk(
                        start,
                        &excluder,
                        &options,
                        default_walk_threads(),
                        &tx,
                        &thread_cancel,
                        &before_read,
                    );
                });
            if let Err(e) = spawned {
                log::error!("cannot start scan: {e}");
                continue;
            }
            log::info!("scanning {label}");
            self.scan = Some(ActiveScan {
                label,
                root,
                listings: rx,
                cancel,
                failed_dirs: Vec::new(),
                entries: 0,
            });
            self.status_dirty = true;
        }
    }

    fn apply_listings(&mut self, first: Listing) {
        let Some(scan) = self.scan.as_mut() else {
            return;
        };
        let mut count = first.entries.len();
        let mut batch = vec![first];
        while count < APPLY_BATCH {
            match scan.listings.try_recv() {
                Ok(listing) => {
                    count += listing.entries.len();
                    batch.push(listing);
                }
                Err(_) => break,
            }
        }
        let mut removed_docs = Vec::new();
        let mut any_pending = false;
        {
            let mut table = self.shared.table.write();
            for listing in &batch {
                if let Some(kind) = listing.error {
                    if kind != io::ErrorKind::NotFound {
                        scan.failed_dirs.push(listing.dir.clone());
                    }
                    continue;
                }
                let Some(dir) = table.dir_index(&listing.dir) else {
                    continue;
                };
                for (name, meta) in &listing.entries {
                    let upsert = table.upsert(dir, name, *meta, &mut removed_docs);
                    any_pending |= meta.kind.is_some()
                        && table.content_state(upsert.index) == ContentState::Pending;
                }
            }
        }
        scan.entries += count as u64;
        self.need_refill |= any_pending;
        self.need_reading_refill |= any_pending;
        self.table_dirty = true;
        self.status_dirty = true;
        self.shared.changed();
        self.delete_docs(removed_docs);
    }

    fn finish_scan(&mut self) {
        let Some(scan) = self.scan.take() else {
            return;
        };
        let cancelled = scan.cancel.load(Ordering::Relaxed);
        let mut removed_docs = Vec::new();
        if let (Some(root), false) = (scan.root, cancelled) {
            let mut table = self.shared.table.write();
            table.mark_subtrees_seen(&scan.failed_dirs);
            let removed = table.end_scan(root, &mut removed_docs);
            log::info!(
                "scan of {} finished: {} entries seen, {removed} removed",
                scan.label,
                scan.entries
            );
        }
        self.delete_docs(removed_docs);
        self.last_full_scan = Instant::now();
        self.table_dirty = true;
        self.work_arrived();
        self.status_dirty = true;
        self.shared.changed();
        self.settle_table_scans();
        if self.scan_queue.is_empty() {
            self.save_table();
            // Files that were opened before and were not in the index, as
            // after it was deleted, may be in it now.
            self.shared.usage_follows_table(false);
        }
    }

    /// A file table shows its volume as it was when the table was read,
    /// and the listings made from it arrive long after. Folders in which
    /// something has changed in between are therefore looked at once more
    /// after every scan that a table may have served; and when no scan of
    /// a root waits any longer, the tables are let go.
    fn settle_table_scans(&mut self) {
        let Some(tables) = &self.tables else {
            return;
        };
        if !tables.in_use() {
            return;
        }
        if !self.changed_meanwhile.is_empty() {
            self.dirty.extend(self.changed_meanwhile.iter().cloned());
            self.dirty_since.get_or_insert_with(Instant::now);
        }
        let more = self.scan.is_some()
            || self
                .scan_queue
                .iter()
                .any(|task| matches!(task, ScanTask::Root { .. }));
        if !more {
            tables.end();
            self.changed_meanwhile.clear();
        }
    }

    // -- file system events ---------------------------------------------------

    fn note_fs_events(&mut self, events: FsEvents) {
        if events.rescan {
            for root in self.config.roots.clone() {
                self.queue_root(root, false);
            }
        }
        let table_in_use = self.tables.as_ref().is_some_and(|tables| tables.in_use());
        for path in events.paths {
            let Some(parent) = path.parent().and_then(Path::to_str) else {
                continue;
            };
            if !self.config.roots.iter().any(|r| path_is_within(parent, r)) {
                continue;
            }
            if table_in_use {
                self.changed_meanwhile.insert(parent.to_string());
            }
            if self.dirty.insert(parent.to_string()) && self.dirty_since.is_none() {
                self.dirty_since = Some(Instant::now());
            }
        }
    }

    /// Is `path` (a directory below `root`) outside of what gets indexed?
    fn is_skipped(&self, path: &str, root: &str) -> bool {
        if self.excluder.is_path_excluded(path, root) {
            return true;
        }
        !self.walk_options.index_hidden
            && path[root.len()..]
                .split(std::path::MAIN_SEPARATOR)
                .any(is_hidden_name)
    }

    fn process_dirty(&mut self) {
        let Some(since) = self.dirty_since else {
            return;
        };
        if since.elapsed() < DEBOUNCE {
            return;
        }
        self.dirty_since = None;
        let dirs: Vec<String> = self.dirty.drain().collect();
        let mut requeue: Vec<String> = Vec::new();
        let mut listings = Vec::new();
        for dir in dirs {
            let Some(root) = self.config.roots.iter().find(|r| path_is_within(&dir, r)) else {
                continue;
            };
            if self.is_skipped(&dir, root) {
                continue;
            }
            let listing = read_listing(&dir, &self.excluder, &self.walk_options);
            match listing.error {
                None => listings.push(listing),
                Some(io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => {
                    // The directory itself is gone: its parent's listing
                    // takes care of removing it.
                    if dir != *root {
                        if let Some((parent, _)) = split_path(&dir) {
                            requeue.push(parent.to_string());
                        }
                    }
                }
                Some(_) => {}
            }
        }
        let mut removed_docs = Vec::new();
        let new_dirs = {
            let mut table = self.shared.table.write();
            let mut batch: Vec<(u32, Vec<(String, Meta)>)> = Vec::new();
            for listing in listings {
                match table.dir_index(&listing.dir) {
                    Some(dir) => batch.push((dir, listing.entries)),
                    None => {
                        // Not known yet: it will be discovered (and scanned)
                        // through its parent.
                        if let Some((parent, _)) = split_path(&listing.dir) {
                            if self.config.roots.iter().any(|r| path_is_within(parent, r)) {
                                requeue.push(parent.to_string());
                            }
                        }
                    }
                }
            }
            table.sync_dirs(&batch, &mut removed_docs)
        };
        self.delete_docs(removed_docs);
        if !new_dirs.is_empty() {
            self.queue_scan(ScanTask::Subtrees(new_dirs));
        }
        if !requeue.is_empty() {
            self.dirty.extend(requeue);
            self.dirty_since = Some(Instant::now());
        }
        self.work_arrived();
        self.table_dirty = true;
        self.status_dirty = true;
        self.shared.changed();
    }

    // -- content indexing -----------------------------------------------------

    fn delete_docs(&mut self, ids: Vec<u64>) {
        for id in ids {
            if let Err(e) = self.shared.content.delete(id) {
                log::error!("cannot delete document: {e}");
                return;
            }
            self.deletes_pending = true;
        }
    }

    fn refill_queue(&mut self) {
        if !self.need_refill || !self.queue.is_empty() || self.pool.is_none() || self.content_broken
        {
            return;
        }
        if self.refill_at.is_some_and(|at| Instant::now() < at) {
            return;
        }
        self.need_refill = false;
        self.refill_at = None;
        let now_ns = system_time_ns(SystemTime::now());
        let table = self.shared.table.read();
        let mut deferred = false;
        let mut candidates: Vec<(u8, i64, u32)> = Vec::new();
        for idx in table.pending_content() {
            let id = table.id(idx);
            if self.in_flight.contains(&id) || self.awaiting_commit.contains(&id) {
                continue;
            }
            let Some(kind) = table.kind(idx) else {
                continue;
            };
            let mtime = table.mtime(idx);
            if (0..SETTLE_NS).contains(&(now_ns - mtime)) {
                // Probably still being written.
                deferred = true;
                continue;
            }
            candidates.push((job_class(kind), mtime, idx));
        }
        let order = |c: &(u8, i64, u32)| (c.0, std::cmp::Reverse(c.1));
        if candidates.len() > REFILL_BATCH {
            candidates.select_nth_unstable_by_key(REFILL_BATCH, order);
            candidates.truncate(REFILL_BATCH);
            self.need_refill = true;
        }
        candidates.sort_unstable_by_key(order);
        for (_, _, idx) in candidates {
            let Some(kind) = table.kind(idx) else {
                continue;
            };
            self.queue.push_back(Job {
                id: table.id(idx),
                path: PathBuf::from(table.path(idx)),
                name: table.name(idx).to_string(),
                dir: table.dir_path(idx).to_string(),
                kind,
                size: table.size(idx),
                mtime: table.mtime(idx),
            });
        }
        if deferred {
            self.need_refill = true;
            self.refill_at = Some(Instant::now() + Duration::from_millis(500));
        }
    }

    fn feed_pool(&mut self) {
        let Some(pool) = &self.pool else {
            return;
        };
        while let Some(job) = self.queue.pop_front() {
            let id = job.id;
            match pool.jobs.try_send(job) {
                Ok(()) => {
                    self.in_flight.insert(id);
                }
                Err(TrySendError::Full(job)) => {
                    self.queue.push_front(job);
                    break;
                }
                Err(TrySendError::Disconnected(_)) => break,
            }
        }
    }

    /// Line up the scans and pictures to read, newest first.
    fn refill_reading(&mut self) {
        if self.readers.is_none() || self.content_broken {
            return;
        }
        // New arrivals go to the front, so the line is drawn up anew when
        // there may be some, and otherwise when it has been worked off.
        let wanted =
            self.need_reading_refill || (self.reading_backlog && self.reading_queue.is_empty());
        if !wanted || self.reading_refill_at.is_some_and(|at| Instant::now() < at) {
            return;
        }
        self.need_reading_refill = false;
        self.reading_backlog = false;
        // Going through the table is not free.
        self.reading_refill_at = Some(Instant::now() + Duration::from_millis(500));
        self.reading_queue.clear();
        let now_ns = system_time_ns(SystemTime::now());
        let table = self.shared.table.read();
        let mut candidates: Vec<(i64, u32)> = Vec::new();
        for idx in table.awaiting_recognition() {
            let id = table.id(idx);
            if self.being_read.contains(&id) || self.awaiting_commit.contains(&id) {
                continue;
            }
            let mtime = table.mtime(idx);
            if (0..SETTLE_NS).contains(&(now_ns - mtime)) {
                // Probably still being written.
                self.need_reading_refill = true;
                continue;
            }
            candidates.push((mtime, idx));
        }
        let newest_first = |c: &(i64, u32)| (std::cmp::Reverse(c.0), c.1);
        if candidates.len() > READ_BATCH {
            candidates.select_nth_unstable_by_key(READ_BATCH, newest_first);
            candidates.truncate(READ_BATCH);
            self.reading_backlog = true;
        }
        candidates.sort_unstable_by_key(newest_first);
        for (_, idx) in candidates {
            let Some(kind) = table.kind(idx) else {
                continue;
            };
            self.reading_queue.push_back(Job {
                id: table.id(idx),
                path: PathBuf::from(table.path(idx)),
                name: table.name(idx).to_string(),
                dir: table.dir_path(idx).to_string(),
                kind,
                size: table.size(idx),
                mtime: table.mtime(idx),
            });
        }
    }

    fn feed_readers(&mut self) {
        let Some(pool) = &self.readers else {
            return;
        };
        while let Some(job) = self.reading_queue.pop_front() {
            let id = job.id;
            match pool.jobs.try_send(job) {
                Ok(()) => {
                    self.being_read.insert(id);
                }
                Err(TrySendError::Full(job)) => {
                    self.reading_queue.push_front(job);
                    break;
                }
                Err(TrySendError::Disconnected(_)) => break,
            }
        }
    }

    fn handle_results(&mut self, first: JobResult) {
        let mut next = Some(first);
        let mut handled = 0;
        while let Some(result) = next.take() {
            self.handle_result(result);
            handled += 1;
            if handled < 64 {
                next = self.pool.as_ref().and_then(|p| p.results.try_recv().ok());
            }
        }
        self.status_dirty = true;
    }

    fn handle_result(&mut self, JobResult { job, outcome }: JobResult) {
        match outcome {
            Outcome::Text(result) => self.text_result(job, result),
            Outcome::Read(result) => self.reading_result(job, result),
            Outcome::CalledOff => {
                if self.being_read.remove(&job.id) {
                    self.need_reading_refill = true;
                }
            }
            Outcome::NoReader(message) => {
                // Results of a pool that was stopped are of no interest.
                if self.being_read.contains(&job.id) {
                    self.note_problem(&job, &message);
                    self.recognizer_lost(&message);
                }
            }
        }
    }

    /// Is the entry still as it was when the job was made?
    fn is_current(&self, job: &Job, state: ContentState) -> bool {
        let table = self.shared.table.read();
        table.index_of_id(job.id).is_some_and(|idx| {
            table.mtime(idx) == job.mtime
                && table.size(idx) == job.size
                && table.content_state(idx) == state
        })
    }

    fn note_problem(&mut self, job: &Job, message: &str) {
        log::debug!("{}: {message}", job.path.display());
        if self.recent_errors.len() >= RECENT_ERRORS {
            self.recent_errors.pop_front();
        }
        self.recent_errors
            .push_back((job.path.to_string_lossy().into_owned(), message.to_string()));
    }

    /// Put a document into the content index. `false`: the index is broken.
    fn add_document(&mut self, job: &Job, text: &str) -> bool {
        if self.content_broken {
            return false;
        }
        match self.shared.content.add(job.id, &job.name, &job.dir, text) {
            Ok(()) => {
                self.uncommitted_bytes += text.len();
                true
            }
            Err(e) => {
                self.index_failed("cannot write to the content index", &e.to_string());
                false
            }
        }
    }

    /// Writing to the content index failed. The index writer is of no use
    /// after that, and what it was given since the last commit is lost: the
    /// files read since then keep their place in the line, reading stops,
    /// and `mend_index` starts over after a pause.
    fn index_failed(&mut self, what: &str, why: &str) {
        log::error!("{what}: {why}");
        self.content_broken = true;
        self.index_error = Some(why.to_string());
        self.index_failures += 1;
        let pause = match self.index_failures {
            1 => 1,
            2 => 5,
            3 => 30,
            _ => 60,
        };
        self.index_retry_at = Some(Instant::now() + Duration::from_secs(pause));
        // Nothing of this has reached the index: the entries stay as they
        // are in the table, waiting.
        self.marks.clear();
        self.awaiting_commit.clear();
        self.read_marks = 0;
        self.uncommitted_bytes = 0;
        self.deletes_pending = false;
        self.queue.clear();
        self.reading_queue.clear();
        self.status_dirty = true;
        self.publish_now = true;
    }

    /// After a failure, begin writing to the content index again and line
    /// up what was lost.
    fn mend_index(&mut self) {
        if !self.content_broken || self.index_retry_at.is_some_and(|at| Instant::now() < at) {
            return;
        }
        match self.shared.content.restart_writer() {
            Ok(()) => {
                log::info!("writing to the content index again");
                self.content_broken = false;
                self.index_retry_at = None;
                // Removals were lost as well, and so was the text of files
                // that an earlier commit only seemed to contain.
                self.reconcile_content();
                self.work_arrived();
                self.status_dirty = true;
            }
            Err(e) => self.index_failed("cannot write to the content index", &e.to_string()),
        }
    }

    fn mark(&mut self, job: &Job, from: ContentState, state: ContentState, read: bool) {
        self.awaiting_commit.insert(job.id);
        self.read_marks += usize::from(read);
        self.marks.push(Mark {
            id: job.id,
            size: job.size,
            mtime: job.mtime,
            from,
            state,
            read,
        });
    }

    /// The first lane read a file.
    fn text_result(&mut self, job: Job, result: Result<Extracted, ExtractError>) {
        if !self.in_flight.remove(&job.id) {
            // Belongs to a pool that was shut down.
            return;
        }
        self.files_read += 1;
        if self.content_broken {
            // Read in vain; it is read again when the index can be written.
            return;
        }
        if !self.is_current(&job, ContentState::Pending) {
            // The file changed or vanished while it was being read.
            self.need_refill = true;
            return;
        }
        let state = match result {
            Ok(document) => {
                let has_text = !document.text.trim().is_empty();
                if has_text {
                    if !self.add_document(&job, &document.text) {
                        return;
                    }
                } else {
                    // Remove a previous version of the document, if any.
                    let _ = self.shared.content.delete(job.id);
                    self.deletes_pending = true;
                }
                if !document.scanned_pages.is_empty() {
                    // What it has as text can be found from now on; the
                    // rest is up to the second lane.
                    ContentState::Scanned
                } else if has_text {
                    ContentState::Indexed
                } else {
                    ContentState::Failed
                }
            }
            Err(e) => {
                // "Not text" is an expected outcome of probing unknown
                // file types, not a problem worth reporting.
                if !matches!(e, ExtractError::Binary) {
                    self.note_problem(&job, &e.to_string());
                }
                let _ = self.shared.content.delete(job.id);
                self.deletes_pending = true;
                ContentState::Failed
            }
        };
        self.mark(&job, ContentState::Pending, state, false);
        self.current_file = Some(job.name);
    }

    /// The second lane read a scan or a picture.
    fn reading_result(&mut self, job: Job, result: Result<Reading, ExtractError>) {
        if !self.being_read.remove(&job.id) {
            // Belongs to a pool that was stopped.
            return;
        }
        if self.content_broken {
            return;
        }
        let from = awaiting_state(job.kind);
        if !self.is_current(&job, from) {
            // Changed or gone in the meantime. A changed document goes
            // through the first lane again, a changed picture comes here.
            self.need_reading_refill = true;
            return;
        }
        let state = match result {
            Ok(reading) => {
                if let Some(problem) = &reading.problem {
                    self.note_problem(&job, problem);
                }
                if reading.text.trim().is_empty() {
                    // Nothing to read on it: a photograph, an empty page.
                    let _ = self.shared.content.delete(job.id);
                    ContentState::Failed
                } else if self.add_document(&job, &reading.text) {
                    ContentState::Indexed
                } else {
                    return;
                }
            }
            Err(e) => {
                self.note_problem(&job, &e.to_string());
                let _ = self.shared.content.delete(job.id);
                ContentState::Failed
            }
        };
        self.mark(&job, from, state, true);
    }

    fn maybe_commit(&mut self) {
        if self.content_broken || (self.marks.is_empty() && !self.deletes_pending) {
            return;
        }
        let drained = self.queue.is_empty()
            && self.in_flight.is_empty()
            && !self.need_refill
            && self.scan.is_none()
            && self.scan_queue.is_empty();
        let only_read = !self.deletes_pending && self.marks.len() == self.read_marks;
        let since = self.last_commit.elapsed();
        let due = self.marks.len() >= MAX_UNCOMMITTED_DOCS
            || self.uncommitted_bytes >= MAX_UNCOMMITTED_BYTES
            || if only_read {
                // Text recognition delivers a document every few seconds:
                // no reason to commit as often.
                since >= READING_COMMIT_INTERVAL.max(self.commit_interval)
                    || (drained && !self.reading_ahead())
            } else {
                since >= self.commit_interval || drained
            };
        if due {
            self.commit();
        }
    }

    fn commit(&mut self) {
        let started = Instant::now();
        // Rule 1: ids used by the content index must be covered by the
        // saved table.
        let next_id = self.shared.table.read().next_id();
        if self.saved_next_id != Some(next_id) && !self.save_table() {
            // Not again at once: saving the table is not free.
            self.last_commit = Instant::now();
            return;
        }
        if let Err(e) = self.shared.content.commit() {
            // A second commit would succeed, with nothing in it.
            self.last_commit = Instant::now();
            self.index_failed("content index commit failed", &e.to_string());
            return;
        }
        self.index_failures = 0;
        self.index_error = None;
        let committed_docs = self.marks.len();
        // Rule 2: only now are the documents safe.
        self.awaiting_commit.clear();
        self.read_marks = 0;
        // Documents that were written for entries which are no longer read
        // (the rules changed while the file was being read).
        let mut stale = Vec::new();
        if !self.marks.is_empty() {
            let mut table = self.shared.table.write();
            for mark in self.marks.drain(..) {
                if let Some(idx) = table.index_of_id(mark.id) {
                    if table.content_state(idx) != mark.from {
                        if table.kind(idx).is_none() {
                            stale.push(mark.id);
                        }
                        continue;
                    }
                    if table.mtime(idx) == mark.mtime && table.size(idx) == mark.size {
                        table.set_content_state(idx, mark.state);
                        // Now that its text is safe, the scan can be read.
                        self.need_reading_refill |= mark.state == ContentState::Scanned;
                    } else {
                        // Changed after it was read: read it again.
                        self.need_refill = true;
                        self.need_reading_refill = true;
                    }
                }
            }
            self.table_dirty = true;
        }
        log::debug!(
            "committed {} documents ({} bytes of text) in {:?}",
            committed_docs,
            self.uncommitted_bytes,
            started.elapsed()
        );
        self.deletes_pending = false;
        self.uncommitted_bytes = 0;
        self.last_commit = Instant::now();
        // Removed with the next commit.
        self.delete_docs(stale);
        // Commit less often when commits are expensive.
        self.commit_interval =
            (started.elapsed() * 10).clamp(Duration::from_secs(2), Duration::from_secs(30));
        self.status_dirty = true;
        self.shared.changed();
    }

    // -- persistence and upkeep -----------------------------------------------

    fn save_table(&mut self) -> bool {
        let table = self.shared.table.read();
        match table.save(&self.shared.paths.table_file()) {
            Ok(()) => {
                self.saved_next_id = Some(table.next_id());
                self.table_dirty = false;
                self.last_table_save = Instant::now();
                true
            }
            Err(e) => {
                log::error!("cannot save the file table: {e}");
                self.last_table_save = Instant::now();
                false
            }
        }
    }

    fn rescan_interval(&self) -> Duration {
        if self.config.rescan_interval_minutes > 0 {
            return Duration::from_secs(self.config.rescan_interval_minutes * 60);
        }
        let fully_watched = self
            .watcher
            .as_ref()
            .is_some_and(|w| !w.lock().is_saturated());
        if fully_watched {
            Duration::from_secs(12 * 3600)
        } else {
            Duration::from_secs(30 * 60)
        }
    }

    fn housekeeping(&mut self) {
        self.mend_index();
        self.start_next_scan();
        self.process_dirty();
        self.refill_queue();
        self.feed_pool();
        self.look_for_recognizer();
        self.refill_reading();
        self.feed_readers();
        self.maybe_commit();

        let indexing = self.is_indexing();
        let busy = indexing || self.is_reading();
        let steps = self.progress.steps.load(Ordering::Relaxed);
        if steps != self.progress_seen {
            self.progress_seen = steps;
            self.status_dirty = true;
        }
        if self.table_dirty {
            let interval = if self.scan.is_some() {
                TABLE_SAVE_INTERVAL * 4
            } else {
                TABLE_SAVE_INTERVAL
            };
            if (!busy && self.was_busy) || self.last_table_save.elapsed() >= interval {
                self.save_table();
            }
        }
        // Text recognition can go on for hours; the upkeep does not wait
        // for it.
        if !indexing {
            if self.live && self.last_full_scan.elapsed() >= self.rescan_interval() {
                self.last_full_scan = Instant::now();
                for root in self.config.roots.clone() {
                    self.queue_root(root, false);
                }
            }
            let (dead, live) = {
                let table = self.shared.table.read();
                (table.tombstones(), table.live_count())
            };
            if dead > 10_000 && dead > live / 4 {
                self.shared.table.write().compact();
                self.table_dirty = true;
            }
        }
        if busy != self.was_busy {
            self.status_dirty = true;
        }
        self.publish_status(busy);
        self.was_busy = busy;
    }

    fn publish_status(&mut self, busy: bool) {
        let settle = busy != self.was_busy;
        if !settle
            && !self.publish_now
            && (!self.status_dirty || self.last_status.elapsed() < STATUS_INTERVAL)
        {
            return;
        }
        self.publish_now = false;
        self.status_dirty = false;
        self.last_status = Instant::now();
        let (entries, folders, counts) = {
            let table = self.shared.table.read();
            (
                table.live_count(),
                table.dir_count(),
                table.content_counts(),
            )
        };
        // Files already read but not yet committed count as done, so that
        // progress advances smoothly between commits.
        let (mut text_done, mut text_ok, mut text_scanned) = (0usize, 0usize, 0usize);
        let (mut read_done, mut read_ok, mut read_failed) = (0usize, 0usize, 0usize);
        for mark in &self.marks {
            match (mark.read, mark.state) {
                (false, state) => {
                    text_done += 1;
                    text_ok += usize::from(state == ContentState::Indexed);
                    text_scanned += usize::from(state == ContentState::Scanned);
                }
                (true, state) => {
                    read_done += 1;
                    read_ok += usize::from(state == ContentState::Indexed);
                    // Pictures without words are not failures.
                    read_failed += usize::from(
                        state == ContentState::Failed && mark.from == ContentState::Scanned,
                    );
                }
            }
        }
        // The table may have moved on since the marks were made.
        let text_done = text_done.min(counts.pending);
        let text_ok = text_ok.min(text_done);
        let text_scanned = text_scanned.min(text_done - text_ok);
        let read_done = read_done.min(counts.unread + text_scanned);
        let read_ok = read_ok.min(read_done);
        let read_failed = read_failed.min(read_done - read_ok);
        let watch = match &self.watcher {
            None => WatchStatus::Off,
            Some(w) if w.lock().is_saturated() => WatchStatus::Limited,
            Some(_) => WatchStatus::Active,
        };
        let reading = self.is_reading();
        let indexing = self.is_indexing();
        let status = Status {
            read_only: false,
            busy,
            scanning: self.scan.as_ref().map(|s| s.label.clone()),
            scanned_entries: self.scan.as_ref().map_or(0, |s| s.entries),
            entries,
            folders,
            content_pending: counts.pending - text_done,
            content_indexed: counts.indexed + text_ok + read_ok,
            content_failed: counts.failed + (text_done - text_ok - text_scanned) + read_failed,
            current_file: if indexing {
                self.current_file.clone()
            } else {
                None
            },
            files_read: self.files_read,
            watch,
            missing_roots: self.missing_roots.clone(),
            recent_errors: self.recent_errors.iter().cloned().collect(),
            // Not looked up while files pour in; text recognition leaves
            // time for it.
            index_bytes: if indexing {
                self.shared.status.lock().index_bytes
            } else {
                self.shared.content.disk_usage()
            },
            index_error: self.index_error.clone(),
            ocr: OcrStatus {
                enabled: self.config.index_contents && self.config.ocr,
                reader: self.reader_name.clone(),
                waiting: counts.unread + text_scanned - read_done,
                reading,
                current: if reading {
                    self.progress.current.lock().clone()
                } else {
                    None
                },
                pages_read: self.progress.pages_read.load(Ordering::Relaxed),
            },
            file_table: match &self.tables {
                Some(tables) if self.config.ntfs_fast_scan => tables.latest(),
                _ => FileTableUse::Off,
            },
        };
        *self.shared.status.lock() = status;
        // Published last so that `wait_idle` callers see the final status.
        self.shared.activity.set_working(busy);
    }

    fn shutdown(&mut self) {
        if let Some(scan) = self.scan.take() {
            scan.cancel.store(true, Ordering::Relaxed);
        }
        self.watcher = None;
        self.pool = None;
        self.stop_readers();
        if !self.content_broken && (!self.marks.is_empty() || self.deletes_pending) {
            self.commit();
        }
        if self.table_dirty || self.saved_next_id.is_none() {
            self.save_table();
        }
        if let Err(e) = self.shared.content.end_write() {
            log::warn!("closing the content index: {e}");
        }
        self.shared.activity.stopped();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_busy(activity: &Activity) -> bool {
        !activity.wait_idle(Some(Duration::ZERO))
    }

    #[test]
    fn a_queued_command_keeps_the_engine_busy() {
        let activity = Activity::new(false);
        assert!(!is_busy(&activity));

        // Sent, but the coordinator has not looked at it: its own state
        // says "nothing to do", which must not count as idle.
        assert!(activity.command_sent());
        assert!(is_busy(&activity));
        activity.set_working(false);
        assert!(is_busy(&activity));

        // Applied: from here on the coordinator's word is enough.
        activity.command_applied();
        activity.set_working(true);
        assert!(is_busy(&activity));
        activity.set_working(false);
        assert!(!is_busy(&activity));
    }

    #[test]
    fn every_queued_command_counts() {
        let activity = Activity::new(false);
        assert!(activity.command_sent());
        assert!(activity.command_sent());
        activity.command_applied();
        activity.set_working(false);
        assert!(is_busy(&activity));
        activity.command_applied();
        activity.set_working(false);
        assert!(!is_busy(&activity));
    }

    #[test]
    fn nothing_is_busy_after_the_coordinator_stopped() {
        let activity = Activity::new(true);
        assert!(activity.command_sent());
        activity.stopped();
        assert!(!is_busy(&activity));
        // Later commands have nobody to handle them.
        assert!(!activity.command_sent());
        activity.set_working(true);
        assert!(!is_busy(&activity));
    }

    #[test]
    fn waiting_ends_when_the_work_does() {
        let activity = Arc::new(Activity::new(true));
        assert!(!activity.wait_idle(Some(Duration::from_millis(10))));
        let worker = activity.clone();
        let thread = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            worker.set_working(false);
        });
        assert!(activity.wait_idle(Some(Duration::from_secs(30))));
        thread.join().unwrap();
    }
}
