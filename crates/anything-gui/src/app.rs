//! The main window: search box, results, preview and status bar.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use anything_core::engine::{Engine, Status, WatchStatus};
use anything_core::fuzzy::Correction;
use anything_core::ocr;
use anything_core::query::{SearchMode, SearchOptions};
use anything_core::search::{SearchError, SearchRequest, SearchResults, SortKey, Suggestion};
use anything_core::text::format_count;
use eframe::egui::{self, Align, Align2, FontId, Key, Layout, Modifiers, RichText, TextEdit, Ui};
use serde::{Deserialize, Serialize};

use crate::desktop::{Activation, Command, Desktop};
use crate::icons::{self, Symbol};
use crate::platform;
use crate::preview::{PreviewAction, PreviewPane};
use crate::results::{ResultSet, ResultsView, RowAction};
use crate::settings::{self, SettingsDialog, Welcome};
use crate::theme::{self, Palette, ThemeChoice};
use crate::update::{self, News, Updater};
use crate::workers::Latest;

/// Interface state remembered between runs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiState {
    pub theme: ThemeChoice,
    pub show_preview: bool,
    /// 0 = everything, 1 = names, 2 = contents.
    pub mode: u8,
    pub match_case: bool,
    pub whole_word: bool,
    pub regex: bool,
    /// Try similar words when a search finds nothing.
    pub typo_tolerance: bool,
    /// Preview PDFs and pictures as they look (and not as their text).
    pub preview_pages: bool,
}

impl Default for UiState {
    fn default() -> Self {
        UiState {
            theme: ThemeChoice::System,
            show_preview: true,
            mode: 0,
            match_case: false,
            whole_word: false,
            regex: false,
            typo_tolerance: true,
            preview_pages: true,
        }
    }
}

impl UiState {
    fn search_mode(&self) -> SearchMode {
        match self.mode {
            1 => SearchMode::Names,
            2 => SearchMode::Contents,
            _ => SearchMode::All,
        }
    }
}

struct SearchJob {
    generation: u64,
    request: SearchRequest,
    cancel: Arc<AtomicBool>,
    keep_selection: bool,
}

struct SearchDone {
    generation: u64,
    request: SearchRequest,
    keep_selection: bool,
    outcome: Result<SearchResults, String>,
}

/// "Did you mean …?" for one search. It is worked out after the results
/// are on screen, so that it never delays them.
struct Hint {
    /// The search it belongs to.
    request: SearchRequest,
    suggestion: Option<Suggestion>,
}

/// Runs searches off the interface thread; a newer query cancels the one in
/// flight.
struct SearchController {
    worker: Latest<SearchJob>,
    output: Arc<Mutex<Option<SearchDone>>>,
    hint: Arc<Mutex<Option<Hint>>>,
    cancel: Arc<AtomicBool>,
    /// Generation of the most recently submitted search.
    submitted: u64,
    /// Generation of the results on screen.
    shown: u64,
    pending_since: Option<Instant>,
}

impl SearchController {
    fn new(engine: Arc<Engine>, ctx: &egui::Context) -> SearchController {
        let output: Arc<Mutex<Option<SearchDone>>> = Arc::new(Mutex::new(None));
        let hint: Arc<Mutex<Option<Hint>>> = Arc::new(Mutex::new(None));
        let slot = output.clone();
        let hint_slot = hint.clone();
        let ctx = ctx.clone();
        let worker = Latest::spawn("search", move |job: SearchJob| {
            let outcome = match engine.search(&job.request, &job.cancel) {
                Ok(results) => Ok(results),
                Err(SearchError::Cancelled) => return,
                Err(e) => Err(e.to_string()),
            };
            // A search that was corrected needs no suggestion.
            let found = match &outcome {
                Ok(results) if results.corrections.is_empty() => Some(results.hits.len()),
                _ => None,
            };
            *slot.lock().unwrap() = Some(SearchDone {
                generation: job.generation,
                request: job.request.clone(),
                keep_selection: job.keep_selection,
                outcome,
            });
            ctx.request_repaint();
            let suggestion =
                found.and_then(|found| engine.suggest(&job.request, found, &job.cancel));
            if !job.cancel.load(Ordering::Relaxed) {
                *hint_slot.lock().unwrap() = Some(Hint {
                    request: job.request,
                    suggestion,
                });
                ctx.request_repaint();
            }
        });
        SearchController {
            worker,
            output,
            hint,
            cancel: Arc::new(AtomicBool::new(false)),
            submitted: 0,
            shown: 0,
            pending_since: None,
        }
    }

    fn submit(&mut self, request: SearchRequest, keep_selection: bool) {
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::new(AtomicBool::new(false));
        self.submitted += 1;
        if self.pending_since.is_none() {
            self.pending_since = Some(Instant::now());
        }
        self.worker.submit(SearchJob {
            generation: self.submitted,
            request,
            cancel: self.cancel.clone(),
            keep_selection,
        });
    }

    fn take(&mut self) -> Option<SearchDone> {
        let done = self.output.lock().unwrap().take()?;
        if done.generation <= self.shown {
            return None;
        }
        self.shown = done.generation;
        if done.generation == self.submitted {
            self.pending_since = None;
        }
        Some(done)
    }

    fn take_hint(&mut self) -> Option<Hint> {
        self.hint.lock().unwrap().take()
    }

    fn is_pending(&self) -> bool {
        self.pending_since.is_some()
    }
}

struct Toast {
    text: String,
    error: bool,
    since: Instant,
    /// How long it stays.
    lifetime: Duration,
}

/// How a new window comes up.
#[derive(Clone, Debug, Default)]
pub struct Start {
    /// What to search for.
    pub query: Option<String>,
    /// Open the settings.
    pub settings: bool,
    /// Keep the window off the screen until it is asked for: the program
    /// was started to run in the background, on a system where it needs a
    /// window for that (macOS).
    pub hidden: bool,
}

/// Where the window is, as far as the user is concerned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Presence {
    Shown,
    /// Hidden; the program runs in the background.
    Hidden,
}

/// How long a window that was asked to the front keeps asking for the
/// keyboard: the window system needs a moment to show it first.
const RAISE_FOR: Duration = Duration::from_millis(900);

pub struct AnythingApp {
    engine: Arc<Engine>,
    state: UiState,
    query: String,
    sort: SortKey,
    reverse: bool,
    focus_search: bool,
    select_all: bool,
    search: SearchController,
    /// The suggestion for the results on screen, if it has been worked out.
    hint: Option<Hint>,
    last_error: Option<String>,
    results: ResultsView,
    preview: PreviewPane,
    settings: SettingsDialog,
    welcome: Welcome,
    status: Status,
    status_at: Instant,
    seen_changes: u64,
    last_refresh: Instant,
    toast: Option<Toast>,
    show_problems: bool,
    stop_reloader: Arc<AtomicBool>,
    ctx: egui::Context,
    /// Failures of actions that ran in the background (see `launch`).
    failures: (mpsc::Sender<String>, mpsc::Receiver<String>),
    desktop: Desktop,
    presence: Presence,
    /// The window system can hide this window and show it again. If not,
    /// going to the background closes the window instead.
    can_hide: bool,
    /// The window's X11 id, when it is an X11 window.
    x11_window: Option<u32>,
    /// The window was asked to the front and does not have the keyboard yet.
    raise: Option<(Instant, Activation)>,
    /// The window is new and is to go off the screen at once.
    hide_at_start: bool,
    /// The "what should closing do?" question is on screen.
    asking_about_closing: bool,
    /// The answer to "start when I sign in?" in that question.
    closing_start_at_login: bool,
    updater: Updater,
}

const SEARCH_BOX: &str = "anything-search-box";
/// Minimum time between automatic refreshes of the results while the index
/// is changing.
const REFRESH_INTERVAL: Duration = Duration::from_millis(900);

impl AnythingApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        engine: Arc<Engine>,
        desktop: Desktop,
        updater: Updater,
        start: Start,
    ) -> Self {
        let ctx = &cc.egui_ctx;
        let query = start.query;
        desktop.attach(ctx);
        #[cfg(target_os = "macos")]
        {
            desktop.adopt_window(cc);
            if start.hidden {
                desktop.conceal_window();
            }
        }
        theme::install(ctx);
        let state: UiState = cc
            .storage
            .and_then(|storage| eframe::get_value(storage, eframe::APP_KEY))
            .unwrap_or_default();
        state.theme.apply(ctx);

        let stop_reloader = Arc::new(AtomicBool::new(false));
        if engine.is_read_only() {
            spawn_reloader(engine.clone(), ctx.clone(), stop_reloader.clone());
        }
        let mut app = AnythingApp {
            state,
            query: query.unwrap_or_default(),
            sort: SortKey::Relevance,
            reverse: false,
            focus_search: true,
            select_all: false,
            search: SearchController::new(engine.clone(), ctx),
            hint: None,
            last_error: None,
            results: ResultsView::new(engine.clone(), ctx),
            preview: PreviewPane::new(engine.clone(), ctx),
            settings: SettingsDialog::new(),
            welcome: Welcome::new(),
            status: engine.status(),
            status_at: Instant::now(),
            seen_changes: engine.change_count(),
            last_refresh: Instant::now(),
            toast: None,
            show_problems: false,
            stop_reloader,
            ctx: ctx.clone(),
            failures: mpsc::channel(),
            // A new window may need the same help to get the keyboard as
            // one that is shown again.
            raise: (!start.hidden).then(|| (Instant::now() + RAISE_FOR, desktop.take_activation())),
            hide_at_start: start.hidden,
            desktop,
            presence: if start.hidden {
                Presence::Hidden
            } else {
                Presence::Shown
            },
            can_hide: false,
            x11_window: None,
            asking_about_closing: false,
            closing_start_at_login: false,
            updater,
            engine,
        };
        if start.settings {
            app.settings.open(&app.engine, &app.desktop);
        }
        app.submit_search(false);
        app
    }

    /// Learn what kind of window this is. Cheap; done on every pass because
    /// the window does not exist yet when the application is created.
    fn inspect_window(&mut self, frame: &eframe::Frame) {
        // Where a window cannot say whether it is visible it cannot be
        // hidden either (Wayland).
        self.can_hide = frame
            .winit_window()
            .is_some_and(|window| window.is_visible().is_some());
        self.x11_window = x11_window_id(frame);
    }

    /// A window made for a start in the background leaves the screen
    /// before anybody sees it. The toolkit shows every new window once it
    /// has drawn it; this request is carried out right after that.
    fn hide_new_window(&mut self, ctx: &egui::Context) {
        if std::mem::take(&mut self.hide_at_start) && self.presence == Presence::Hidden {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }
    }

    /// Bring the window to the front and put the cursor in the search box.
    fn show_window(&mut self, ctx: &egui::Context, query: Option<String>) {
        let was_hidden = self.presence == Presence::Hidden;
        self.presence = Presence::Shown;
        self.hide_at_start = false;
        self.desktop.come_forward();
        if self.can_hide {
            // Not for windows that cannot be hidden: there is nothing to
            // undo, and Wayland has no way to do it.
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        self.raise = Some((Instant::now() + RAISE_FOR, self.desktop.take_activation()));
        self.focus_search = true;
        self.select_all = true;
        match query {
            Some(query) => {
                self.query = query;
                self.submit_search(false);
            }
            // The index moved on while nobody was looking.
            None if was_hidden => {
                self.status = self.engine.status();
                self.results.invalidate_rows();
                self.submit_search(true);
            }
            None => {}
        }
        ctx.request_repaint();
    }

    /// Go to the background: the window disappears, the program stays.
    fn hide_window(&mut self, ctx: &egui::Context) {
        self.raise = None;
        if self.can_hide {
            self.presence = Presence::Hidden;
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            self.desktop.step_back();
        } else {
            // The window closes for real; `main` opens a new one when the
            // window is asked for again.
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    /// Requests from the tray icon, the shortcut and other instances.
    fn handle_commands(&mut self, ctx: &egui::Context) {
        while let Some(command) = self.desktop.next() {
            match command {
                Command::Quit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                Command::Show { query } => self.show_window(ctx, query),
                Command::Settings => {
                    self.show_window(ctx, None);
                    if !self.settings.is_open() {
                        self.settings.open(&self.engine, &self.desktop);
                    }
                }
                // The shortcut in use, pressed while a new one is asked for.
                Command::Toggle if self.settings.is_recording() => self.settings.keep_shortcut(),
                Command::Toggle => {
                    let focused = ctx.input(|input| input.viewport().focused) == Some(true);
                    if self.presence == Presence::Shown && focused {
                        self.hide_window(ctx);
                    } else {
                        self.show_window(ctx, None);
                    }
                }
            }
        }
    }

    /// The window's close button: quit, or keep running in the background.
    fn handle_close(&mut self, ctx: &egui::Context) {
        if !ctx.input(|input| input.viewport().close_requested()) || self.desktop.quitting() {
            return;
        }
        let prefs = self.desktop.prefs();
        if !prefs.asked_about_closing {
            // Nobody should have to guess where the window went, or why
            // the program is still there: ask once.
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.asking_about_closing = true;
        } else if !prefs.keep_running {
            self.desktop.set_quitting();
        } else if self.can_hide {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.hide_window(ctx);
        }
        // Otherwise the window closes and the program stays.
    }

    /// Keep asking for the keyboard until the window has it.
    fn keep_raising(&mut self, ctx: &egui::Context) {
        let Some((until, activation)) = &self.raise else {
            return;
        };
        let focused = ctx.input(|input| input.viewport().focused) == Some(true);
        if focused || Instant::now() >= *until || self.presence == Presence::Hidden {
            self.raise = None;
            return;
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        self.desktop.raise(self.x11_window, activation);
        ctx.request_repaint_after(Duration::from_millis(80));
    }

    fn request(&self) -> SearchRequest {
        // Without a query there is no "best match": list recent files first.
        let (sort, reverse) = if self.sort == SortKey::Relevance && self.query.trim().is_empty() {
            (SortKey::Modified, true)
        } else {
            (self.sort, self.reverse)
        };
        SearchRequest {
            text: self.query.clone(),
            options: SearchOptions {
                mode: self.state.search_mode(),
                match_case: self.state.match_case,
                whole_word: self.state.whole_word,
                regex: self.state.regex,
                no_fuzzy: !self.state.typo_tolerance,
            },
            sort,
            reverse,
        }
    }

    /// Does closing the window leave the program running?
    fn goes_to_background(&self) -> bool {
        let prefs = self.desktop.prefs();
        prefs.asked_about_closing && prefs.keep_running
    }

    fn submit_search(&mut self, keep_selection: bool) {
        self.search.submit(self.request(), keep_selection);
    }

    fn toast(&mut self, text: impl Into<String>, error: bool) {
        self.toast = Some(Toast {
            text: text.into(),
            error,
            since: Instant::now(),
            lifetime: Duration::from_millis(if error { 5000 } else { 1600 }),
        });
    }

    /// The strip that tells of a new version, and what was asked for in it.
    fn update_notice(&mut self, ui: &mut Ui, palette: &Palette) {
        let view = self.updater.view();
        if let Some(News::Updated(version)) = &view.news {
            self.toast(format!("Anything is now version {version}"), false);
            if let Some(toast) = &mut self.toast {
                toast.lifetime = Duration::from_millis(5000);
            }
            self.updater.dismiss_news();
        }
        if !update::ui::notice_wanted(&view) {
            return;
        }
        let action = egui::Panel::bottom("update")
            .show(ui, |ui| {
                update::ui::notice(ui, &self.updater, &view, palette)
            })
            .inner;
        self.follow(action);
    }

    /// Do what the user asked for in a notice about new versions.
    fn follow(&mut self, action: Option<update::ui::Action>) {
        if let Some(update::ui::Action::Open(url)) = action {
            self.launch(move || platform::open_link(&url));
        }
    }

    /// Housekeeping at the start of every frame.
    fn poll(&mut self, ctx: &egui::Context) {
        if self.status_at.elapsed() >= Duration::from_millis(200) {
            self.status = self.engine.status();
            self.status_at = Instant::now();
        }
        while let Ok(message) = self.failures.1.try_recv() {
            self.toast(message, true);
        }
        if let Some(hint) = self.search.take_hint() {
            self.hint = Some(hint);
        }
        if let Some(done) = self.search.take() {
            match done.outcome {
                Ok(results) => {
                    self.last_error = None;
                    self.results.show(
                        Arc::new(ResultSet {
                            generation: done.generation,
                            request: done.request,
                            results,
                        }),
                        done.keep_selection,
                    );
                }
                Err(message) => self.last_error = Some(message),
            }
        }
        // Keep the list current while files are indexed or change on disk.
        let changes = self.engine.change_count();
        if changes != self.seen_changes
            && !self.search.is_pending()
            && self.last_refresh.elapsed() >= REFRESH_INTERVAL
        {
            self.seen_changes = changes;
            self.last_refresh = Instant::now();
            self.results.invalidate_rows();
            self.submit_search(true);
        }
        // Hours of text recognition need no more than a glance now and then.
        let indexing =
            self.status.busy && (self.status.scanning.is_some() || self.status.content_pending > 0);
        ctx.request_repaint_after(if indexing || changes != self.seen_changes {
            Duration::from_millis(250)
        } else {
            Duration::from_secs(1)
        });
    }

    fn path_of_row(&mut self, row: usize) -> Option<String> {
        let id = self.results.id_at(row)?;
        Some(self.results.row_info(id)?.path.clone())
    }

    /// Starting another program can take a moment, so it happens off the UI
    /// thread; a failure is shown when it arrives (see `poll`).
    fn launch(&self, action: impl FnOnce() -> Result<(), String> + Send + 'static) {
        let failures = self.failures.0.clone();
        let ctx = self.ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("launch".into())
            .spawn(move || {
                if let Err(message) = action() {
                    let _ = failures.send(message);
                    ctx.request_repaint();
                }
            });
        if let Err(e) = spawned {
            log::warn!("cannot start a thread: {e}");
        }
    }

    fn open_row(&mut self, row: usize) {
        if let Some(path) = self.path_of_row(row) {
            // A document that is being previewed opens where the preview is.
            let page = self
                .results
                .id_at(row)
                .filter(|_| self.state.show_preview)
                .and_then(|id| self.preview.page_to_open(id));
            self.launch(move || match page {
                Some(page) => platform::open_at_page(&path, page),
                None => platform::open_path(&path),
            });
        }
    }

    fn reveal_row(&mut self, row: usize) {
        if let Some(path) = self.path_of_row(row) {
            self.launch(move || platform::reveal_path(&path));
        }
    }

    fn copy_path(&mut self, ctx: &egui::Context, row: usize) {
        if let Some(path) = self.path_of_row(row) {
            ctx.copy_text(path);
            self.toast("Path copied", false);
        }
    }

    fn copy_name(&mut self, ctx: &egui::Context, row: usize) {
        let name = self
            .results
            .id_at(row)
            .and_then(|id| self.results.row_info(id))
            .map(|info| info.info.name.clone());
        if let Some(name) = name {
            ctx.copy_text(name);
            self.toast("Name copied", false);
        }
    }

    /// The row keyboard commands act on: the selection, else the top hit.
    fn target_row(&self) -> Option<usize> {
        self.results.selected().or(if self.results.len() > 0 {
            Some(0)
        } else {
            None
        })
    }

    fn change_sort(&mut self, key: SortKey) {
        // Sizes and dates start with the largest / newest on top.
        let natural_reverse = matches!(key, SortKey::Size | SortKey::Modified);
        if self.sort != key {
            self.sort = key;
            self.reverse = natural_reverse;
        } else if self.reverse == natural_reverse {
            self.reverse = !natural_reverse;
        } else {
            // Third click: back to best matches first.
            self.sort = SortKey::Relevance;
            self.reverse = false;
        }
        self.submit_search(true);
    }

    /// Global keyboard shortcuts. Consumed before any widget sees them.
    fn handle_keys(&mut self, ctx: &egui::Context) {
        if self.settings.is_open() {
            return;
        }
        // Another text field (not the search box) is being edited: leave
        // its keys alone.
        let search_box = egui::Id::unique(SEARCH_BOX);
        let focused = ctx.memory(|memory| memory.focused());
        if ctx.text_edit_focused() && focused != Some(search_box) {
            return;
        }
        let command_shift = Modifiers::COMMAND | Modifiers::SHIFT;
        let mut open = false;
        let mut reveal = false;
        let mut copy = false;
        let mut escape = false;
        let mut step_match: Option<bool> = None;
        let mut movement: isize = 0;
        let mut jump: Option<bool> = None;
        ctx.input_mut(|input| {
            // More specific shortcuts first.
            if input.consume_key(command_shift, Key::C) {
                copy = true;
            }
            if input.consume_key(Modifiers::COMMAND, Key::Enter) {
                reveal = true;
            } else if input.consume_key(Modifiers::NONE, Key::Enter) {
                open = true;
            }
            if input.consume_key(Modifiers::SHIFT, Key::F3) {
                step_match = Some(false);
            } else if input.consume_key(Modifiers::NONE, Key::F3) {
                step_match = Some(true);
            }
            if input.consume_key(Modifiers::COMMAND, Key::F)
                || input.consume_key(Modifiers::COMMAND, Key::L)
            {
                self.focus_search = true;
                self.select_all = true;
            }
            if input.consume_key(Modifiers::COMMAND, Key::P) {
                self.state.show_preview = !self.state.show_preview;
            }
            if input.consume_key(Modifiers::COMMAND, Key::Comma) {
                self.settings.open(&self.engine, &self.desktop);
            }
            if input.consume_key(Modifiers::COMMAND, Key::Q) {
                self.desktop.send(Command::Quit);
            }
            if input.consume_key(Modifiers::NONE, Key::F5) {
                self.engine.rescan();
            }
            if input.consume_key(Modifiers::COMMAND, Key::Home) {
                jump = Some(true);
            }
            if input.consume_key(Modifiers::COMMAND, Key::End) {
                jump = Some(false);
            }
            movement += input.count_and_consume_key(Modifiers::NONE, Key::ArrowDown) as isize;
            movement -= input.count_and_consume_key(Modifiers::NONE, Key::ArrowUp) as isize;
            movement += 12 * input.count_and_consume_key(Modifiers::NONE, Key::PageDown) as isize;
            movement -= 12 * input.count_and_consume_key(Modifiers::NONE, Key::PageUp) as isize;
            if input.consume_key(Modifiers::NONE, Key::Escape) {
                escape = true;
            }
        });
        if movement != 0 {
            self.results.move_selection(movement);
        }
        match jump {
            Some(true) => self.results.select(Some(0), true),
            Some(false) => self.results.select(self.results.len().checked_sub(1), true),
            None => {}
        }
        if let Some(forward) = step_match {
            self.preview.step_match(forward);
        }
        if let Some(row) = self.target_row() {
            if open {
                self.open_row(row);
            }
            if reveal {
                self.reveal_row(row);
            }
            if copy {
                self.copy_path(ctx, row);
            }
        }
        if escape {
            if !self.query.is_empty() {
                self.query.clear();
                self.submit_search(false);
            } else if self.goes_to_background() {
                // Nothing to clear: put the window away, as a launcher does.
                self.hide_window(ctx);
            }
            self.focus_search = true;
        }

        // Typing anywhere goes to the search box.
        if !ctx.text_edit_focused() {
            let typed: String = ctx.input(|input| {
                input
                    .events
                    .iter()
                    .filter_map(|event| match event {
                        egui::Event::Text(text) => Some(text.as_str()),
                        _ => None,
                    })
                    .collect()
            });
            if !typed.is_empty() && !ctx.input(|input| input.modifiers.command) {
                self.query.push_str(&typed);
                self.focus_search = true;
                self.submit_search(false);
            }
        }
    }

    fn search_bar(&mut self, ui: &mut Ui, palette: &Palette) {
        let mut changed = false;
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let side = ui.spacing().interact_size.y;
                if icons::symbol_button(ui, Symbol::Gear, side, true)
                    .on_hover_text(format!("Settings ({}+,)", platform::CMD))
                    .clicked()
                {
                    self.settings.open(&self.engine, &self.desktop);
                }
                ui.toggle_value(&mut self.state.show_preview, "Preview")
                    .on_hover_text(format!("Show the preview pane ({}+P)", platform::CMD));
                ui.separator();
                changed |= ui
                    .toggle_value(&mut self.state.regex, ".*")
                    .on_hover_text("Regular expression")
                    .changed();
                changed |= ui
                    .toggle_value(&mut self.state.whole_word, "\u{201C}ab\u{201D}")
                    .on_hover_text("Whole words only (otherwise words match by their beginning)")
                    .changed();
                changed |= ui
                    .toggle_value(&mut self.state.match_case, "Aa")
                    .on_hover_text("Match case")
                    .changed();
                ui.separator();
                for (value, label, hint) in [
                    (2u8, "Contents", "Search the text inside files only"),
                    (1u8, "Names", "Search file names and paths only"),
                    (0u8, "All", "Search names and contents"),
                ] {
                    changed |= ui
                        .selectable_value(&mut self.state.mode, value, label)
                        .on_hover_text(hint)
                        .changed();
                }
                ui.separator();
                if !self.query.is_empty()
                    && icons::symbol_button(ui, Symbol::Close, side - 4.0, false)
                        .on_hover_text("Clear (Esc)")
                        .clicked()
                {
                    self.query.clear();
                    self.focus_search = true;
                    changed = true;
                }
                let id = egui::Id::unique(SEARCH_BOX);
                let edit = TextEdit::singleline(&mut self.query)
                    .id(id)
                    .hint_text("Search file names and contents…")
                    .font(FontId::proportional(16.0))
                    .margin(egui::Margin::symmetric(10, 7))
                    .desired_width(f32::INFINITY);
                let output = edit.show(ui);
                if output.response.response.changed() {
                    changed = true;
                }
                if std::mem::take(&mut self.focus_search) {
                    output.response.response.request_focus();
                    let mut state = output.state.clone();
                    let end = egui::text::CCursor::new(self.query.chars().count());
                    let start = if std::mem::take(&mut self.select_all) {
                        egui::text::CCursor::new(0)
                    } else {
                        end
                    };
                    state
                        .cursor
                        .set_char_range(Some(egui::text::CCursorRange::two(start, end)));
                    state.store(ui.ctx(), id);
                }
            });
        });
        ui.add_space(8.0);
        let _ = palette;
        if changed {
            self.submit_search(false);
        }
    }

    fn status_bar(&mut self, ui: &mut Ui, palette: &Palette, welcome: bool) {
        let status = self.status.clone();
        ui.add_space(3.0);
        ui.horizontal(|ui| {
            // Left: about the results.
            let slow = self
                .search
                .pending_since
                .is_some_and(|since| since.elapsed() > Duration::from_millis(200));
            if welcome {
                ui.label(small(
                    concat!("Anything ", env!("CARGO_PKG_VERSION")),
                    palette.faint,
                ));
            } else if slow {
                ui.spinner();
                ui.label(small("Searching…", palette.dim));
            } else if let Some(error) = &self.last_error {
                ui.label(small(error, palette.error));
            } else if let Some(set) = self.results.set() {
                let results = &set.results;
                let mut text = format!(
                    "{} {}",
                    format_count(results.hits.len() as u64),
                    if results.hits.len() == 1 {
                        "result"
                    } else {
                        "results"
                    },
                );
                if results.content_hits > 0 && !set.request.text.trim().is_empty() {
                    text.push_str(&format!(
                        "  ·  {} by name, {} by content",
                        format_count(results.name_hits as u64),
                        format_count(results.content_hits as u64),
                    ));
                }
                text.push_str(&format!(
                    "  ·  {:.1} ms",
                    results.elapsed.as_secs_f64() * 1000.0
                ));
                ui.label(small(&text, palette.dim));
                for warning in &results.warnings {
                    ui.label(small(warning, palette.warning));
                }
            }

            // Right: about the index.
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if status.read_only {
                    ui.label(small(
                        "Read-only: another Anything keeps the index up to date",
                        palette.warning,
                    ));
                    return;
                }
                let total = status.content_pending + status.content_indexed + status.content_failed;
                if let Some(root) = &status.scanning {
                    ui.spinner();
                    ui.label(small(
                        &format!(
                            "Scanning {root}  ·  {} entries",
                            format_count(status.scanned_entries)
                        ),
                        palette.dim,
                    ));
                } else if status.content_pending > 0 {
                    let done = total - status.content_pending;
                    ui.add(
                        egui::ProgressBar::new(done as f32 / total.max(1) as f32)
                            .desired_width(120.0)
                            .desired_height(8.0),
                    );
                    let mut text = format!(
                        "Reading contents  {} / {}",
                        format_count(done as u64),
                        format_count(total as u64)
                    );
                    if let Some(file) = &status.current_file {
                        let mut name: String = file.chars().take(40).collect();
                        if name.len() < file.len() {
                            name.push('…');
                        }
                        text.push_str(&format!("  ·  {name}"));
                    }
                    ui.label(small(&text, palette.dim));
                } else if status.ocr.reading {
                    // Everything else is done; scans are read on the side.
                    ui.spinner();
                    let mut text = String::from("Reading scans");
                    if let Some((file, page, pages)) = &status.ocr.current {
                        let mut name: String = file.chars().take(36).collect();
                        if name.len() < file.len() {
                            name.push('…');
                        }
                        text.push_str(&format!("  ·  {name}"));
                        if *pages > 1 {
                            text.push_str(&format!(" (page {page} of {pages})"));
                        }
                    }
                    if status.ocr.waiting > 0 {
                        text.push_str(&format!(
                            "  ·  {} to go",
                            format_count(status.ocr.waiting as u64)
                        ));
                    }
                    ui.label(small(&text, palette.dim)).on_hover_text(
                        "Text recognition reads scanned documents and pictures in the \
                         background, the newest first. Everything else can be searched \
                         meanwhile, and scans join the results as they are read.",
                    );
                } else {
                    match status.watch {
                        WatchStatus::Active => {
                            let hint = "The index follows changes on disk as they happen.";
                            ui.label(small("live", palette.good)).on_hover_text(hint);
                            icons::status_light(ui, palette.good, true).on_hover_text(hint);
                        }
                        WatchStatus::Limited => {
                            let hint = "The system's limit on watched folders was reached. \
                                        Changes in some folders are picked up by periodic \
                                        rescans (or press F5).";
                            ui.label(small("partly live", palette.warning))
                                .on_hover_text(hint);
                            icons::status_light(ui, palette.warning, false).on_hover_text(hint);
                        }
                        WatchStatus::Off => {}
                    }
                    let mut text = format!("{} files", format_count(status.entries as u64));
                    if status.content_indexed > 0 {
                        text.push_str(&format!(
                            "  ·  contents of {} searchable",
                            format_count(status.content_indexed as u64)
                        ));
                    }
                    ui.label(small(&text, palette.dim));
                }
                if status.content_failed > 0 {
                    let label = ui
                        .add(
                            egui::Label::new(small(
                                &format!(
                                    "{} without text",
                                    format_count(status.content_failed as u64)
                                ),
                                palette.faint,
                            ))
                            .sense(egui::Sense::click()),
                        )
                        .on_hover_text(
                            "Files from which no text could be read. Click for details.",
                        );
                    if label.clicked() {
                        self.show_problems = !self.show_problems;
                    }
                }
                if status.ocr.enabled && status.ocr.reader.is_none() && status.ocr.waiting > 0 {
                    let label = ui
                        .add(
                            egui::Label::new(small(
                                &format!(
                                    "{} scans not read",
                                    format_count(status.ocr.waiting as u64)
                                ),
                                palette.warning,
                            ))
                            .sense(egui::Sense::click()),
                        )
                        .on_hover_text(format!(
                            "Scanned documents and pictures are found by name only: nothing \
                             on this computer can read them yet.\n\n{}\n\nClick for the settings.",
                            ocr::how_to_get_one()
                        ));
                    if label.clicked() {
                        self.settings.open_scans(&self.engine, &self.desktop);
                    }
                }
                if !status.missing_roots.is_empty() {
                    ui.label(small(
                        &format!("{} folder(s) unavailable", status.missing_roots.len()),
                        palette.warning,
                    ))
                    .on_hover_text(status.missing_roots.join("\n"));
                }
            });
        });
        ui.add_space(2.0);
    }

    fn central(&mut self, ui: &mut Ui, palette: &Palette) {
        let ctx = ui.ctx().clone();
        let Some(set) = self.results.set().cloned() else {
            ui.centered_and_justified(|ui| {
                ui.spinner();
            });
            return;
        };
        if set.results.hits.is_empty() {
            self.empty_state(ui, &set, palette);
            return;
        }
        corrections_notice(ui, &set.results.corrections, palette);
        let suggestion = self
            .hint
            .as_ref()
            .filter(|hint| hint.request == set.request)
            .and_then(|hint| hint.suggestion.as_ref());
        if let Some(suggestion) = suggestion {
            if suggestion_notice(ui, suggestion, palette) {
                self.query = suggestion.text.clone();
                self.focus_search = true;
                self.submit_search(false);
            }
        }
        for action in self.results.ui(ui, palette) {
            match action {
                RowAction::Select(row) => self.results.select(Some(row), false),
                RowAction::Open(row) => {
                    self.results.select(Some(row), false);
                    self.open_row(row);
                }
                RowAction::Reveal(row) => self.reveal_row(row),
                RowAction::CopyPath(row) => self.copy_path(&ctx, row),
                RowAction::CopyName(row) => self.copy_name(&ctx, row),
                RowAction::Sort(key) => self.change_sort(key),
            }
        }
    }

    fn empty_state(&mut self, ui: &mut Ui, set: &ResultSet, palette: &Palette) {
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() * 0.28).max(10.0));
            if set.request.text.trim().is_empty() {
                if self.status.busy {
                    ui.spinner();
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("Building the index…")
                            .size(16.0)
                            .color(palette.dim),
                    );
                } else {
                    ui.label(
                        RichText::new("The index is empty")
                            .size(16.0)
                            .color(palette.dim),
                    );
                }
                return;
            }
            ui.label(RichText::new("No results").size(18.0).strong());
            ui.add_space(4.0);
            let mut hints: Vec<&str> = Vec::new();
            if self.status.busy {
                let only_scans = self.status.scanning.is_none()
                    && self.status.content_pending == 0
                    && self.status.ocr.reading;
                hints.push(if only_scans {
                    "Scanned documents are still being read — more may appear."
                } else {
                    "Indexing is still in progress — more files will appear."
                });
            }
            match self.state.mode {
                1 => {
                    hints.push("Only names are searched. Switch to All to search inside files too.")
                }
                2 => hints.push("Only contents are searched. Switch to All to search names too."),
                _ => {}
            }
            if self.state.whole_word || self.state.match_case || self.state.regex {
                hints.push("Match case, whole words or regular expression is switched on.");
            }
            if hints.is_empty() {
                hints.push("Try fewer or shorter words.");
            }
            for hint in hints {
                ui.label(RichText::new(hint).color(palette.dim));
            }
        });
    }

    fn problems_window(&mut self, ctx: &egui::Context, palette: &Palette) {
        if !self.show_problems {
            return;
        }
        let mut open = true;
        egui::Window::new("Files without text")
            .open(&mut open)
            .default_size([620.0, 360.0])
            .collapsible(false)
            .show(ctx, |ui| {
                ui.label(
                    RichText::new(
                        "These files are found by name only: no text could be read from them. \
                         Typical reasons are password protection, damaged files and scans \
                         without legible writing. Pages that text recognition could not \
                         read are listed here too.",
                    )
                    .color(palette.dim),
                );
                ui.add_space(4.0);
                egui::ScrollArea::vertical()
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        if self.status.recent_errors.is_empty() {
                            ui.label(
                                RichText::new("No details recorded in this session.")
                                    .color(palette.faint),
                            );
                        }
                        for (path, reason) in self.status.recent_errors.iter().rev() {
                            ui.add(egui::Label::new(path.as_str()).truncate());
                            ui.label(small(reason, palette.dim));
                            ui.add_space(4.0);
                        }
                    });
            });
        self.show_problems = open;
    }

    /// Asked the first time the window is closed.
    fn closing_question(&mut self, ctx: &egui::Context, palette: &Palette) {
        if !self.asking_about_closing {
            return;
        }
        let mut answer: Option<bool> = None;
        let frame = egui::Frame::popup(&ctx.global_style()).inner_margin(egui::Margin::same(18));
        let modal = egui::Modal::new(egui::Id::unique("closing")).frame(frame);
        let response = modal.show(ctx, |ui| {
            ui.set_width(440.0_f32.min(ctx.content_rect().width() - 72.0));
            ui.heading("Keep Anything running?");
            ui.add_space(6.0);
            ui.label(
                "Running in the background, Anything keeps its index up to date \
                 and is there the moment you need it.",
            );
            ui.add_space(6.0);
            for line in self.ways_back() {
                ui.label(RichText::new(line).color(palette.dim));
            }
            let program = self.desktop.program();
            if program.is_some_and(|program| !program.starts_at_login()) {
                ui.add_space(8.0);
                ui.checkbox(
                    &mut self.closing_start_at_login,
                    "Also start Anything when I sign in",
                );
            }
            ui.add_space(10.0);
            ui.label(small(
                "You can change this in the settings at any time.",
                palette.faint,
            ));
            ui.add_space(8.0);
            ui.separator();
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Keep running").clicked() {
                        answer = Some(true);
                    }
                    if ui.button("Quit").clicked() {
                        answer = Some(false);
                    }
                });
            });
        });
        if let Some(keep_running) = answer {
            self.asking_about_closing = false;
            let mut prefs = self.desktop.prefs();
            prefs.asked_about_closing = true;
            prefs.keep_running = keep_running;
            self.desktop.set_prefs(prefs);
            if keep_running {
                if std::mem::take(&mut self.closing_start_at_login) {
                    let started = self
                        .desktop
                        .program()
                        .map_or(Ok(()), |program| program.start_at_login(true));
                    if let Err(e) = started {
                        self.toast(e, true);
                    }
                }
                self.hide_window(ctx);
            } else {
                self.desktop.send(Command::Quit);
            }
        } else if response.should_close() {
            // Dismissed: the window stays, and the question comes again.
            self.asking_about_closing = false;
        }
    }

    /// How to get the window back, for the closing question.
    fn ways_back(&self) -> Vec<String> {
        let mut ways = Vec::new();
        let hotkey = self.desktop.hotkey_state();
        if let crate::desktop::HotkeyState::Active(hotkey) = &hotkey {
            ways.push(format!("Press {hotkey} to bring the window back."));
        }
        if self.desktop.tray_visible() {
            ways.push(if cfg!(target_os = "macos") {
                "Click the Anything icon in the menu bar, or the one in the Dock.".to_string()
            } else {
                "Click the Anything icon in the notification area.".to_string()
            });
        }
        if !matches!(hotkey, crate::desktop::HotkeyState::Active(_)) {
            ways.push("Start Anything again, as you did the first time.".to_string());
        }
        ways.iter()
            .enumerate()
            .map(|(i, way)| {
                let way = match i {
                    0 => way.clone(),
                    // "Or click …"
                    _ => format!("Or {}{}", way[..1].to_lowercase(), &way[1..]),
                };
                format!("\u{2022}  {way}")
            })
            .collect()
    }

    fn toast_ui(&mut self, ctx: &egui::Context, palette: &Palette) {
        let Some(toast) = &self.toast else {
            return;
        };
        if toast.since.elapsed() >= toast.lifetime {
            self.toast = None;
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(200));
        egui::Area::new(egui::Id::unique("toast"))
            .anchor(Align2::CENTER_BOTTOM, [0.0, -44.0])
            .order(egui::Order::Foreground)
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    let color = if toast.error {
                        palette.error
                    } else {
                        ui.visuals().text_color()
                    };
                    ui.label(RichText::new(&toast.text).color(color));
                });
            });
    }
}

/// "Did you mean …?" above the results. Returns `true` when the suggested
/// search was clicked.
fn suggestion_notice(ui: &mut Ui, suggestion: &Suggestion, palette: &Palette) -> bool {
    let mut clicked = false;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(6.0);
        ui.label(RichText::new("Did you mean ").color(palette.dim));
        let link = RichText::new(&suggestion.text)
            .strong()
            .color(ui.visuals().hyperlink_color);
        clicked = ui
            .link(link)
            .on_hover_text("Search for this instead")
            .clicked();
        ui.label(RichText::new("?").color(palette.dim));
        ui.label(small(
            &format!(
                "    {} {}",
                format_count(suggestion.hits as u64),
                if suggestion.hits == 1 {
                    "result"
                } else {
                    "results"
                }
            ),
            palette.faint,
        ));
    });
    ui.add_space(2.0);
    ui.separator();
    clicked
}

/// Says which misspelt words were replaced, above the results they found.
fn corrections_notice(ui: &mut Ui, corrections: &[Correction], palette: &Palette) {
    if corrections.is_empty() {
        return;
    }
    let plain = |text: &str| RichText::new(text).color(palette.dim);
    let word = |text: &str| RichText::new(text).strong();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(6.0);
        for (i, correction) in corrections.iter().enumerate() {
            ui.label(plain(if i == 0 {
                "Nothing found for "
            } else {
                " and for "
            }));
            ui.label(word(&correction.typed));
            ui.label(plain(" \u{2014} showing "));
            for (j, used) in correction.used.iter().enumerate() {
                if j > 0 {
                    ui.label(plain(if j + 1 == correction.used.len() {
                        " and "
                    } else {
                        ", "
                    }));
                }
                ui.label(word(used));
            }
        }
        ui.label(plain(".  "));
        ui.label(small("Why?", palette.faint)).on_hover_text(
            "The search found nothing as typed, so similar words that do occur were \
             tried instead. Put a word in quotes to search for exactly that word, or \
             switch this off in the settings.",
        );
    });
    ui.add_space(2.0);
    ui.separator();
}

fn small(text: &str, color: egui::Color32) -> RichText {
    RichText::new(text).size(12.5).color(color)
}

/// In a read-only instance, follow the index that the owning instance keeps
/// writing.
fn spawn_reloader(engine: Arc<Engine>, ctx: egui::Context, stop: Arc<AtomicBool>) {
    let table = engine.paths().table_file();
    let meta = engine.paths().content_dir().join("meta.json");
    let stamp = move || {
        let time = |path: &std::path::Path| std::fs::metadata(path).and_then(|m| m.modified()).ok();
        (time(&table), time(&meta))
    };
    let _ = std::thread::Builder::new()
        .name("reload".into())
        .spawn(move || {
            let mut seen = stamp();
            while !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_secs(2));
                let now = stamp();
                if now != seen {
                    seen = now;
                    if engine.reload().is_ok() {
                        ctx.request_repaint();
                    }
                }
            }
        });
}

/// The window's X11 id, if it is an X11 window.
#[cfg(all(unix, not(target_os = "macos")))]
fn x11_window_id(frame: &eframe::Frame) -> Option<u32> {
    use raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
    match frame.window_handle().ok()?.as_raw() {
        RawWindowHandle::Xlib(handle) => u32::try_from(handle.window).ok(),
        RawWindowHandle::Xcb(handle) => Some(handle.window.get()),
        _ => None,
    }
}

#[cfg(not(all(unix, not(target_os = "macos"))))]
fn x11_window_id(_frame: &eframe::Frame) -> Option<u32> {
    None
}

impl eframe::App for AnythingApp {
    /// Runs before every frame, and also while the window is hidden.
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.inspect_window(frame);
        self.hide_new_window(ctx);
        self.handle_commands(ctx);
        self.handle_close(ctx);
        self.keep_raising(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        if self.presence == Presence::Hidden {
            // The toolkit also runs the interface of a hidden window when
            // something asks for a repaint. There is nobody to show it to,
            // and nothing may ask again: in the background the program
            // sleeps until it is called (see `logic`).
            return;
        }
        let ctx = ui.ctx().clone();
        self.poll(&ctx);
        let palette = Palette::of(ui.visuals());

        let needs_welcome = !self.engine.is_read_only()
            && self.engine.config().roots.is_empty()
            && self.status.entries == 0;
        if !needs_welcome {
            self.handle_keys(&ctx);
        }

        egui::Panel::bottom("status").show(ui, |ui| self.status_bar(ui, &palette, needs_welcome));
        self.update_notice(ui, &palette);
        if needs_welcome {
            egui::CentralPanel::default()
                .show(ui, |ui| self.welcome.ui(ui, &self.engine, &palette));
        } else {
            egui::Panel::top("search").show(ui, |ui| self.search_bar(ui, &palette));
            if self.state.show_preview {
                let selected = self
                    .results
                    .selected_id()
                    .and_then(|id| self.results.row_info(id));
                self.preview.show(self.results.set(), selected);
                self.preview.as_pages = self.state.preview_pages;
                let width = ui.available_width();
                egui::Panel::right("preview")
                    .resizable(true)
                    .default_size((width * 0.4).clamp(280.0, 640.0))
                    .min_size(240.0)
                    .show(ui, |ui| {
                        let action = self.preview.ui(ui, &palette);
                        self.state.preview_pages = self.preview.as_pages;
                        if let Some(action) = action {
                            if let Some(row) = self.results.selected() {
                                match action {
                                    PreviewAction::Open => self.open_row(row),
                                    PreviewAction::Reveal => self.reveal_row(row),
                                    PreviewAction::CopyPath => self.copy_path(&ctx, row),
                                }
                            }
                        }
                    });
            }
            egui::CentralPanel::default().show(ui, |ui| self.central(ui, &palette));
        }

        let status = self.status.clone();
        let typo_tolerance = self.state.typo_tolerance;
        let program = settings::Program {
            engine: &self.engine,
            desktop: &self.desktop,
            updater: &self.updater,
        };
        if self
            .settings
            .ui(&ctx, &program, &status, &mut self.state, &palette)
        {
            self.toast("Settings saved", false);
        }
        let link = self.settings.take_link();
        self.follow(link.map(update::ui::Action::Open));
        self.closing_question(&ctx, &palette);
        if self.state.typo_tolerance != typo_tolerance {
            self.submit_search(true);
        }
        self.problems_window(&ctx, &palette);
        self.toast_ui(&ctx, &palette);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, eframe::APP_KEY, &self.state);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // The index keeps running: whether the program ends is for `main`
        // to decide.
        self.stop_reloader.store(true, Ordering::Relaxed);
        self.desktop.detach();
    }
}
