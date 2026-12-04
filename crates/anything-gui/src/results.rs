//! The results list: a virtualised table that stays fast with millions of
//! rows. Entry details are looked up only for visible rows, and content
//! snippets are loaded on background threads.

use std::collections::HashMap;
use std::sync::mpsc;
use std::sync::Arc;

use anything_core::content::ContentPlan;
use anything_core::engine::Engine;
use anything_core::search::{highlight_name, SearchRequest, SearchResults, SortKey};
use anything_core::table::EntryInfo;
use anything_core::text::format_size;
use anything_core::textmatch::Snippet;
use eframe::egui::{
    self, pos2, text::LayoutJob, Align, Color32, FontId, Layout, Rect, Sense, TextFormat, Ui,
};
use egui_extras::{Column, TableBuilder};

use crate::icons::{self, Symbol};
use crate::theme::Palette;
use crate::workers::Stack;

/// The outcome of one search, shared between the list and the preview.
pub struct ResultSet {
    /// Increases with every completed search.
    pub generation: u64,
    pub request: SearchRequest,
    pub results: SearchResults,
}

/// Details of one visible row.
pub struct RowInfo {
    pub info: EntryInfo,
    pub path: String,
    /// The containing folder as shown in the list (home folder shortened).
    pub folder_text: String,
    pub size_text: String,
    pub modified_text: String,
}

impl RowInfo {
    fn new(info: EntryInfo) -> RowInfo {
        RowInfo {
            path: info.path(),
            folder_text: shorten_home(&info.dir),
            size_text: if info.is_dir {
                String::new()
            } else {
                format_size(info.size)
            },
            modified_text: format_time(info.mtime),
            info,
        }
    }
}

/// Replace the user's home folder at the start of `path` with `~`.
pub fn shorten_home(path: &str) -> String {
    static HOME: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    let home = HOME.get_or_init(|| {
        if cfg!(windows) {
            return None;
        }
        directories::UserDirs::new()
            .and_then(|dirs| dirs.home_dir().to_str().map(str::to_string))
            .filter(|home| home.len() > 1)
    });
    if let Some(home) = home {
        if let Some(rest) = path.strip_prefix(home.as_str()) {
            if rest.is_empty() || rest.starts_with('/') {
                return format!("~{rest}");
            }
        }
    }
    path.to_string()
}

/// Local date and time of a file timestamp (nanoseconds since the epoch).
pub fn format_time(ns: i64) -> String {
    if ns == 0 {
        return String::new();
    }
    let secs = ns.div_euclid(1_000_000_000);
    let nanos = ns.rem_euclid(1_000_000_000) as u32;
    chrono::DateTime::from_timestamp(secs, nanos)
        .map(|utc| {
            utc.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_default()
}

enum SnippetSlot {
    Loading,
    Ready(Option<Snippet>),
}

struct SnippetJob {
    generation: u64,
    id: u64,
    plan: Arc<ContentPlan>,
}

struct SnippetDone {
    generation: u64,
    id: u64,
    snippet: Option<Snippet>,
}

/// What the user did in the list this frame.
pub enum RowAction {
    Select(usize),
    Open(usize),
    Reveal(usize),
    CopyPath(usize),
    CopyName(usize),
    Sort(SortKey),
}

pub struct ResultsView {
    engine: Arc<Engine>,
    set: Option<Arc<ResultSet>>,
    selected: Option<usize>,
    scroll_to: Option<usize>,
    rows: HashMap<u64, Option<Arc<RowInfo>>>,
    snippets: HashMap<u64, SnippetSlot>,
    pool: Stack<SnippetJob>,
    done: mpsc::Receiver<SnippetDone>,
}

const SNIPPET_BYTES: usize = 240;
const HEADER_HEIGHT: f32 = 26.0;
const ONE_LINE: f32 = 26.0;
const TWO_LINES: f32 = 46.0;
const ICON: f32 = 16.0;

impl ResultsView {
    pub fn new(engine: Arc<Engine>, ctx: &egui::Context) -> ResultsView {
        let (tx, done) = mpsc::channel();
        let ctx = ctx.clone();
        let worker_engine = engine.clone();
        let tx = std::sync::Mutex::new(tx);
        let pool = Stack::spawn("snippets", 2, 256, move |job: SnippetJob| {
            let snippet = worker_engine.snippet(&job.plan, job.id, SNIPPET_BYTES);
            let _ = tx.lock().unwrap().send(SnippetDone {
                generation: job.generation,
                id: job.id,
                snippet,
            });
            ctx.request_repaint();
        });
        ResultsView {
            engine,
            set: None,
            selected: None,
            scroll_to: None,
            rows: HashMap::new(),
            snippets: HashMap::new(),
            pool,
            done,
        }
    }

    pub fn set(&self) -> Option<&Arc<ResultSet>> {
        self.set.as_ref()
    }

    pub fn len(&self) -> usize {
        self.set.as_ref().map_or(0, |set| set.results.hits.len())
    }

    pub fn selected(&self) -> Option<usize> {
        self.selected
    }

    /// Id of the selected entry.
    pub fn selected_id(&self) -> Option<u64> {
        let set = self.set.as_ref()?;
        set.results.hits.get(self.selected?).map(|hit| hit.id)
    }

    pub fn id_at(&self, row: usize) -> Option<u64> {
        self.set.as_ref()?.results.hits.get(row).map(|hit| hit.id)
    }

    /// Replace the results. With `keep_selection` (a refresh of the same
    /// query) the selected entry stays selected if it is still listed.
    pub fn show(&mut self, set: Arc<ResultSet>, keep_selection: bool) {
        let previous = if keep_selection {
            self.selected_id()
        } else {
            None
        };
        self.selected =
            previous.and_then(|id| set.results.hits.iter().position(|hit| hit.id == id));
        if !keep_selection {
            self.scroll_to = Some(0);
        }
        self.set = Some(set);
        self.rows.clear();
        self.snippets.clear();
        self.pool.clear();
    }

    /// Forget cached row details (the index changed).
    pub fn invalidate_rows(&mut self) {
        self.rows.clear();
    }

    pub fn select(&mut self, row: Option<usize>, scroll: bool) {
        let len = self.len();
        self.selected = row.filter(|&r| r < len);
        if scroll {
            self.scroll_to = self.selected;
        }
    }

    /// Move the selection by `delta` rows (keyboard navigation).
    pub fn move_selection(&mut self, delta: isize) {
        let len = self.len();
        if len == 0 {
            return;
        }
        let next = match self.selected {
            None if delta >= 0 => 0,
            None => len - 1,
            Some(current) => (current as isize + delta).clamp(0, len as isize - 1) as usize,
        };
        self.select(Some(next), true);
    }

    pub fn row_info(&mut self, id: u64) -> Option<Arc<RowInfo>> {
        let engine = &self.engine;
        self.rows
            .entry(id)
            .or_insert_with(|| engine.entry(id).map(|info| Arc::new(RowInfo::new(info))))
            .clone()
    }

    fn take_finished_snippets(&mut self) {
        let generation = self.set.as_ref().map_or(0, |set| set.generation);
        while let Ok(done) = self.done.try_recv() {
            if done.generation == generation {
                self.snippets
                    .insert(done.id, SnippetSlot::Ready(done.snippet));
            }
        }
    }

    fn snippet(&mut self, id: u64) -> Option<&Snippet> {
        let set = self.set.as_ref()?;
        if let std::collections::hash_map::Entry::Vacant(slot) = self.snippets.entry(id) {
            slot.insert(SnippetSlot::Loading);
            let dropped = self.pool.push(SnippetJob {
                generation: set.generation,
                id,
                plan: set.results.plan.clone(),
            });
            if let Some(job) = dropped {
                // It scrolled out of view long ago; ask again if it returns.
                self.snippets.remove(&job.id);
            }
        }
        match self.snippets.get(&id) {
            Some(SnippetSlot::Ready(Some(snippet))) => Some(snippet),
            _ => None,
        }
    }

    /// Draw the table. Returns what the user did.
    pub fn ui(&mut self, ui: &mut Ui, palette: &Palette) -> Vec<RowAction> {
        self.take_finished_snippets();
        let mut actions = Vec::new();
        let Some(set) = self.set.clone() else {
            return actions;
        };
        let total = set.results.hits.len();
        let two_lines = set.results.content_hits > 0;
        let row_height = if two_lines { TWO_LINES } else { ONE_LINE };
        let sort = set.request.sort;
        let reverse = set.request.reverse;
        let match_case = set.request.options.match_case;

        let body_font = FontId::proportional(14.0);
        let small_font = FontId::proportional(12.5);
        let text_color = ui.visuals().text_color();
        let strong_color = ui.visuals().strong_text_color();
        // Snippets may run under the other columns up to the scroll bar.
        let full_right = ui.available_rect_before_wrap().right() - 14.0;
        let selected = self.selected;
        // Column separators run through the snippet lines: keep them faint.
        let line = &mut ui.visuals_mut().widgets.noninteractive.bg_stroke.color;
        *line = line.gamma_multiply(0.35);

        let mut table = TableBuilder::new(ui)
            .id_salt("results")
            .striped(false)
            .resizable(true)
            .sense(Sense::click())
            .cell_layout(Layout::left_to_right(Align::Center))
            .auto_shrink(false)
            .min_scrolled_height(0.0)
            .column(Column::initial(340.0).at_least(140.0).clip(true))
            .column(Column::remainder().at_least(120.0).clip(true))
            .column(Column::initial(84.0).at_least(56.0).clip(true))
            .column(Column::initial(132.0).at_least(80.0).clip(true));
        if let Some(row) = self.scroll_to.take() {
            if row < total {
                table = table.scroll_to_row(row, None);
            }
        }

        table
            .header(HEADER_HEIGHT, |mut header| {
                for (label, key) in [
                    ("Name", SortKey::Name),
                    ("Folder", SortKey::Path),
                    ("Size", SortKey::Size),
                    ("Modified", SortKey::Modified),
                ] {
                    header.col(|ui| {
                        // The whole cell is the button.
                        let rect = ui.max_rect();
                        let response = ui
                            .interact(rect, ui.scope_id().with(("sort", label)), Sense::click())
                            .on_hover_text(format!("Sort by {}", label.to_lowercase()));
                        let color = if sort == key {
                            strong_color
                        } else if response.hovered() {
                            text_color
                        } else {
                            palette.dim
                        };
                        let text = ui.painter().text(
                            pos2(rect.left() + 4.0, rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            label,
                            FontId::proportional(12.5),
                            color,
                        );
                        if sort == key {
                            let arrow = Rect::from_center_size(
                                pos2(text.right() + 10.0, rect.center().y),
                                egui::vec2(8.0, 8.0),
                            );
                            let symbol = if reverse { Symbol::Down } else { Symbol::Up };
                            icons::paint_symbol(ui.painter(), arrow, symbol, color);
                        }
                        if response.clicked() {
                            actions.push(RowAction::Sort(key));
                        }
                    });
                }
            })
            .body(|body| {
                body.rows(row_height, total, |mut row| {
                    let index = row.index();
                    let hit = set.results.hits[index];
                    let info = self.row_info(hit.id);
                    row.set_selected(selected == Some(index));
                    // Where the snippet goes; it is painted after all cells
                    // so that it can run underneath the other columns.
                    let mut snippet_at: Option<egui::Pos2> = None;

                    // Name, with the snippet underneath.
                    row.col(|ui| {
                        let cell = ui.max_rect();
                        let line_y = if two_lines {
                            cell.top() + 5.0
                        } else {
                            cell.center().y - 9.0
                        };
                        let Some(info) = &info else {
                            paint_line(
                                ui,
                                cell.left() + 4.0,
                                line_y,
                                cell.width() - 4.0,
                                plain_job("(no longer in the index)", &body_font, palette.faint),
                            );
                            return;
                        };
                        let icon_rect = Rect::from_min_size(
                            pos2(cell.left() + 4.0, line_y + 1.0),
                            egui::vec2(ICON, ICON),
                        );
                        icons::paint_category(ui.painter(), icon_rect, info.info.category);
                        let text_left = icon_rect.right() + 7.0;
                        let marks = if hit.name_match() {
                            highlight_name(
                                &info.info.name,
                                &set.results.name_terms,
                                &set.results.name_globs,
                                match_case,
                            )
                        } else {
                            Vec::new()
                        };
                        paint_line(
                            ui,
                            text_left,
                            line_y,
                            cell.right() - text_left,
                            highlighted_job(
                                &info.info.name,
                                &marks,
                                &body_font,
                                strong_color,
                                palette,
                            ),
                        );
                        if two_lines && hit.content_match() {
                            snippet_at = Some(pos2(text_left, line_y + 21.0));
                        }
                    });
                    // Folder.
                    row.col(|ui| {
                        if let Some(info) = &info {
                            let cell = ui.max_rect();
                            let line_y = if two_lines {
                                cell.top() + 6.0
                            } else {
                                cell.center().y - 8.0
                            };
                            paint_path(
                                ui,
                                cell.left() + 2.0,
                                line_y,
                                cell.width() - 6.0,
                                &info.folder_text,
                                &small_font,
                                palette.dim,
                            );
                        }
                    });
                    // Size.
                    row.col(|ui| {
                        if let Some(info) = &info {
                            let cell = ui.max_rect();
                            let line_y = if two_lines {
                                cell.top() + 6.0
                            } else {
                                cell.center().y - 8.0
                            };
                            let job = plain_job(&info.size_text, &small_font, palette.dim);
                            let galley = ui.painter().layout_job(job);
                            let x = (cell.right() - 8.0 - galley.size().x).max(cell.left());
                            ui.painter().galley(pos2(x, line_y), galley, text_color);
                        }
                    });
                    // Modified.
                    row.col(|ui| {
                        if let Some(info) = &info {
                            let cell = ui.max_rect();
                            let line_y = if two_lines {
                                cell.top() + 6.0
                            } else {
                                cell.center().y - 8.0
                            };
                            paint_line(
                                ui,
                                cell.left() + 2.0,
                                line_y,
                                cell.width() - 4.0,
                                plain_job(&info.modified_text, &small_font, palette.dim),
                            );
                        }
                        if let Some(origin) = snippet_at {
                            if let Some(snippet) = self.snippet(hit.id) {
                                let mut job = highlighted_job(
                                    &snippet.text,
                                    &snippet.highlights,
                                    &small_font,
                                    palette.dim,
                                    palette,
                                );
                                let wide = Rect::from_x_y_ranges(
                                    origin.x..=full_right.max(origin.x + 40.0),
                                    ui.clip_rect().y_range(),
                                );
                                job.wrap =
                                    egui::text::TextWrapping::truncate_at_width(wide.width());
                                let painter =
                                    egui::Painter::new(ui.ctx().clone(), ui.layer_id(), wide);
                                let galley = painter.layout_job(job);
                                painter.galley(origin, galley, palette.dim);
                            }
                        }
                    });

                    let mut response = row.response();
                    if let Some(info) = &info {
                        response = response.on_hover_text(&info.path);
                    }
                    if response.double_clicked() {
                        actions.push(RowAction::Open(index));
                    } else if response.clicked() || response.secondary_clicked() {
                        actions.push(RowAction::Select(index));
                    }
                    response.context_menu(|ui| {
                        ui.set_min_width(190.0);
                        if ui.button("Open").clicked() {
                            actions.push(RowAction::Open(index));
                            ui.close();
                        }
                        if ui.button(crate::platform::SHOW_IN_FOLDER).clicked() {
                            actions.push(RowAction::Reveal(index));
                            ui.close();
                        }
                        ui.separator();
                        if ui.button("Copy full path").clicked() {
                            actions.push(RowAction::CopyPath(index));
                            ui.close();
                        }
                        if ui.button("Copy name").clicked() {
                            actions.push(RowAction::CopyName(index));
                            ui.close();
                        }
                    });
                });
            });
        actions
    }
}

fn plain_job(text: &str, font: &FontId, color: Color32) -> LayoutJob {
    LayoutJob::simple_singleline(text.to_string(), font.clone(), color)
}

/// A single-line job with the given byte ranges marked as matches.
pub fn highlighted_job(
    text: &str,
    marks: &[(usize, usize)],
    font: &FontId,
    color: Color32,
    palette: &Palette,
) -> LayoutJob {
    let normal = TextFormat::simple(font.clone(), color);
    let marked = TextFormat {
        background: palette.match_bg,
        ..TextFormat::simple(font.clone(), palette.match_fg)
    };
    let mut job = LayoutJob {
        break_on_newline: false,
        ..Default::default()
    };
    let mut pos = 0;
    for &(start, end) in marks {
        if start < pos || end > text.len() || start >= end {
            continue;
        }
        if !text.is_char_boundary(start) || !text.is_char_boundary(end) {
            continue;
        }
        if start > pos {
            job.append(&text[pos..start], 0.0, normal.clone());
        }
        job.append(&text[start..end], 0.0, marked.clone());
        pos = end;
    }
    if pos < text.len() {
        job.append(&text[pos..], 0.0, normal);
    }
    job
}

/// Paint a path on one line. When it does not fit, the beginning is cut
/// (at a separator where possible) because the end says more.
fn paint_path(ui: &Ui, x: f32, y: f32, width: f32, path: &str, font: &FontId, color: Color32) {
    if width <= 4.0 {
        return;
    }
    let painter = ui.painter();
    let full = painter.layout_job(plain_job(path, font, color));
    if full.size().x <= width {
        painter.galley(pos2(x, y), full, color);
        return;
    }
    // Estimate how many characters fit, then cut at the next separator.
    let chars = path.chars().count();
    let keep = ((width / full.size().x) * chars as f32).floor() as usize;
    let mut keep = keep.saturating_sub(2).max(1);
    loop {
        let skip = chars - keep.min(chars);
        let mut start = path.char_indices().nth(skip).map_or(path.len(), |(i, _)| i);
        if let Some(separator) = path[start..].find(['/', '\\']) {
            // Prefer a clean component boundary when it costs little.
            if separator <= 12 {
                start += separator;
            }
        }
        let text = format!("…{}", &path[start..]);
        let galley = painter.layout_job(plain_job(&text, font, color));
        if galley.size().x <= width || keep <= 1 {
            painter.galley(pos2(x, y), galley, color);
            return;
        }
        keep = keep * 9 / 10;
    }
}

/// Paint one truncated line of text at (`x`, `y`).
fn paint_line(ui: &Ui, x: f32, y: f32, width: f32, mut job: LayoutJob) {
    if width <= 4.0 {
        return;
    }
    job.wrap = egui::text::TextWrapping::truncate_at_width(width);
    let galley = ui.painter().layout_job(job);
    ui.painter()
        .galley(pos2(x, y), galley, ui.visuals().text_color());
}
