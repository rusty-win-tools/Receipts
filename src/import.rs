use crate::statement::{Mapping, Order, Preview, Sheet, Sign, money};
use pulse_ui::{self as p, Palette, egui::*};
use std::{path::PathBuf, sync::Arc};

pub enum Action {
    Open(PathBuf),
    Check(Arc<Sheet>, Mapping),
    Commit(Arc<Preview>),
}

pub fn pick() -> Option<PathBuf> {
    rfd::FileDialog::new()
        .set_title("Open a statement")
        .add_filter("Statement", &["csv", "tsv"])
        .pick_file()
}

pub struct Import {
    sheet: Arc<Sheet>,
    mapping: Mapping,
    pub preview: Option<Arc<Preview>>,
}

impl Import {
    pub fn new(sheet: Sheet) -> Self {
        Self {
            mapping: Mapping::guess(&sheet),
            sheet: Arc::new(sheet),
            preview: None,
        }
    }
}

fn choose<T: Copy + PartialEq>(
    ui: &mut Ui,
    t: Palette,
    title: &str,
    chosen: &mut T,
    options: &[(T, &str)],
) {
    ui.label(p::small(t, title));
    let selected = options
        .iter()
        .find(|(key, _)| key == chosen)
        .map_or("Select…", |(_, s)| *s);
    ComboBox::from_id_salt(title)
        .width(ui.available_width())
        .truncate()
        .selected_text(selected)
        .show_ui(ui, |ui| {
            for &(key, label) in options {
                ui.selectable_value(chosen, key, label);
            }
        });
}

fn column(
    ui: &mut Ui,
    t: Palette,
    sheet: &Sheet,
    title: &str,
    value: &mut Option<usize>,
    none: &str,
) {
    let labels: Vec<_> = sheet
        .headers
        .iter()
        .enumerate()
        .map(|(index, s)| format!("{} · {s}", index + 1))
        .collect();
    let mut options = vec![(None, none)];
    options.extend(
        labels
            .iter()
            .enumerate()
            .map(|(i, s)| (Some(i), s.as_str())),
    );
    choose(ui, t, title, value, &options);
    let sample = value.map_or("—", |i| &sheet.records[0][i]);
    let text: String = sample.chars().take(160).collect();
    ui.add(Label::new(p::small(t, format!("First row: {text}"))).truncate())
        .on_hover_text(text);
}

fn controls(ui: &mut Ui, t: Palette, sheet: &Sheet, map: &mut Mapping) {
    ui.columns(3, |cols| {
        column(&mut cols[0], t, sheet, "Date", &mut map.date, "Select…");
        column(
            &mut cols[1],
            t,
            sheet,
            "Merchant / description",
            &mut map.merchant,
            "Select…",
        );
        column(
            &mut cols[2],
            t,
            sheet,
            "Currency",
            &mut map.currency,
            "One code for all rows",
        );
    });
    ui.columns(3, |cols| {
        choose(
            &mut cols[0],
            t,
            "Date order",
            &mut map.order,
            &[
                (Order::Ymd, "YYYY-MM-DD"),
                (Order::Mdy, "MM/DD/YYYY"),
                (Order::Dmy, "DD/MM/YYYY"),
            ],
        );
        choose(
            &mut cols[1],
            t,
            "Decimal mark",
            &mut map.comma,
            &[(false, "Point · 1,234.56"), (true, "Comma · 1.234,56")],
        );
        if map.currency.is_none() {
            cols[2].label(p::small(t, "Currency code"));
            cols[2].add(
                TextEdit::singleline(&mut map.code)
                    .hint_text("USD, EUR…")
                    .char_limit(3)
                    .desired_width(112.),
            );
        }
    });
    ui.columns(3, |cols| {
        choose(
            &mut cols[0],
            t,
            "Spending is…",
            &mut map.sign,
            &[
                (Sign::Negative, "Negative amount"),
                (Sign::Positive, "Positive amount"),
                (Sign::Split, "Debit / credit columns"),
            ],
        );
        let split = map.sign == Sign::Split;
        column(
            &mut cols[1],
            t,
            sheet,
            if split { "Debit" } else { "Amount" },
            &mut map.amount,
            "Select…",
        );
        if split {
            column(&mut cols[2], t, sheet, "Credit", &mut map.credit, "Select…");
        }
    });
    if map.sign == Sign::Split {
        ui.label(p::small(
            t,
            "Column determines direction, ignoring signs. Only one side may be nonzero.",
        ));
    }
    ui.checkbox(
        &mut map.repeats,
        "Keep identical rows within this file as separate transactions",
    );
    ui.label(p::small(
        t,
        "Existing occurrences are skipped by date, merchant, currency and signed amount.",
    ));
}

fn review(ui: &mut Ui, t: Palette, preview: &Arc<Preview>) -> Option<Action> {
    let mut action = None;
    let n = preview.rows.len();
    p::panel(ui, t, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(p::section(format!("{n} new")));
            p::badge(ui, t, &format!("{} debits", preview.debits));
            p::badge(ui, t, &format!("{} credits", n - preview.debits));
        });
        ui.label(p::small(
            t,
            format!(
                "Skipped: {} previously imported · {} repeated · {} zero",
                preview.existing, preview.repeated, preview.zero
            ),
        ));
        if n == 0 {
            ui.label("Nothing to add. Check the mapping or choose a different statement.");
            return;
        }
        ui.label(
            "Spending is negative. Refund credits are positive. No links are made automatically.",
        );
        p::row(
            ui,
            t,
            &[
                ("Date", 0.19, Align::Min),
                ("Merchant", 0.42, Align::Min),
                ("Kind", 0.12, Align::Min),
                ("Amount", 0.27, Align::Max),
            ],
            true,
            false,
        );
        ScrollArea::vertical()
            .id_salt("new entries")
            .max_height(235.)
            .show_rows(ui, p::ROW, n, |ui, range| {
                for entry in &preview.rows[range] {
                    p::row(
                        ui,
                        t,
                        &[
                            (&entry.date.to_string(), 0.19, Align::Min),
                            (&entry.merchant, 0.42, Align::Min),
                            (
                                if entry.units < 0 { "Debit" } else { "Credit" },
                                0.12,
                                Align::Min,
                            ),
                            (&money(entry.units, &entry.currency), 0.27, Align::Max),
                        ],
                        false,
                        false,
                    )
                    .on_hover_text(&entry.merchant);
                }
            });
        if p::primary(ui, t, &format!("Import {n} transactions")).clicked() {
            action = Some(Action::Commit(preview.clone()));
        }
    });
    action
}

pub fn show(ui: &mut Ui, t: Palette, current: &mut Option<Import>) -> Option<Action> {
    let mut action = None;
    p::header(ui, "Import statement", |ui| {
        if p::primary(ui, t, "Choose CSV…").clicked() {
            action = pick().map(Action::Open);
        }
        if current.is_some() && ui.button("Clear").clicked() {
            *current = None;
        }
    });
    let Some(import) = current else {
        p::empty(
            ui,
            t,
            "\u{e896}",
            "Drop a CSV here or choose a file",
            "Use a UTF-8 statement with a header and comma, semicolon or tab separators. Map columns and preview the entries before saving. No bank connection.",
        );
        return action;
    };
    let sheet = &import.sheet;
    if let Some(preview) = &import.preview {
        let back = ui
            .horizontal(|ui| {
                let edit = ui.button("Edit columns").clicked();
                ui.add(Label::new(p::small(t, &sheet.name)).truncate());
                edit
            })
            .inner;
        if back {
            import.preview = None;
        } else {
            return ScrollArea::vertical()
                .id_salt("statement preview")
                .auto_shrink([false, false])
                .show(ui, |ui| review(ui, t, preview))
                .inner
                .or(action);
        }
    }
    let map = &mut import.mapping;
    ScrollArea::vertical()
        .id_salt("mapping")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            p::panel(ui, t, |ui| {
                let delimiter = match sheet.delimiter {
                    b';' => "semicolon",
                    b'\t' => "tab",
                    _ => "comma",
                };
                ui.add(
                    Label::new(p::section(format!(
                        "{} · {} rows · {delimiter}",
                        sheet.name,
                        sheet.records.len()
                    )))
                    .truncate(),
                );
                controls(ui, t, sheet, map);
                if p::primary(ui, t, "Check & preview").clicked() {
                    action = Some(Action::Check(sheet.clone(), map.clone()));
                }
            });
        });
    action
}
