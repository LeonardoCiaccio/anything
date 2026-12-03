//! The engine: owns the file table and the content index, keeps them in sync
//! with the file system, and answers searches.
//!
//! All index maintenance happens on one *coordinator* thread, driven by
//! channels:
//!
//! ```text
//!  walker threads ──listings──▶ ┌─────────────┐ ──jobs──▶ extraction threads
//!  file watcher ────events────▶ │ coordinator │ ◀─texts── (worker processes)
//!  UI / CLI ───────commands───▶ └─────────────┘
//!                                 │        │
//!                          file table   content index
//! ```
//!
//! Searches run on the caller's thread against the same table (behind a
//! read/write lock) and the content index (lock-free snapshots).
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

use crate::config::{normalize_root, path_is_within, Config, DataPaths, Excluder};
use crate::content::{ContentError, ContentIndex, ContentPlan};
use crate::extract::{ExtractError, ExtractOptions};
use crate::filetypes::ContentKind;
use crate::query::Now;
use crate::search::{self, Preview, SearchError, SearchRequest, SearchResults, Suggestion};
use crate::table::{split_path, ContentState, EntryInfo, FileTable, Meta};
use crate::textmatch::Snippet;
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

    /// Rescan all indexed folders now.
    pub fn rescan(&self) {
        self.send(Command::Rescan(None));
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
        search::search(
            &table,
            Some(&self.shared.content),
            request,
            Now::system(),
            cancel,
        )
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

    /// Pick up changes written by the instance that owns the index
    /// (read-only engines only).
    pub fn reload(&self) -> Result<(), EngineError> {
        if self.shared.writable {
            return Ok(());
        }
        self.shared.content.reload()?;
        if let Ok(table) = FileTable::load(&self.shared.paths.table_file()) {
            *self.shared.table.write() = table;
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
    status.content_pending = counts.0;
    status.content_indexed = counts.1;
    status.content_failed = counts.2;
    status.index_bytes = shared.content.disk_usage();
}

// ---------------------------------------------------------------------------
// Coordinator
// ---------------------------------------------------------------------------

#[derive(Debug, PartialEq, Eq)]
enum ScanTask {
    /// Full scan of a root; entries that are gone are removed at the end.
    Root(String),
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
    result: Result<String, ExtractError>,
}

struct Pool {
    jobs: Sender<Job>,
    results: Receiver<JobResult>,
    threads: usize,
}

/// A content state to apply once the commit containing the document is done.
struct Mark {
    id: u64,
    size: u64,
    mtime: i64,
    state: ContentState,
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

    pool: Option<Pool>,
    queue: VecDeque<Job>,
    in_flight: HashSet<u64>,
    need_refill: bool,
    refill_at: Option<Instant>,
    content_broken: bool,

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
                    let result = extractor.extract(&job.path, job.kind, &options, job.size);
                    if result_tx.send(JobResult { job, result }).is_err() {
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
            pool: None,
            queue: VecDeque::new(),
            in_flight: HashSet::new(),
            need_refill: true,
            refill_at: None,
            content_broken: false,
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
            let wait = if self.is_busy() {
                Duration::from_millis(50)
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
                default(wait) => {}
            }
            self.housekeeping();
        }
        self.shutdown();
    }

    fn is_busy(&self) -> bool {
        self.scan.is_some()
            || !self.scan_queue.is_empty()
            || !self.dirty.is_empty()
            || !self.queue.is_empty()
            || !self.in_flight.is_empty()
            || (self.need_refill && !self.content_broken && self.config.index_contents)
            || !self.marks.is_empty()
            || self.deletes_pending
    }

    // -- start-up -------------------------------------------------------------

    fn startup(&mut self) {
        if self.table_loaded {
            self.saved_next_id = Some(self.shared.table.read().next_id());
        }
        self.reconcile_content();
        self.apply_config();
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
            self.need_refill = true;
        }
    }

    // -- configuration --------------------------------------------------------

    fn apply_config(&mut self) {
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
        self.excluder = Arc::new(Excluder::new(&new.exclude, &always));
        self.walk_options = WalkOptions::from_config(&new);

        let policy_changed = old.exclude != new.exclude
            || old.index_hidden != new.index_hidden
            || old.index_contents != new.index_contents
            || old.index_unknown_as_text != new.index_unknown_as_text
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
                self.queue_scan(ScanTask::Root(root.clone()));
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

    fn queue_scan(&mut self, task: ScanTask) {
        if !self.scan_queue.contains(&task) {
            self.scan_queue.push_back(task);
        }
    }

    /// Returns true when a shutdown was requested.
    fn handle_commands(&mut self, first: Command) -> bool {
        let mut next = Some(first);
        let mut handled = 0;
        while let Some(command) = next.take() {
            match command {
                Command::Shutdown => return true,
                Command::Reconfigure => {
                    self.apply_config();
                    self.command_applied();
                }
                Command::Rescan(root) => {
                    let roots = match root {
                        Some(root) => vec![root],
                        None => self.config.roots.clone(),
                    };
                    for root in roots {
                        self.queue_scan(ScanTask::Root(root));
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
            let (label, root, start) = match task {
                ScanTask::Root(path) => {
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
        self.need_refill = true;
        self.status_dirty = true;
        self.shared.changed();
        if self.scan_queue.is_empty() {
            self.save_table();
        }
    }

    // -- file system events ---------------------------------------------------

    fn note_fs_events(&mut self, events: FsEvents) {
        if events.rescan {
            for root in self.config.roots.clone() {
                self.queue_scan(ScanTask::Root(root));
            }
        }
        for path in events.paths {
            let Some(parent) = path.parent().and_then(Path::to_str) else {
                continue;
            };
            if !self.config.roots.iter().any(|r| path_is_within(parent, r)) {
                continue;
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
        self.need_refill = true;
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

    fn handle_result(&mut self, JobResult { job, result }: JobResult) {
        if !self.in_flight.remove(&job.id) {
            // Belongs to a pool that was shut down.
            return;
        }
        self.files_read += 1;
        let current = {
            let table = self.shared.table.read();
            table.index_of_id(job.id).is_some_and(|idx| {
                table.mtime(idx) == job.mtime
                    && table.size(idx) == job.size
                    && table.content_state(idx) == ContentState::Pending
            })
        };
        if !current {
            // The file changed or vanished while it was being read.
            self.need_refill = true;
            return;
        }
        let state = match result {
            Ok(text) if !text.trim().is_empty() => {
                match self.shared.content.add(job.id, &job.name, &job.dir, &text) {
                    Ok(()) => {
                        self.uncommitted_bytes += text.len();
                        ContentState::Indexed
                    }
                    Err(e) => {
                        log::error!("cannot write to the content index: {e}");
                        self.content_broken = true;
                        return;
                    }
                }
            }
            other => {
                if let Err(e) = &other {
                    // "Not text" is an expected outcome of probing unknown
                    // file types, not a problem worth reporting.
                    if !matches!(e, ExtractError::Binary) {
                        log::debug!("no text from {}: {e}", job.path.display());
                        if self.recent_errors.len() >= RECENT_ERRORS {
                            self.recent_errors.pop_front();
                        }
                        self.recent_errors
                            .push_back((job.path.to_string_lossy().into_owned(), e.to_string()));
                    }
                }
                // Remove a previous version of the document, if any.
                let _ = self.shared.content.delete(job.id);
                self.deletes_pending = true;
                ContentState::Failed
            }
        };
        self.current_file = Some(job.name);
        self.awaiting_commit.insert(job.id);
        self.marks.push(Mark {
            id: job.id,
            size: job.size,
            mtime: job.mtime,
            state,
        });
    }

    fn maybe_commit(&mut self) {
        if self.marks.is_empty() && !self.deletes_pending {
            return;
        }
        let drained = self.queue.is_empty() && self.in_flight.is_empty() && !self.need_refill;
        let due = self.last_commit.elapsed() >= self.commit_interval
            || self.marks.len() >= MAX_UNCOMMITTED_DOCS
            || self.uncommitted_bytes >= MAX_UNCOMMITTED_BYTES
            || (drained && self.scan.is_none() && self.scan_queue.is_empty());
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
            return;
        }
        if let Err(e) = self.shared.content.commit() {
            log::error!("content index commit failed: {e}");
            self.last_commit = Instant::now();
            return;
        }
        let committed_docs = self.marks.len();
        // Rule 2: only now are the documents safe.
        self.awaiting_commit.clear();
        if !self.marks.is_empty() {
            let mut table = self.shared.table.write();
            for mark in self.marks.drain(..) {
                if let Some(idx) = table.index_of_id(mark.id) {
                    if table.content_state(idx) != ContentState::Pending {
                        continue;
                    }
                    if table.mtime(idx) == mark.mtime && table.size(idx) == mark.size {
                        table.set_content_state(idx, mark.state);
                    } else {
                        // Changed after it was read: read it again.
                        self.need_refill = true;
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
        self.start_next_scan();
        self.process_dirty();
        self.refill_queue();
        self.feed_pool();
        self.maybe_commit();

        let busy = self.is_busy();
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
        if !busy {
            if self.live && self.last_full_scan.elapsed() >= self.rescan_interval() {
                self.last_full_scan = Instant::now();
                for root in self.config.roots.clone() {
                    self.queue_scan(ScanTask::Root(root));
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
        let read_ok = self
            .marks
            .iter()
            .filter(|m| m.state == ContentState::Indexed)
            .count();
        let waiting = self.marks.len().min(counts.0);
        let read_ok = read_ok.min(waiting);
        let watch = match &self.watcher {
            None => WatchStatus::Off,
            Some(w) if w.lock().is_saturated() => WatchStatus::Limited,
            Some(_) => WatchStatus::Active,
        };
        let status = Status {
            read_only: false,
            busy,
            scanning: self.scan.as_ref().map(|s| s.label.clone()),
            scanned_entries: self.scan.as_ref().map_or(0, |s| s.entries),
            entries,
            folders,
            // Files already read but not yet committed count as done, so
            // that progress advances smoothly between commits.
            content_pending: counts.0 - waiting,
            content_indexed: counts.1 + read_ok,
            content_failed: counts.2 + (waiting - read_ok),
            current_file: if busy {
                self.current_file.clone()
            } else {
                None
            },
            files_read: self.files_read,
            watch,
            missing_roots: self.missing_roots.clone(),
            recent_errors: self.recent_errors.iter().cloned().collect(),
            index_bytes: if busy {
                self.shared.status.lock().index_bytes
            } else {
                self.shared.content.disk_usage()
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
        if !self.marks.is_empty() || self.deletes_pending {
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
