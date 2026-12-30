use crate::{
    ocr,
    register::{Details, Receipt, Refund},
    statement::{Entry, Order, amount, currency, date, decimal},
};
use anyhow::{Context, Result, ensure};
use chrono::NaiveDate as Date;
use pulse_ui::{self as p, Palette, egui::*};
use std::path::PathBuf;

#[derive(Clone, Default, PartialEq, Eq)]
struct Fields {
    vendor: String,
    bought: String,
    total: String,
    code: String,
    note: String,
    reference: Option<PathBuf>,
    return_by: String,
    returned: bool,
    warranty: String,
    expected: String,
    due: String,
}

impl Fields {
    fn from_details(d: &Details) -> Self {
        let text = |day: Option<Date>| day.map(|v| v.to_string()).unwrap_or_default();
        Self {
            vendor: d.vendor.clone(),
            bought: d.purchased.to_string(),
            total: decimal(d.total, &d.currency),
            code: d.currency.clone(),
            note: d.note.clone(),
            reference: d.reference.clone(),
            return_by: text(d.return_by),
            returned: d.returned,
            warranty: text(d.warranty),
            expected: d
                .refund
                .map(|f| decimal(f.expected, &d.currency))
                .unwrap_or_default(),
            due: text(d.refund.map(|f| f.due)),
        }
    }

    fn parse(&self) -> Result<Details> {
        let optional = |text: &str| {
            (!text.trim().is_empty())
                .then(|| date(text, Order::Ymd))
                .transpose()
        };
        let currency = currency(&self.code)?;
        let purchased = date(&self.bought, Order::Ymd).context("Purchase date")?;
        let total = amount(&self.total, &currency, false).context("Receipt total")?;
        let refund = if self.expected.trim().is_empty() && self.due.trim().is_empty() {
            None
        } else {
            ensure!(
                !self.expected.trim().is_empty() && !self.due.trim().is_empty(),
                "Enter both an expected refund amount and a due date, or leave both empty"
            );
            Some(Refund {
                expected: amount(&self.expected, &currency, false).context("Expected refund")?,
                due: date(&self.due, Order::Ymd).context("Refund due")?,
            })
        };
        let data = Details {
            vendor: self.vendor.split_whitespace().collect::<Vec<_>>().join(" "),
            purchased,
            total,
            currency,
            refund,
            note: self.note.trim().to_string(),
            reference: self.reference.clone(),
            return_by: optional(&self.return_by).context("Return deadline")?,
            returned: self.returned,
            warranty: optional(&self.warranty).context("Warranty end")?,
        };
        data.validate()?;
        Ok(data)
    }
}

pub struct Editor {
    pub id: Option<u64>,
    original: Fields,
    fields: Fields,
    pub text: String,
}

pub enum Action {
    Save,
    Cancel,
    Attach(PathBuf),
    Read(PathBuf),
    Reveal(PathBuf),
}

fn field(ui: &mut Ui, t: Palette, title: &str, input: &mut String, hint: &str, limit: usize) {
    ui.label(p::small(t, title));
    ui.add(
        TextEdit::singleline(input)
            .id_salt(("receipt", title))
            .desired_width(ui.available_width())
            .char_limit(limit)
            .hint_text(hint),
    );
}

impl Editor {
    pub fn new(today: Date) -> Self {
        let fields = Fields {
            bought: today.to_string(),
            ..Default::default()
        };
        Self {
            id: None,
            original: fields.clone(),
            fields,
            text: String::new(),
        }
    }

    pub fn from_debit(row: &Entry) -> Self {
        let mut editor = Self::new(row.date);
        editor.fields.vendor = row.merchant.clone();
        editor.fields.code = row.currency.clone();
        editor.fields.total = decimal(-row.units, &row.currency);
        editor
    }

    pub fn edit(id: u64, r: &Receipt) -> Self {
        let fields = Fields::from_details(&r.data);
        Self {
            id: Some(id),
            original: fields.clone(),
            fields,
            text: String::new(),
        }
    }

    pub fn dirty(&self) -> bool {
        self.fields != self.original
    }

    pub fn has_file(&self) -> bool {
        self.fields.reference.is_some()
    }

    pub fn attach(&mut self, path: PathBuf) {
        self.fields.reference = Some(path);
        self.text.clear();
    }

    pub fn details(&self) -> Result<Details> {
        self.fields.parse()
    }

    pub fn show(&mut self, ui: &mut Ui, t: Palette) -> Option<Action> {
        let mut action = None;
        let title = if self.id.is_none() {
            "New receipt"
        } else {
            "Edit receipt"
        };
        p::header(ui, title, |ui| {
            if p::primary(ui, t, "Save receipt").clicked() {
                action = Some(Action::Save);
            }
            if ui.button("Cancel").clicked() {
                action = Some(Action::Cancel);
            }
        });
        if self.id.is_some() {
            ui.label(p::small(t, "Existing matches stay linked. Unlink them in Review before changing currency or removing credited refunds."));
        }
        let f = &mut self.fields;
        ScrollArea::vertical().id_salt(("receipt editor", self.id)).auto_shrink([false, false]).show(ui, |ui| {
            p::panel(ui, t, |ui| {
                field(ui, t, "Vendor", &mut f.vendor, "Store or service", 512);
                ui.columns(3, |c| {
                    field(&mut c[0], t, "Purchase date", &mut f.bought, "YYYY-MM-DD", 10);
                    field(&mut c[1], t, "Total · decimal point", &mut f.total, "0.00", 80);
                    field(&mut c[2], t, "Currency code", &mut f.code, "USD, EUR…", 3);
                });
                ui.label(p::small(t, "Item or note · optional"));
                ui.add(
                    TextEdit::multiline(&mut f.note)
                        .id_salt("receipt note")
                        .desired_width(ui.available_width())
                        .desired_rows(2)
                        .char_limit(4096)
                        .hint_text("Item, order reference or return instructions"),
                );
            });
            p::panel(ui, t, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(p::section("Receipt file"));
                    let choose = if f.reference.is_some() { "Change…" } else { "Attach photo or PDF…" };
                    if ui.button(choose).clicked()
                        && let Some(path) = rfd::FileDialog::new().set_title("Reference a receipt").add_filter("Receipt photo or PDF", ocr::FORMATS).pick_file()
                    {
                        action = Some(Action::Attach(path));
                    }
                    if let Some(path) = &f.reference {
                        if ui.button("Read text offline").clicked() {
                            action = Some(Action::Read(path.clone()));
                        }
                        if ui.button("Show in folder").clicked() {
                            action = Some(Action::Reveal(path.clone()));
                        }
                        if ui.button("Detach").clicked() {
                            f.reference = None;
                            self.text.clear();
                        }
                    }
                });
                if let Some(path) = &f.reference {
                    let label = path.to_string_lossy();
                    ui.add(Label::new(p::small(t, label.as_ref())).truncate()).on_hover_text(label.as_ref());
                } else {
                    ui.label(p::small(t, "Optional. Drop a file here. Only the path is saved; keep the original in place."));
                }
                if !self.text.is_empty() {
                    ui.label(p::small(t, "OCR preview · first page only. Select and copy what you need; this text is not saved."));
                    if f.vendor.trim().is_empty()
                        && ui.button("Use first line as vendor").clicked()
                        && let Some(line) = self.text.lines().find(|s| !s.trim().is_empty())
                    {
                        f.vendor = line.trim().to_string();
                    }
                    ScrollArea::vertical().id_salt("text preview").max_height(145.).show(ui, |ui| {
                        ui.add(TextEdit::multiline(&mut self.text.as_str()).desired_width(ui.available_width()));
                    });
                }
            });
            p::panel(ui, t, |ui| {
                ui.label(p::section("Deadlines · optional"));
                ui.columns(2, |c| {
                    field(&mut c[0], t, "Return by", &mut f.return_by, "YYYY-MM-DD", 10);
                    field(&mut c[1], t, "Warranty ends", &mut f.warranty, "YYYY-MM-DD", 10);
                });
                ui.checkbox(&mut f.returned, "Already returned · close the return reminder");
                ui.columns(2, |c| {
                    field(&mut c[0], t, "Expected refund · same currency", &mut f.expected, "0.00", 80);
                    field(&mut c[1], t, "Refund due", &mut f.due, "YYYY-MM-DD", 10);
                });
                ui.label(p::small(t, "Set both refund fields to track an outstanding credit. Apply posted credits in Review after saving."));
            });
        });
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn correction_round_trip_and_deadline_validation() {
        let mut f = Fields {
            vendor: "  Example  Store ".into(),
            code: "usd".into(),
            bought: "2024-02-29".into(),
            total: "12.05".into(),
            return_by: "2024-03-31".into(),
            warranty: "2025-02-28".into(),
            expected: "5.01".into(),
            due: "2024-03-20".into(),
            ..Default::default()
        };
        let saved = f.parse().unwrap();
        assert_eq!(saved.vendor, "Example Store");
        assert_eq!(
            Fields::from_details(&saved)
                .parse()
                .unwrap()
                .refund
                .unwrap()
                .expected,
            501
        );
        f.expected = "12.06".into();
        assert!(f.parse().is_err());
        f.expected.clear();
        assert!(f.parse().is_err());
        f.due.clear();
        f.return_by = "2024-02-28".into();
        assert!(f.parse().is_err());
        f.return_by.clear();
        f.warranty = "2025-02-29".into();
        assert!(f.parse().is_err());
    }
}
