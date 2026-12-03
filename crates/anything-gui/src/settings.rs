//! The settings dialog and the first-run welcome screen.

use std::sync::mpsc;
use std::sync::Arc;

use anything_core::config::{normalize_root, Config};
use anything_core::engine::{Engine, Status};
use anything_core::text::{format_count, format_size};
use eframe::egui::{self, RichText, Ui};

use crate::app::UiState;
use crate::platform;
use crate::theme::{Palette, ThemeChoice};

/// Runs the native folder dialog without blocking the interface.
#[derive(Default)]
pub struct FolderPicker {
    pending: Option<mpsc::Receiver<Option<String>>>,
}

impl FolderPicker {
    pub fn is_open(&self) -> bool {
        self.pending.is_some()
    }

    pub fn open(&mut self, ctx: &egui::Context) {
        if self.pending.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("folder-dialog".into())
            .spawn(move || {
                let _ = tx.send(platform::pick_folder(None));
                ctx.request_repaint();
            });
        if spawned.is_ok() {
            self.pending = Some(rx);
        }
    }

    /// The chosen folder, once the dialog has been answered.
    pub fn poll(&mut self) -> Option<String> {
        let rx = self.pending.as_ref()?;
        match rx.try_recv() {
            Ok(choice) => {
                self.pending = None;
                choice
            }
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.pending = None;
                None
            }
        }
    }
}

pub struct SettingsDialog {
    open: bool,
    draft: Config,
    excludes: String,
    new_root: String,
    error: Option<String>,
    picker: FolderPicker,
    /// Start at the top again each time the dialog opens.
    scroll_to_top: bool,
}

impl SettingsDialog {
    pub fn new() -> SettingsDialog {
        SettingsDialog {
            open: false,
            draft: Config::default(),
            excludes: String::new(),
            new_root: String::new(),
            error: None,
            picker: FolderPicker::default(),
            scroll_to_top: false,
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn open(&mut self, engine: &Engine) {
        self.draft = engine.config();
        self.excludes = self.draft.exclude.join("\n");
        self.new_root.clear();
        self.error = None;
        self.open = true;
        self.scroll_to_top = true;
    }

    fn add_root(&mut self, path: &str) {
        match normalize_root(path) {
            Ok(root) if !std::path::Path::new(&root).is_dir() => {
                self.error = Some(format!("{root} is not a folder"));
            }
            Ok(root) => {
                if !self.draft.roots.contains(&root) {
                    self.draft.roots.push(root);
                }
                self.new_root.clear();
                self.error = None;
            }
            Err(e) => self.error = Some(format!("{path}: {e}")),
        }
    }

    /// Show the dialog if it is open. Returns `true` when settings were saved.
    pub fn ui(
        &mut self,
        ctx: &egui::Context,
        engine: &Arc<Engine>,
        status: &Status,
        state: &mut UiState,
        palette: &Palette,
    ) -> bool {
        if !self.open {
            return false;
        }
        if let Some(path) = self.picker.poll() {
            self.add_root(&path);
        }
        let read_only = engine.is_read_only();
        let to_top = std::mem::take(&mut self.scroll_to_top);
        let mut saved = false;
        let mut close = false;
        let frame = egui::Frame::popup(&ctx.global_style()).inner_margin(egui::Margin::same(18));
        let response = egui::Modal::new(egui::Id::unique("settings"))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width(560.0_f32.min(ctx.content_rect().width() - 72.0));
                ui.heading("Settings");
                ui.add_space(6.0);
                let mut area = egui::ScrollArea::vertical()
                    .max_height((ctx.content_rect().height() - 190.0).max(160.0));
                if to_top {
                    area = area.vertical_scroll_offset(0.0);
                }
                area.show(ui, |ui| {
                    if read_only {
                        ui.label(
                            RichText::new(
                                "Another running Anything owns the index, so indexing \
                                 settings can only be changed there.",
                            )
                            .color(palette.warning),
                        );
                        ui.add_space(6.0);
                    }
                    ui.add_enabled_ui(!read_only, |ui| {
                        self.folders_section(ui, ctx, status, palette);
                        ui.add_space(10.0);
                        self.options_section(ui, palette);
                    });
                    ui.add_space(10.0);
                    section_title(ui, "Search");
                    ui.checkbox(
                        &mut state.typo_tolerance,
                        "Try similar words when nothing is found",
                    )
                    .on_hover_text(
                        "A search for \u{201C}recieve\u{201D} that finds nothing shows the \
                         results for \u{201C}receive\u{201D} instead, and says so. Words in \
                         quotes are always searched exactly as typed.",
                    );
                    ui.add_space(10.0);
                    section_title(ui, "Appearance");
                    ui.horizontal(|ui| {
                        ui.label("Theme");
                        let theme = &mut state.theme;
                        egui::ComboBox::from_id_salt("theme")
                            .selected_text(theme.label())
                            .show_ui(ui, |ui| {
                                for choice in ThemeChoice::ALL {
                                    if ui.selectable_value(theme, choice, choice.label()).changed()
                                    {
                                        theme.apply(ctx);
                                    }
                                }
                            });
                    });
                    ui.add_space(10.0);
                    section_title(ui, "Index");
                    ui.label(
                        RichText::new(format!(
                            "{} files and folders · contents of {} files · {} on disk",
                            format_count(status.entries as u64),
                            format_count(status.content_indexed as u64),
                            format_size(status.index_bytes),
                        ))
                        .color(palette.dim),
                    );
                    ui.add(
                        egui::Label::new(
                            RichText::new(engine.paths().data_dir.display().to_string())
                                .color(palette.faint)
                                .size(12.0),
                        )
                        .truncate(),
                    );
                });
                if let Some(error) = &self.error {
                    ui.add_space(4.0);
                    ui.label(RichText::new(error).color(palette.error));
                }
                ui.add_space(8.0);
                ui.separator();
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(!read_only, egui::Button::new("Rescan now"))
                        .on_hover_text("Check all folders for changes (F5)")
                        .clicked()
                    {
                        engine.rescan();
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add_enabled(!read_only, egui::Button::new("Save"))
                            .clicked()
                        {
                            if !self.new_root.trim().is_empty() {
                                let pending = self.new_root.clone();
                                self.add_root(&pending);
                            }
                            if self.error.is_none() {
                                self.draft.exclude = self
                                    .excludes
                                    .lines()
                                    .map(str::trim)
                                    .filter(|line| !line.is_empty())
                                    .map(str::to_string)
                                    .collect();
                                match engine.set_config(self.draft.clone()) {
                                    Ok(()) => {
                                        saved = true;
                                        close = true;
                                    }
                                    Err(e) => {
                                        self.error = Some(format!("Cannot save the settings: {e}"))
                                    }
                                }
                            }
                        }
                        if ui
                            .button(if read_only { "Close" } else { "Cancel" })
                            .clicked()
                        {
                            close = true;
                        }
                    });
                });
            });
        if close || (response.should_close() && !self.picker.is_open()) {
            self.open = false;
        }
        saved
    }

    fn folders_section(
        &mut self,
        ui: &mut Ui,
        ctx: &egui::Context,
        status: &Status,
        palette: &Palette,
    ) {
        section_title(ui, "Indexed folders");
        let mut remove = None;
        if self.draft.roots.is_empty() {
            ui.label(RichText::new("No folders yet. Add one below.").color(palette.dim));
        }
        for (i, root) in self.draft.roots.iter().enumerate() {
            ui.horizontal(|ui| {
                if ui
                    .small_button("Remove")
                    .on_hover_text("Stop indexing this folder")
                    .clicked()
                {
                    remove = Some(i);
                }
                let missing = status.missing_roots.contains(root);
                let text = RichText::new(root).color(if missing {
                    palette.warning
                } else {
                    ui.visuals().text_color()
                });
                let label = ui.add(egui::Label::new(text).truncate());
                if missing {
                    label.on_hover_text(
                        "This folder is not available right now. Its index is kept.",
                    );
                }
            });
        }
        if let Some(i) = remove {
            self.draft.roots.remove(i);
        }
        ui.horizontal(|ui| {
            let browse = ui
                .add_enabled(!self.picker.is_open(), egui::Button::new("Add folder…"))
                .clicked();
            if browse {
                self.picker.open(ctx);
            }
            let add_typed = ui.button("Add").clicked();
            let edit = ui.add(
                egui::TextEdit::singleline(&mut self.new_root)
                    .hint_text("or type a folder path")
                    .desired_width(f32::INFINITY),
            );
            let entered = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (add_typed || entered) && !self.new_root.trim().is_empty() {
                let path = self.new_root.clone();
                self.add_root(&path);
            }
        });
    }

    fn options_section(&mut self, ui: &mut Ui, palette: &Palette) {
        section_title(ui, "What to index");
        ui.checkbox(
            &mut self.draft.index_contents,
            "Index the text inside files",
        )
        .on_hover_text(
            "PDF, Word, Excel, PowerPoint, OpenDocument, RTF, e-books, web pages, \
                 plain text and source code. Without this only names are searchable.",
        );
        ui.add_enabled_ui(self.draft.index_contents, |ui| {
            ui.checkbox(
                &mut self.draft.index_unknown_as_text,
                "Also try files of unknown type as plain text",
            )
            .on_hover_text("Files that turn out to be binary are skipped.");
            ui.horizontal(|ui| {
                ui.label("Skip the contents of files larger than");
                ui.add(
                    egui::DragValue::new(&mut self.draft.max_file_size_mb)
                        .range(1..=4096)
                        .suffix(" MB"),
                );
            });
        });
        ui.checkbox(
            &mut self.draft.index_hidden,
            "Include hidden files and folders",
        );
        ui.checkbox(&mut self.draft.watch, "Update the index as files change")
            .on_hover_text("Changes are picked up within seconds while Anything is running.");
        ui.add_space(6.0);
        ui.label("Skip files and folders matching (one pattern per line)");
        ui.add(
            egui::TextEdit::multiline(&mut self.excludes)
                .desired_rows(4)
                .desired_width(f32::INFINITY)
                .font(egui::TextStyle::Monospace),
        );
        ui.label(
            RichText::new(
                "A name such as node_modules or *.tmp matches anywhere; \
                 a pattern with a slash such as build/output matches that path.",
            )
            .color(palette.faint)
            .size(12.0),
        );
    }
}

fn section_title(ui: &mut Ui, title: &str) {
    ui.label(RichText::new(title).strong());
    ui.add_space(2.0);
}

/// The screen shown until the first folder is added.
pub struct Welcome {
    path: String,
    error: Option<String>,
    picker: FolderPicker,
    suggestions: Vec<(&'static str, String)>,
}

impl Welcome {
    pub fn new() -> Welcome {
        Welcome {
            path: String::new(),
            error: None,
            picker: FolderPicker::default(),
            suggestions: platform::suggested_folders(),
        }
    }

    fn add(&mut self, engine: &Engine, path: &str) {
        match engine.add_root(path) {
            Ok(_) => {
                self.error = None;
                self.path.clear();
            }
            Err(e) => self.error = Some(format!("Cannot add {path}: {e}")),
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, engine: &Arc<Engine>, palette: &Palette) {
        if let Some(path) = self.picker.poll() {
            self.add(engine, &path);
        }
        let ctx = ui.ctx().clone();
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() * 0.16).max(12.0));
            ui.label(RichText::new("Welcome to Anything").size(28.0).strong());
            ui.add_space(6.0);
            ui.label(
                RichText::new("Find any file in an instant — by its name or by the text inside it.")
                    .size(15.0)
                    .color(palette.dim),
            );
            ui.add_space(22.0);
            ui.label("Choose a folder to index:");
            ui.add_space(6.0);
            let mut chosen: Option<String> = None;
            for (label, path) in &self.suggestions {
                let text = format!("{label}   ·   {path}");
                if ui
                    .add(egui::Button::new(text).min_size(egui::vec2(380.0, 34.0)))
                    .clicked()
                {
                    chosen = Some(path.clone());
                }
            }
            if ui
                .add_enabled(
                    !self.picker.is_open(),
                    egui::Button::new("Choose another folder…").min_size(egui::vec2(380.0, 34.0)),
                )
                .clicked()
            {
                self.picker.open(&ctx);
            }
            ui.add_space(8.0);
            ui.allocate_ui(egui::vec2(380.0, 28.0), |ui| {
                ui.horizontal(|ui| {
                    let add = ui.button("Add").clicked();
                    let edit = ui.add(
                        egui::TextEdit::singleline(&mut self.path)
                            .hint_text("or type a folder path")
                            .desired_width(f32::INFINITY),
                    );
                    let entered = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if (add || entered) && !self.path.trim().is_empty() {
                        chosen = Some(self.path.clone());
                    }
                });
            });
            if let Some(path) = chosen {
                self.add(engine, &path);
            }
            if let Some(error) = &self.error {
                ui.add_space(6.0);
                ui.label(RichText::new(error).color(palette.error));
            }
            ui.add_space(18.0);
            ui.label(
                RichText::new(
                    "Indexes PDF, Word, Excel, PowerPoint, OpenDocument, RTF, e-books, web pages, \
                     plain text and source code.\nYou can add more folders and exclusions later in Settings.",
                )
                .color(palette.faint)
                .size(12.5),
            );
        });
    }
}
