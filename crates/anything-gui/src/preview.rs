//! The preview pane: details of the selected file and its indexed text with
//! every match of the query highlighted.

use std::sync::mpsc;
use std::sync::Arc;

use anything_core::content::ContentPlan;
use anything_core::engine::Engine;
use anything_core::filetypes::{Category, ContentKind};
use anything_core::query::SearchOptions;
use anything_core::search::Preview;
use anything_core::table::ContentState;
use eframe::egui::{
    self, text::CCursor, text::LayoutJob, Align, Color32, FontId, RichText, ScrollArea, TextFormat,
    Ui,
};

use crate::icons::{self, Symbol};
use crate::results::{ResultSet, RowInfo};
use crate::theme::Palette;
use crate::workers::Latest;

/// Upper bound of text loaded for one preview.
const MAX_TEXT_BYTES: usize = 8 << 20;
/// Upper bound of matches located in one document.
const MAX_MATCHES: usize = 10_000;
/// Text shown at once; longer documents are paged.
const PAGE_BYTES: usize = 96 << 10;
const WAITING_FOR_RECOGNITION: &str =
    "A scan: its text has not been read yet. Text recognition works through \
     scanned documents and pictures in the background, the newest first.";

/// What the preview shows: a file as matched by a particular query.
#[derive(Clone, PartialEq)]
struct Key {
    id: u64,
    mtime: i64,
    size: u64,
    query: String,
    options: SearchOptions,
}

struct Job {
    key: Key,
    plan: Arc<ContentPlan>,
}

struct Done {
    key: Key,
    preview: Option<Preview>,
}

struct Loaded {
    text: String,
    matches: Vec<(usize, usize)>,
    truncated: bool,
    /// Byte ranges of the pages, in order.
    pages: Vec<(usize, usize)>,
}

enum Body {
    /// Nothing to show but a remark.
    Note(&'static str),
    Loading,
    Text(Box<Loaded>),
}

/// What the user asked for in the pane.
pub enum PreviewAction {
    Open,
    Reveal,
    CopyPath,
}

pub struct PreviewPane {
    worker: Latest<Job>,
    done: mpsc::Receiver<Done>,
    key: Option<Key>,
    row: Option<Arc<RowInfo>>,
    body: Body,
    page: usize,
    current_match: usize,
    scroll_to_match: bool,
}

impl PreviewPane {
    pub fn new(engine: Arc<Engine>, ctx: &egui::Context) -> PreviewPane {
        let (tx, done) = mpsc::channel();
        let ctx = ctx.clone();
        let worker = Latest::spawn("preview", move |job: Job| {
            let preview = engine.preview(&job.plan, job.key.id, MAX_TEXT_BYTES, MAX_MATCHES);
            let _ = tx.send(Done {
                key: job.key,
                preview,
            });
            ctx.request_repaint();
        });
        PreviewPane {
            worker,
            done,
            key: None,
            row: None,
            body: Body::Note(""),
            page: 0,
            current_match: 0,
            scroll_to_match: false,
        }
    }

    /// Point the preview at a row of the current results (or at nothing).
    pub fn show(&mut self, set: Option<&Arc<ResultSet>>, row: Option<Arc<RowInfo>>) {
        let (Some(set), Some(row)) = (set, row) else {
            self.key = None;
            self.row = None;
            self.body = Body::Note("");
            return;
        };
        let key = Key {
            id: row.info.id,
            mtime: row.info.mtime,
            size: row.info.size,
            query: set.request.text.clone(),
            options: set.request.options,
        };
        if self.key.as_ref() == Some(&key) {
            self.row = Some(row);
            return;
        }
        self.page = 0;
        self.current_match = 0;
        self.scroll_to_match = false;
        self.body = if row.info.is_dir {
            Body::Note("Folder")
        } else {
            let picture = row.info.kind == Some(ContentKind::Image);
            match row.info.content {
                // A document with scanned pages may have typed ones too.
                ContentState::Indexed | ContentState::Scanned => {
                    self.worker.submit(Job {
                        key: key.clone(),
                        plan: set.results.plan.clone(),
                    });
                    Body::Loading
                }
                ContentState::Pending if picture => Body::Note(WAITING_FOR_RECOGNITION),
                ContentState::Pending => Body::Note("Waiting to be indexed…"),
                ContentState::Failed if picture => {
                    Body::Note("No writing was found in this picture.")
                }
                ContentState::Failed => Body::Note(
                    "No text could be read from this file. It may be encrypted, damaged, \
                     not a text document, or a scan without legible writing.",
                ),
                ContentState::None => Body::Note("The contents of this file type are not indexed."),
            }
        };
        self.key = Some(key);
        self.row = Some(row);
    }

    fn take_finished(&mut self) {
        while let Ok(done) = self.done.try_recv() {
            if self.key.as_ref() != Some(&done.key) {
                continue;
            }
            let scan = self
                .row
                .as_ref()
                .is_some_and(|row| row.info.content == ContentState::Scanned);
            self.body = match done.preview {
                None if scan => Body::Note(WAITING_FOR_RECOGNITION),
                None => Body::Note("The text of this file is not available."),
                Some(preview) => {
                    let pages = paginate(&preview.text, PAGE_BYTES);
                    let loaded = Loaded {
                        text: preview.text,
                        matches: preview.highlights,
                        truncated: preview.truncated,
                        pages,
                    };
                    self.current_match = 0;
                    self.page = loaded
                        .matches
                        .first()
                        .map_or(0, |m| page_of(&loaded.pages, m.0));
                    self.scroll_to_match = !loaded.matches.is_empty();
                    Body::Text(Box::new(loaded))
                }
            };
        }
    }

    /// Jump to the next (`forward`) or previous match.
    pub fn step_match(&mut self, forward: bool) {
        let Body::Text(loaded) = &self.body else {
            return;
        };
        let count = loaded.matches.len();
        if count == 0 {
            return;
        }
        self.current_match = if forward {
            (self.current_match + 1) % count
        } else {
            (self.current_match + count - 1) % count
        };
        self.page = page_of(&loaded.pages, loaded.matches[self.current_match].0);
        self.scroll_to_match = true;
    }

    pub fn ui(&mut self, ui: &mut Ui, palette: &Palette) -> Option<PreviewAction> {
        self.take_finished();
        let mut action = None;
        let Some(row) = self.row.clone() else {
            ui.centered_and_justified(|ui| {
                ui.label(RichText::new("Select a result to preview it").color(palette.faint));
            });
            return None;
        };

        // Header: what file this is.
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let (icon_rect, _) =
                ui.allocate_exact_size(egui::vec2(22.0, 22.0), egui::Sense::hover());
            icons::paint_category(ui.painter(), icon_rect, row.info.category);
            ui.add(
                egui::Label::new(RichText::new(&row.info.name).size(16.0).strong())
                    .truncate()
                    .selectable(true),
            );
        });
        ui.add(
            egui::Label::new(RichText::new(&row.path).color(palette.dim).size(12.5))
                .wrap()
                .selectable(true),
        );
        let mut facts: Vec<String> = Vec::new();
        if !row.info.is_dir {
            facts.push(row.size_text.clone());
        }
        if !row.modified_text.is_empty() {
            facts.push(format!("Modified {}", row.modified_text));
        }
        facts.push(describe(&row).to_string());
        ui.label(
            RichText::new(facts.join("  ·  "))
                .color(palette.dim)
                .size(12.5),
        );
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            if ui.button("Open").on_hover_text("Enter").clicked() {
                action = Some(PreviewAction::Open);
            }
            if ui
                .button("Show in folder")
                .on_hover_text("Ctrl+Enter")
                .clicked()
            {
                action = Some(PreviewAction::Reveal);
            }
            if ui
                .button("Copy path")
                .on_hover_text("Ctrl+Shift+C")
                .clicked()
            {
                action = Some(PreviewAction::CopyPath);
            }
        });
        ui.add_space(2.0);
        ui.separator();

        let mut step: Option<bool> = None;
        let mut turn_page: Option<usize> = None;
        match &self.body {
            Body::Note(text) => {
                ui.add_space(8.0);
                ui.label(RichText::new(*text).color(palette.dim));
            }
            Body::Loading => {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new("Loading…").color(palette.dim));
                });
            }
            Body::Text(loaded) => {
                // Match navigation.
                let count = loaded.matches.len();
                ui.horizontal(|ui| {
                    if count == 0 {
                        ui.label(
                            RichText::new("No matches in the text (matched by name)")
                                .color(palette.dim)
                                .size(12.5),
                        );
                    } else {
                        if icons::symbol_button(ui, Symbol::Up, 22.0, true)
                            .on_hover_text("Previous match (Shift+F3)")
                            .clicked()
                        {
                            step = Some(false);
                        }
                        if icons::symbol_button(ui, Symbol::Down, 22.0, true)
                            .on_hover_text("Next match (F3)")
                            .clicked()
                        {
                            step = Some(true);
                        }
                        let more = if count >= MAX_MATCHES { "+" } else { "" };
                        ui.label(
                            RichText::new(format!(
                                "Match {} of {}{more}",
                                self.current_match + 1,
                                anything_core::text::format_count(count as u64),
                            ))
                            .color(palette.dim)
                            .size(12.5),
                        );
                    }
                    if loaded.pages.len() > 1 {
                        ui.label(
                            RichText::new(format!(
                                "·  part {} of {}",
                                self.page + 1,
                                loaded.pages.len()
                            ))
                            .color(palette.dim)
                            .size(12.5),
                        );
                    }
                });
                ui.add_space(2.0);

                let page = self.page.min(loaded.pages.len().saturating_sub(1));
                let (start, end) = loaded.pages.get(page).copied().unwrap_or((0, 0));
                let monospace = row.info.kind == Some(ContentKind::Text)
                    && matches!(row.info.category, Category::Code | Category::Text);
                let font = if monospace {
                    FontId::monospace(12.5)
                } else {
                    FontId::proportional(14.0)
                };
                let text_color = ui.visuals().text_color();
                let current = loaded.matches.get(self.current_match).copied();
                let scroll_to_match = std::mem::take(&mut self.scroll_to_match);
                ScrollArea::vertical()
                    .id_salt(("preview-text", page))
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        if page > 0
                            && ui
                                .link(RichText::new("« Earlier text").size(12.5))
                                .clicked()
                        {
                            turn_page = Some(page - 1);
                        }
                        let mut job = page_job(
                            &loaded.text[start..end],
                            start,
                            &loaded.matches,
                            current,
                            &font,
                            text_color,
                            palette,
                        );
                        let width = ui.available_width();
                        job.wrap.max_width = width;
                        let response =
                            ui.add(egui::Label::new(job.clone()).wrap().selectable(true));
                        if scroll_to_match {
                            if let Some((match_start, _)) = current {
                                if (start..end).contains(&match_start) {
                                    let chars = loaded.text[start..match_start].chars().count();
                                    let galley = ui.painter().layout_job(job);
                                    let spot = galley
                                        .pos_from_cursor(CCursor::new(chars))
                                        .translate(response.rect.min.to_vec2());
                                    ui.scroll_to_rect(
                                        spot.expand2(egui::vec2(0.0, 40.0)),
                                        Some(Align::Center),
                                    );
                                }
                            }
                        }
                        if page + 1 < loaded.pages.len() {
                            if ui.link(RichText::new("More text »").size(12.5)).clicked() {
                                turn_page = Some(page + 1);
                            }
                        } else if loaded.truncated {
                            ui.label(
                                RichText::new("The preview ends here; the file is longer.")
                                    .color(palette.faint)
                                    .size(12.5),
                            );
                        }
                    });
            }
        }
        if let Some(forward) = step {
            self.step_match(forward);
        }
        if let Some(page) = turn_page {
            self.page = page;
        }
        action
    }
}

fn describe(row: &RowInfo) -> &'static str {
    if row.info.is_dir {
        return "Folder";
    }
    match row.info.kind {
        Some(ContentKind::Pdf) => "PDF document",
        Some(ContentKind::Docx | ContentKind::Doc) => "Word document",
        Some(ContentKind::Xlsx | ContentKind::Xls) => "Excel workbook",
        Some(ContentKind::Pptx | ContentKind::Ppt) => "PowerPoint presentation",
        Some(ContentKind::Odf) => "OpenDocument file",
        Some(ContentKind::Epub) => "E-book",
        Some(ContentKind::Rtf) => "Rich text document",
        Some(ContentKind::Html) => "Web page",
        // Pictures are named by their category, read or not.
        Some(ContentKind::Text | ContentKind::Image) | None => row.info.category.label(),
    }
}

/// Split `text` into pages of at most `page_bytes` bytes, preferably at
/// line ends.
fn paginate(text: &str, page_bytes: usize) -> Vec<(usize, usize)> {
    let mut pages = Vec::new();
    let mut start = 0;
    while start < text.len() {
        let mut end = (start + page_bytes).min(text.len());
        if end < text.len() {
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            if let Some(newline) = text[start..end].rfind('\n') {
                if newline > page_bytes / 2 {
                    end = start + newline + 1;
                }
            }
            if end == start {
                // A single character wider than the page: cannot happen with
                // sane page sizes, but never loop forever.
                end = text.len();
            }
        }
        pages.push((start, end));
        start = end;
    }
    if pages.is_empty() {
        pages.push((0, 0));
    }
    pages
}

/// Index of the page containing byte `offset`.
fn page_of(pages: &[(usize, usize)], offset: usize) -> usize {
    pages
        .partition_point(|&(_, end)| end <= offset)
        .min(pages.len().saturating_sub(1))
}

/// Lay out one page of text with its matches highlighted. `offset` is the
/// position of `page` in the whole text, which `matches` refer to.
fn page_job(
    page: &str,
    offset: usize,
    matches: &[(usize, usize)],
    current: Option<(usize, usize)>,
    font: &FontId,
    color: Color32,
    palette: &Palette,
) -> LayoutJob {
    let normal = TextFormat::simple(font.clone(), color);
    let marked = TextFormat {
        background: palette.match_bg,
        ..TextFormat::simple(font.clone(), palette.match_fg)
    };
    let current_format = TextFormat {
        background: palette.current_match_bg,
        ..TextFormat::simple(font.clone(), palette.match_fg)
    };
    let mut job = LayoutJob::default();
    let page_end = offset + page.len();
    let first = matches.partition_point(|&(_, end)| end <= offset);
    let mut pos = 0;
    for &(start, end) in &matches[first..] {
        if start >= page_end {
            break;
        }
        // Clamp to the page; matches never straddle pages by much.
        let local_start = start.saturating_sub(offset).max(pos);
        let local_end = (end - offset).min(page.len());
        if local_start >= local_end
            || !page.is_char_boundary(local_start)
            || !page.is_char_boundary(local_end)
        {
            continue;
        }
        if local_start > pos {
            job.append(&page[pos..local_start], 0.0, normal.clone());
        }
        let format = if Some((start, end)) == current {
            current_format.clone()
        } else {
            marked.clone()
        };
        job.append(&page[local_start..local_end], 0.0, format);
        pos = local_end;
    }
    if pos < page.len() {
        job.append(&page[pos..], 0.0, normal);
    }
    job
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_cover_the_text_and_break_at_lines() {
        let text = "alpha\nbeta\ngamma\ndelta\nepsilon\n";
        let pages = paginate(text, 12);
        assert_eq!(pages.first().unwrap().0, 0);
        assert_eq!(pages.last().unwrap().1, text.len());
        for pair in pages.windows(2) {
            assert_eq!(pair[0].1, pair[1].0);
        }
        for &(start, end) in &pages {
            assert!(end - start <= 12);
            assert!(text[start..end].ends_with('\n'));
        }
        assert_eq!(paginate("", 10), [(0, 0)]);
        // Multi-byte characters are never split.
        let wide = "ééééééééé";
        for &(start, end) in &paginate(wide, 5) {
            assert!(wide.is_char_boundary(start) && wide.is_char_boundary(end));
        }
    }

    #[test]
    fn finds_the_page_of_an_offset() {
        let pages = [(0, 10), (10, 20), (20, 25)];
        assert_eq!(page_of(&pages, 0), 0);
        assert_eq!(page_of(&pages, 9), 0);
        assert_eq!(page_of(&pages, 10), 1);
        assert_eq!(page_of(&pages, 24), 2);
        assert_eq!(page_of(&pages, 99), 2);
    }

    #[test]
    fn page_job_marks_matches_relative_to_the_page() {
        let text = "one two three four";
        let palette = Palette::of(&egui::Visuals::light());
        let font = FontId::proportional(14.0);
        // Page covering "three four", matches on "two" and "four".
        let job = page_job(
            &text[8..],
            8,
            &[(4, 7), (14, 18)],
            Some((14, 18)),
            &font,
            Color32::BLACK,
            &palette,
        );
        assert_eq!(job.text, "three four");
        assert_eq!(job.sections.len(), 2);
        assert_eq!(job.sections[1].format.background, palette.current_match_bg);
    }
}
