#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod editor;
mod import;
mod local;
mod ocr;
mod register;
mod screens;
mod statement;
#[cfg(test)]
mod tests;

use anyhow::{Context as _, Result};
use chrono::{Local, NaiveDate as Date};
use editor::Editor;
use import::Import;
use local::Worker;
use pulse_ui::{self as p, Shell, eframe, egui::*};
use register::{Book, Kind, Review, Snapshot};
use statement::{Preview, Sheet, money};
use std::{path::PathBuf, sync::Arc, time::Duration};

const REGISTER: usize = 0;
const REVIEW: usize = 1;
const DEADLINES: usize = 2;
const EDITOR: usize = 3;
const STATEMENTS: usize = 4;
const IMPORT: usize = 5;
const NAV: &[(&str, &str)] = &[
    ("\u{e8a5}", "Receipts"),
    ("\u{e8a1}", "Review"),
    ("\u{e823}", "Deadlines"),
    ("\u{e70f}", "Add / edit"),
    ("\u{e8f1}", "Statements"),
    ("\u{e896}", "Import CSV"),
];

fn main() {
    p::run("Receipts", |cc, shell| App::new(&cc.egui_ctx, shell));
}

enum Effect {
    Loaded,
    Saved(u64),
    Matched(u64, Kind),
    Deleted(u64),
    Imported(usize),
    Removed,
}

enum Output {
    View(Arc<Snapshot>, Effect),
    Sheet(Sheet),
    Preview(Arc<Preview>),
    Ranked(Review),
    Text(String),
    Export,
}

enum Begin {
    New,
    File(PathBuf),
    Debit(u64),
    Edit(u64),
    Cancel,
    Quit,
}

enum Confirm {
    Discard(Begin),
    Replace(PathBuf),
    Duplicate(u64),
    Link(u64, u64, Kind),
    Unlink(u64, u64, Kind),
    Delete(u64),
    Remove(u64, usize),
}

struct App {
    shell: Shell,
    page: usize,
    worker: Worker<Output>,
    view: Option<Arc<Snapshot>>,
    editor: Editor,
    import: Option<Import>,
    confirm: Option<Confirm>,
    selected: Option<u64>,
    kind: Kind,
    ranked: Option<Review>,
    manual: bool,
    register_search: String,
    register_filter: usize,
    review_search: String,
    deadline_filter: usize,
    only_refunds: bool,
    tx_search: String,
    tx_filter: usize,
    tx_id: Option<u64>,
}

impl App {
    fn new(ctx: &Context, shell: Shell) -> Self {
        let mut app = Self {
            shell,
            page: REGISTER,
            worker: Worker::new(ctx),
            view: None,
            editor: Editor::new(Local::now().date_naive()),
            import: None,
            confirm: None,
            selected: None,
            kind: Kind::Purchase,
            ranked: None,
            manual: false,
            register_search: String::new(),
            register_filter: 0,
            review_search: String::new(),
            deadline_filter: 0,
            only_refunds: false,
            tx_search: String::new(),
            tx_filter: 0,
            tx_id: None,
        };
        app.load();
        app
    }

    fn file(&self) -> PathBuf {
        self.shell.dir.join("receipts.json")
    }

    fn load(&mut self) {
        let file = self.file();
        self.worker
            .start("Reading receipts and statements…", move || {
                let book = local::load(&file)?;
                Ok(Output::View(
                    Arc::new(Snapshot::build(book)?),
                    Effect::Loaded,
                ))
            });
    }

    fn receive(&mut self, today: Date) {
        let Some(result) = self.worker.take() else {
            return;
        };
        match result {
            Output::Sheet(sheet) => {
                self.import = Some(Import::new(sheet));
                self.page = IMPORT;
            }
            Output::Preview(preview) => {
                if let Some(import) = &mut self.import {
                    import.preview = Some(preview);
                }
                self.page = IMPORT;
            }
            Output::Ranked(review) => self.ranked = Some(review),
            Output::Text(text) => {
                self.editor.text = text;
                self.page = EDITOR;
                self.shell
                    .notice("Text ready. Review the file section before copying any details.");
            }
            Output::Export => self
                .shell
                .notice("Receipt register saved. Keep the CSV private."),
            Output::View(view, effect) => {
                self.ranked = None;
                match effect {
                    Effect::Loaded => {}
                    Effect::Saved(id) => {
                        self.editor = Editor::new(today);
                        self.open_review(id, Kind::Purchase);
                        self.shell
                            .notice("Receipt saved. Review and confirm any statement links.");
                    }
                    Effect::Matched(id, kind) => {
                        self.open_review(id, kind);
                        self.shell.notice("Receipt links updated.");
                    }
                    Effect::Deleted(id) => {
                        if self.editor.id == Some(id) {
                            self.editor = Editor::new(today);
                        }
                        self.page = REGISTER;
                        self.selected = None;
                        self.shell
                            .notice("Receipt removed. Files and statement rows were kept.");
                    }
                    Effect::Imported(n) => {
                        self.import = None;
                        self.page = if view.order.is_empty() {
                            STATEMENTS
                        } else {
                            REGISTER
                        };
                        self.shell.notice(format!(
                            "Added {n} transactions. No links were made automatically."
                        ));
                    }
                    Effect::Removed => {
                        self.tx_id = None;
                        if let Some(import) = &mut self.import {
                            import.preview = None;
                        }
                        self.shell
                            .notice("Statement import removed. The CSV was not changed.");
                    }
                }
                self.view = Some(view);
            }
        }
    }

    fn change(&mut self, edit: impl FnOnce(&mut Book) -> Result<Effect> + Send + 'static) {
        let Some(view) = self.view.clone() else {
            return;
        };
        let file = self.file();
        self.worker
            .start("Updating matches and saving locally…", move || {
                let mut book = view.book.clone();
                let effect = edit(&mut book)?;
                let next = Snapshot::build(book)?;
                local::save(&file, &next.book)?;
                Ok(Output::View(Arc::new(next), effect))
            });
    }

    fn import_action(&mut self, action: import::Action) {
        let Some(view) = self.view.clone() else {
            return;
        };
        self.page = IMPORT;
        match action {
            import::Action::Open(path) => self.worker.start("Reading statement…", move || {
                local::local_path(&path)?;
                Ok(Output::Sheet(Sheet::open(&path)?))
            }),
            import::Action::Check(sheet, map) => {
                self.worker.start("Checking rows and duplicates…", move || {
                    Ok(Output::Preview(Arc::new(
                        view.book.statements.preview(&sheet, &map)?,
                    )))
                })
            }
            import::Action::Commit(preview) => self.change(move |book| {
                book.statements.import(&preview)?;
                Ok(Effect::Imported(preview.rows.len()))
            }),
        }
    }

    fn export(&mut self, today: Date) {
        let Some(view) = self.view.clone() else {
            return;
        };
        let Some(path) = rfd::FileDialog::new()
            .set_title("Export all receipts to a new CSV")
            .set_file_name("receipts.csv")
            .add_filter("CSV", &["csv"])
            .save_file()
        else {
            return;
        };
        self.worker.start("Exporting receipt register…", move || {
            local::export(&path, |out| view.write_register(out, today))?;
            Ok(Output::Export)
        });
    }

    fn open_review(&mut self, id: u64, kind: Kind) {
        self.selected = Some(id);
        self.kind = kind;
        self.ranked = None;
        self.manual = false;
        self.review_search.clear();
        self.page = REVIEW;
    }

    fn rank(&mut self) {
        let Some(view) = self.view.clone() else {
            return;
        };
        let Some(id) = self.selected.or_else(|| view.order.first().copied()) else {
            return;
        };
        self.selected = Some(id);
        let kind = self.kind;
        if self
            .ranked
            .as_ref()
            .is_none_or(|r| r.id != id || r.kind != kind)
        {
            self.worker
                .start("Ranking available statement entries…", move || {
                    Ok(Output::Ranked(view.review(id, kind)?))
                });
        }
    }

    fn reveal(&mut self, path: &std::path::Path) {
        if let Err(e) = ocr::check_reference(path)
            .and_then(|_| p::native::reveal(path).context("Cannot show the receipt file"))
        {
            self.worker.error = Some(format!("{e:#}"));
        }
    }

    fn begin(&mut self, what: Begin) {
        if let Begin::Edit(id) = &what
            && self.editor.id == Some(*id)
        {
            self.page = EDITOR;
        } else if self.editor.dirty() {
            self.confirm = Some(Confirm::Discard(what));
        } else {
            self.reset(what);
        }
    }

    fn reset(&mut self, what: Begin) {
        let Some(view) = &self.view else { return };
        let prior = self.editor.id;
        self.editor = Editor::new(Local::now().date_naive());
        self.page = EDITOR;
        match what {
            Begin::New => {}
            Begin::Edit(id) => {
                if let Some(r) = view.book.receipts.get(&id) {
                    self.editor = Editor::edit(id, r);
                }
            }
            Begin::Debit(id) => {
                if let Some(row) = view.book.statements.get(id) {
                    self.editor = Editor::from_debit(row);
                    self.shell
                        .notice("Review the details, save, then confirm the matching debit.");
                }
            }
            Begin::File(path) => self.editor.attach(path),
            Begin::Cancel => {
                if let Some(id) = prior {
                    self.open_review(id, Kind::Purchase);
                } else {
                    self.page = REGISTER;
                }
            }
            Begin::Quit => {}
        }
    }

    fn save_editor(&mut self, allow_duplicate: bool) {
        let Some(view) = &self.view else { return };
        let details = match self.editor.details() {
            Ok(data) => data,
            Err(e) => {
                self.worker.error = Some(format!("{e:#}"));
                return;
            }
        };
        let id = self.editor.id;
        if !allow_duplicate && let Some(other) = view.book.duplicate(id, &details) {
            self.confirm = Some(Confirm::Duplicate(other));
            return;
        }
        self.change(move |book| Ok(Effect::Saved(book.store(id, details)?)));
    }

    fn editor_action(&mut self, action: editor::Action) {
        match action {
            editor::Action::Save => self.save_editor(false),
            editor::Action::Cancel => self.begin(Begin::Cancel),
            editor::Action::Read(path) => self
                .worker
                .start("Recognizing text with Windows OCR…", move || {
                    Ok(Output::Text(ocr::recognize(&path)?))
                }),
            editor::Action::Reveal(path) => self.reveal(&path),
            editor::Action::Attach(path) => {
                if let Err(e) = ocr::check_reference(&path) {
                    self.worker.error = Some(format!("{e:#}"));
                } else if self.page != EDITOR {
                    self.begin(Begin::File(path));
                } else if self.editor.has_file() {
                    self.confirm = Some(Confirm::Replace(path));
                } else {
                    self.editor.attach(path);
                }
            }
        }
    }

    fn shortcuts(&mut self, ctx: &Context) {
        let dropped = p::dropped(ctx);
        if dropped.len() > 1 {
            self.worker.error = Some("Drop one receipt file or CSV at a time.".into());
        } else if let Some(path) = dropped.into_iter().next() {
            if ocr::supported(&path) {
                self.editor_action(editor::Action::Attach(path));
            } else if path
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("csv") || s.eq_ignore_ascii_case("tsv"))
            {
                self.import_action(import::Action::Open(path));
            } else {
                self.worker.error = Some("Drop a CSV, TSV, PDF or receipt photo.".into());
            }
        } else if ctx.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::N)) {
            self.begin(Begin::New);
        } else if ctx.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::O)) {
            if let Some(path) = import::pick() {
                self.import_action(import::Action::Open(path));
            }
        } else if self.page == EDITOR && ctx.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::S)) {
            self.save_editor(false);
        }
    }

    fn confirm_action(&mut self, ctx: &Context) {
        let Some(pending) = self.confirm.take() else {
            return;
        };
        let Some(view) = &self.view else { return };
        let (title, body, button, destructive) = match &pending {
            Confirm::Discard(_) => (
                "Discard unsaved changes?",
                "Your unsaved receipt draft will be lost. Saved receipts and files will not be changed.".into(),
                "Discard",
                true,
            ),
            Confirm::Replace(path) => (
                "Replace file reference?",
                format!("Reference {} instead? Neither file will be modified.", path.file_name().unwrap_or_default().to_string_lossy()),
                "Replace",
                false,
            ),
            Confirm::Duplicate(other) => (
                "Possible duplicate",
                format!("Receipt #{other} has the same file or the same vendor, purchase date, currency and total. Save these as separate receipts?"),
                "Save separately",
                false,
            ),
            Confirm::Delete(id) => {
                let r = &view.book.receipts[id];
                (
                    "Remove receipt?",
                    format!(
                        "#{} · {} · {} · {}\nThis releases any statement links. Original files and statements will not be deleted.",
                        id,
                        r.data.vendor,
                        r.data.purchased,
                        money(r.data.total, &r.data.currency)
                    ),
                    "Remove receipt",
                    true,
                )
            }
            Confirm::Remove(batch, count) => (
                "Remove statement import?",
                format!("Remove all {count} transactions from import #{batch}? You can import the original CSV again."),
                "Remove import",
                true,
            ),
            Confirm::Unlink(id, tx, kind) => {
                let row = view.book.statements.get(*tx).unwrap();
                let result = if *kind == Kind::Refund { "The outstanding refund will increase." } else { "The purchase will need review." };
                (
                    "Unlink transaction?",
                    format!("Release #{} · {} · {} · {} from receipt #{id}?\n{result}", tx, row.merchant, row.date, money(row.units, &row.currency)),
                    "Unlink",
                    true,
                )
            }
            Confirm::Link(id, tx, kind) => {
                let d = &view.book.receipts[id].data;
                let row = view.book.statements.get(*tx).unwrap();
                let note = if *kind == Kind::Refund {
                    format!("Outstanding after applying this credit: {}.", money(view.summaries[id].pending - row.units, &d.currency))
                } else if row.units != -d.total {
                    "Amounts differ. This manual match will NOT change the receipt total.".into()
                } else {
                    "This transaction cannot be linked to another receipt until unlinked.".into()
                };
                let button = if *kind == Kind::Purchase { "Confirm debit" } else { "Apply credit" };
                (
                    "Confirm this match?",
                    format!(
                        "Receipt #{id} · {} · {} · {}\nStatement #{tx} · {} · {} · {}\n\n{note}",
                        d.vendor,
                        d.purchased,
                        money(d.total, &d.currency),
                        row.merchant,
                        row.date,
                        money(row.units, &row.currency)
                    ),
                    button,
                    false,
                )
            }
        };
        let t = self.shell.t;
        let mut proceed = false;
        let close = p::dialog(ctx, t, title, |ui| {
            ScrollArea::vertical().max_height(265.).show(ui, |ui| {
                ui.label(body);
            });
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    return true;
                }
                proceed = if destructive {
                    ui.button(RichText::new(button).color(t.danger)).clicked()
                } else {
                    p::primary(ui, t, button).clicked()
                };
                proceed
            })
            .inner
        });
        if !close {
            self.confirm = Some(pending);
            return;
        }
        if !proceed {
            return;
        }
        match pending {
            Confirm::Discard(next) => {
                let quit = matches!(next, Begin::Quit);
                self.reset(next);
                if quit {
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
            }
            Confirm::Replace(path) => self.editor.attach(path),
            Confirm::Duplicate(_) => self.save_editor(true),
            Confirm::Delete(id) => self.change(move |book| {
                book.receipts.remove(&id).context("No such receipt")?;
                Ok(Effect::Deleted(id))
            }),
            Confirm::Remove(batch, _) => self.change(move |book| {
                book.remove_batch(batch)?;
                Ok(Effect::Removed)
            }),
            Confirm::Link(id, tx, kind) => self.change(move |book| {
                book.link(id, tx, kind)?;
                Ok(Effect::Matched(id, kind))
            }),
            Confirm::Unlink(id, tx, kind) => self.change(move |book| {
                book.unlink(id, tx)?;
                Ok(Effect::Matched(id, kind))
            }),
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        let today = Local::now().date_naive();
        self.receive(today);
        if self.editor.dirty() && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            if !self.worker.busy() {
                self.confirm = Some(Confirm::Discard(Begin::Quit));
            }
        }
        if self.view.is_some() && self.confirm.is_none() && !self.worker.busy() {
            self.shortcuts(ctx);
        }
        self.shell.nav(
            ctx,
            &mut self.page,
            NAV,
            "Ctrl+N   New\nCtrl+S   Save\nCtrl+O   CSV\nCtrl+F   Filter",
        );
        if self.page == REVIEW && !self.worker.busy() && self.confirm.is_none() {
            self.rank();
        }
        let t = self.shell.t;
        p::body(t).show(ctx, |ui| {
            self.worker.banner(ui, t);
            let Some(view) = self.view.clone() else {
                if !self.worker.busy() {
                    p::empty(
                        ui,
                        t,
                        "\u{e7ba}",
                        "Cannot load Receipts",
                        "No changes will be made. Check receipts.json in the data folder, or restore a backup before trying again.",
                    );
                    ui.horizontal(|ui| {
                        if ui.button("Retry").clicked() {
                            self.load();
                        }
                        if ui.button("Show data folder").clicked() && p::native::reveal(&self.shell.dir).is_err() {
                            self.shell.notice("Cannot open the local folder.");
                        }
                    });
                }
                return;
            };
            match self.page {
                REGISTER => self.register_page(ui, t, &view, today),
                REVIEW => self.review_page(ui, t, &view, today),
                DEADLINES => self.deadlines_page(ui, t, &view, today),
                EDITOR => {
                    if let Some(action) = self.editor.show(ui, t) {
                        self.editor_action(action);
                    }
                }
                STATEMENTS => self.statements_page(ui, t, &view),
                _ => {
                    if let Some(action) = import::show(ui, t, &mut self.import) {
                        self.import_action(action);
                    }
                }
            }
        });
        self.confirm_action(ctx);
        ctx.request_repaint_after(if self.worker.busy() {
            Duration::from_millis(80)
        } else {
            Duration::from_secs(60)
        });
        self.shell.finish(ctx);
    }
}
