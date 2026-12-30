use crate::{
    App, Begin, Confirm, IMPORT, REGISTER,
    register::{Deadline, DebitState, Kind, Snapshot, Window},
    statement::{Entry, money},
};
use chrono::NaiveDate as Date;
use pulse_ui::{self as p, Palette, egui::*};

fn filters(ui: &mut Ui, selected: &mut usize, labels: &[&str]) {
    ui.horizontal_wrapped(|ui| {
        for (n, label) in labels.iter().enumerate() {
            ui.selectable_value(selected, n, *label);
        }
    });
}

fn urgency(t: Palette, event: &Deadline, today: Date) -> Color32 {
    if !event.active(today) {
        t.sub
    } else if event.days(today) < 0 {
        t.danger
    } else if event.days(today) <= 7 {
        t.warning
    } else {
        t.ink
    }
}

impl App {
    pub(super) fn register_page(&mut self, ui: &mut Ui, t: Palette, view: &Snapshot, today: Date) {
        p::header(ui, "Receipts", |ui| {
            if p::primary(ui, t, "New receipt").clicked() {
                self.begin(Begin::New);
            }
            if ui.button("Import CSV").clicked() {
                self.page = IMPORT;
            }
            if !view.order.is_empty() && ui.button("Export register…").clicked() {
                self.export(today);
            }
        });
        if view.order.is_empty() {
            p::empty(
                ui,
                t,
                "\u{e8a5}",
                "Keep a local receipt register",
                "Drop a receipt photo or PDF here, or add an entry without a file. A receipt can be saved before you have a statement.",
            );
            p::panel(ui, t, |ui| {
                ui.label(p::section("Reconcile on your terms"));
                ui.label("1. Record the vendor, purchase date, amount and currency.");
                ui.label("2. Import statement rows and review possible debit matches.");
                ui.label(
                    "3. Track return dates, warranties and pending refunds until credits arrive.",
                );
                ui.label(p::small(
                    t,
                    "No bank access. Receipt files stay where you put them.",
                ));
                if !view.transactions.is_empty()
                    && ui.button("Start from a statement debit").clicked()
                {
                    self.page = crate::STATEMENTS;
                    self.tx_filter = 1;
                }
            });
            return;
        }
        let needs = view
            .book
            .receipts
            .values()
            .filter(|r| r.debit.is_none())
            .count();
        let refunds = view.summaries.values().filter(|s| s.pending > 0).count();
        let overdue = view
            .deadlines
            .iter()
            .filter(|e| e.active(today) && e.date < today)
            .count();
        p::card_row(ui, t, 3, |cols| {
            for (col, (text, n, color)) in cols.iter_mut().zip([
                ("Awaiting debit", needs, t.accent),
                ("Refunds pending", refunds, t.accent),
                (
                    "Refunds overdue",
                    overdue,
                    if overdue > 0 { t.danger } else { t.accent },
                ),
            ]) {
                col.scope(|ui| {
                    ui.label(p::small(t, text));
                    ui.label(RichText::new(n.to_string()).font(p::bold(21.)).color(color));
                });
            }
        });
        p::filter_bar(
            ui,
            t,
            &mut self.register_search,
            "Filter vendor, item or currency…",
            &format!("{} receipts", view.order.len()),
        );
        filters(
            ui,
            &mut self.register_filter,
            &["All", "Need debit", "Ambiguous", "Linked", "Refund pending"],
        );
        let mut search = p::TextFilter::new(self.register_search.trim());
        let ids: Vec<_> = view
            .order
            .iter()
            .copied()
            .filter(|id| {
                let r = &view.book.receipts[id];
                let s = &view.summaries[id];
                let matches = match self.register_filter {
                    1 => r.debit.is_none(),
                    2 => s.debit_state == DebitState::Ambiguous,
                    3 => r.debit.is_some(),
                    4 => s.pending > 0,
                    _ => true,
                };
                matches
                    && (search.matches(&r.data.vendor)
                        || search.matches(&r.data.note)
                        || search.matches(&r.data.currency))
            })
            .collect();
        if ids.is_empty() {
            ui.label("No receipts match this filter.");
            return;
        }
        p::row(
            ui,
            t,
            &[
                ("Vendor", 0.25, Align::Min),
                ("Purchased", 0.17, Align::Min),
                ("Total", 0.19, Align::Max),
                ("Debit", 0.19, Align::Min),
                ("Refund", 0.20, Align::Min),
            ],
            true,
            false,
        );
        ScrollArea::vertical().id_salt("receipt rows").show_rows(
            ui,
            p::ROW,
            ids.len(),
            |ui, range| {
                for &id in &ids[range] {
                    let r = &view.book.receipts[&id];
                    let d = &r.data;
                    let s = &view.summaries[&id];
                    let refund = s
                        .deadlines
                        .iter()
                        .find(|e| e.kind == Window::Refund)
                        .map_or_else(|| "—".to_owned(), |e| e.status(today));
                    let total = money(d.total, &d.currency);
                    let row = p::row(
                        ui,
                        t,
                        &[
                            (&d.vendor, 0.25, Align::Min),
                            (&d.purchased.to_string(), 0.17, Align::Min),
                            (&total, 0.19, Align::Max),
                            (s.debit_state.label(), 0.19, Align::Min),
                            (&refund, 0.20, Align::Min),
                        ],
                        false,
                        self.selected == Some(id),
                    );
                    if row
                        .on_hover_text(format!(
                            "#{id} · {} · {total}\nClick to review and edit",
                            d.vendor
                        ))
                        .clicked()
                    {
                        self.open_review(
                            id,
                            if self.register_filter == 4 {
                                Kind::Refund
                            } else {
                                Kind::Purchase
                            },
                        );
                    }
                }
            },
        );
    }

    pub(super) fn review_page(&mut self, ui: &mut Ui, t: Palette, view: &Snapshot, today: Date) {
        p::header(ui, "Review", |ui| {
            if let Some(id) = self.selected {
                if p::primary(ui, t, "Edit receipt").clicked() {
                    self.begin(Begin::Edit(id));
                }
                if ui.button("Remove…").clicked() {
                    if self.editor.id == Some(id) && self.editor.dirty() {
                        self.worker.error = Some(
                            "Save or cancel your unsaved edits before removing this receipt."
                                .into(),
                        );
                    } else {
                        self.confirm = Some(Confirm::Delete(id));
                    }
                }
            }
            if ui.button("All receipts").clicked() {
                self.page = REGISTER;
            }
        });
        let Some(id) = self.selected else {
            p::empty(
                ui,
                t,
                "\u{e8a1}",
                "Add a receipt to review",
                "Create a new entry or start from a debit on the Statements page.",
            );
            if p::primary(ui, t, "New receipt").clicked() {
                self.begin(Begin::New);
            }
            return;
        };
        let Some(r) = view.book.receipts.get(&id) else {
            return;
        };
        let d = &r.data;
        let s = &view.summaries[&id];
        ScrollArea::vertical().id_salt(("receipt detail", id)).auto_shrink([false, false]).show(ui, |ui| {
            p::panel(ui, t, |ui| {
                ui.add(Label::new(p::section(format!("#{id}  ·  {}", d.vendor))).truncate()).on_hover_text(&d.vendor);
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!("{}  ·  {}", d.purchased, money(d.total, &d.currency)));
                    p::badge(ui, t, s.debit_state.label());
                    if d.returned {
                        p::badge(ui, t, "Returned");
                    }
                    if let Some(path) = &d.reference
                        && ui.button("Show file in folder").on_hover_text(path.display().to_string()).clicked()
                    {
                        self.reveal(path);
                    }
                });
                if !d.note.is_empty() {
                    ui.add(Label::new(p::small(t, &d.note)).truncate()).on_hover_text(&d.note);
                }
                for e in &s.deadlines {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(p::small(t, format!("{}  ·  {}", e.kind.label(), e.date)));
                        ui.colored_label(urgency(t, e, today), e.status(today));
                    });
                }
            });
            ui.horizontal_wrapped(|ui| {
                if ui.selectable_label(self.kind == Kind::Purchase, "Purchase debit").clicked() && self.kind != Kind::Purchase {
                    self.open_review(id, Kind::Purchase);
                }
                if ui.selectable_label(self.kind == Kind::Refund, "Refund credits").clicked() && self.kind != Kind::Refund {
                    self.open_review(id, Kind::Refund);
                }
                if ui.button("Import CSV").clicked() {
                    self.page = IMPORT;
                }
            });
            match self.kind {
                Kind::Purchase => {
                    if let Some(tx) = r.debit {
                        self.linked(ui, t, id, view.book.statements.get(tx).unwrap());
                        if s.debit_state == DebitState::AmountDiffers {
                            ui.colored_label(t.warning, "The confirmed debit differs from the receipt total. Correct the receipt or unlink and choose another debit.");
                        }
                        return;
                    }
                }
                Kind::Refund => {
                    let Some(refund) = d.refund else {
                        ui.label("Edit this receipt to add the expected refund amount and due date.");
                        if ui.button("Add expected refund").clicked() {
                            self.begin(Begin::Edit(id));
                        }
                        return;
                    };
                    ui.label(format!(
                        "Expected {}  ·  Received {}  ·  Outstanding {}",
                        money(refund.expected, &d.currency),
                        money(s.received, &d.currency),
                        money(s.pending, &d.currency)
                    ));
                    if !r.credits.is_empty() {
                        ScrollArea::vertical().id_salt("applied credits").max_height(152.).show_rows(ui, 62., r.credits.len(), |ui, range| {
                            for &tx in &r.credits[range] {
                                self.linked(ui, t, id, view.book.statements.get(tx).unwrap());
                            }
                        });
                    }
                    if s.pending == 0 {
                        ui.colored_label(t.accent, "Reconciled in full. All expected credit has been received.");
                        return;
                    }
                }
            }
            self.candidates(ui, t, view, id);
        });
    }

    fn linked(&mut self, ui: &mut Ui, t: Palette, id: u64, row: &Entry) {
        ui.horizontal(|ui| {
            if ui.button("Unlink…").clicked() {
                self.confirm = Some(Confirm::Unlink(id, row.id, self.kind));
            }
            let detail = format!(
                "Confirmed #{} · {} · {}",
                row.id,
                row.date,
                money(row.units, &row.currency)
            );
            if p::item(ui, t, &row.merchant, &detail, true)
                .on_hover_text("Show in Statements")
                .clicked()
            {
                self.tx_id = Some(row.id);
                self.tx_filter = 0;
                self.tx_search.clear();
                self.page = crate::STATEMENTS;
            }
        });
    }

    fn candidates(&mut self, ui: &mut Ui, t: Palette, view: &Snapshot, id: u64) {
        let Some(ranked) = &self.ranked else { return };
        if ranked.id != id || ranked.kind != self.kind {
            return;
        }
        if view.transactions.is_empty() {
            ui.label("Import a CSV to review possible matches. A receipt can stay unlinked.");
            return;
        }
        let refund = self.kind == Kind::Refund;
        if ranked.choices.is_empty() {
            let text = if refund {
                "No unused credit in this currency, on or after purchase, fits the remaining refund."
            } else {
                "No unused debit in this currency. Check the statement mapping or import another file."
            };
            ui.label(text);
            return;
        }
        if ranked.suggested > 1
            || (!refund && view.summaries[&id].debit_state == DebitState::Ambiguous)
        {
            ui.colored_label(t.warning, "Ambiguous: multiple possible links. Compare the vendor, amount and date before confirming.");
        }
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(
                &mut self.manual,
                false,
                format!("Suggested · {}", ranked.suggested),
            );
            ui.selectable_value(
                &mut self.manual,
                true,
                format!("Manual · {}", ranked.choices.len()),
            );
        });
        let help = match (self.manual, refund) {
            (false, false) => {
                "Exact total within 7 days of purchase. Vendor similarity and date rank the choices."
            }
            (true, false) => {
                "All unlinked debits in this currency, including amount or date differences."
            }
            (false, true) => {
                "Within 30 days of the due date. Partial credits also need a related vendor."
            }
            (true, true) => {
                "Unlinked credits in this currency, no earlier than purchase and no larger than the outstanding refund."
            }
        };
        ui.label(p::small(t, help));
        if ranked.suggested == 0 && !self.manual {
            ui.label("No close matches. Choose Manual to review other entries.");
            return;
        }
        let count = if self.manual {
            ranked.choices.len()
        } else {
            ranked.suggested
        };
        p::filter_bar(
            ui,
            t,
            &mut self.review_search,
            "Filter merchant or date…",
            "Select a row to confirm",
        );
        let mut filter = p::TextFilter::new(self.review_search.trim());
        let choices: Vec<_> = ranked.choices[..count]
            .iter()
            .filter(|c| {
                let row = c.row(view);
                filter.matches(&row.merchant) || filter.matches(&row.date.to_string())
            })
            .collect();
        if choices.is_empty() {
            ui.label("No matches for this filter.");
            return;
        }
        let height = (ui.ctx().content_rect().height() - 440.).max(230.);
        ScrollArea::vertical()
            .id_salt(("candidates", id, self.manual, refund))
            .max_height(height)
            .show_rows(ui, 62., choices.len(), |ui, range| {
                for c in &choices[range] {
                    let row = c.row(view);
                    let title = format!(
                        "{}  ·  {}  ·  {}",
                        row.date,
                        money(row.units, &row.currency),
                        row.merchant
                    );
                    if p::item(ui, t, &title, &c.reason(self.kind), false)
                        .on_hover_text(title)
                        .clicked()
                    {
                        self.confirm = Some(Confirm::Link(id, row.id, self.kind));
                    }
                }
            });
    }

    pub(super) fn deadlines_page(&mut self, ui: &mut Ui, t: Palette, view: &Snapshot, today: Date) {
        p::header(ui, "Deadlines", |ui| {
            if !view.order.is_empty() && ui.button("Export register…").clicked() {
                self.export(today);
            }
        });
        if view.deadlines.is_empty() {
            p::empty(
                ui,
                t,
                "\u{e823}",
                "No deadlines yet",
                "Add a return date, warranty end or expected refund when creating or editing a receipt. Dates use the local calendar.",
            );
            if ui.button("Go to receipts").clicked() {
                self.page = REGISTER;
            }
            return;
        }
        let overdue = view
            .deadlines
            .iter()
            .filter(|e| e.active(today) && e.date < today)
            .count();
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("Today · {today}"));
            ui.colored_label(
                if overdue > 0 { t.danger } else { t.sub },
                format!("{overdue} overdue refunds"),
            );
            ui.checkbox(&mut self.only_refunds, "Refunds only");
        });
        filters(
            ui,
            &mut self.deadline_filter,
            &["Active", "Next 30 days", "Overdue", "History", "All"],
        );
        let events: Vec<_> = view
            .deadlines
            .iter()
            .filter(|e| {
                if self.only_refunds && e.kind != Window::Refund {
                    return false;
                }
                let active = e.active(today);
                match self.deadline_filter {
                    0 => active,
                    1 => active && (0..=30).contains(&e.days(today)),
                    2 => active && e.date < today,
                    3 => !active,
                    _ => true,
                }
            })
            .collect();
        if events.is_empty() {
            ui.label("No deadlines in this view.");
            return;
        }
        p::row(
            ui,
            t,
            &[
                ("Date", 0.17, Align::Min),
                ("Type", 0.16, Align::Min),
                ("Vendor", 0.24, Align::Min),
                ("Outstanding", 0.21, Align::Max),
                ("Status", 0.22, Align::Min),
            ],
            true,
            false,
        );
        ScrollArea::vertical().id_salt("deadlines").show_rows(
            ui,
            p::ROW,
            events.len(),
            |ui, range| {
                for e in &events[range] {
                    let d = &view.book.receipts[&e.receipt].data;
                    let pending = if e.kind == Window::Refund {
                        money(view.summaries[&e.receipt].pending, &d.currency)
                    } else {
                        "—".to_string()
                    };
                    let status = e.status(today);
                    let row = p::row(
                        ui,
                        t,
                        &[
                            (&e.date.to_string(), 0.17, Align::Min),
                            (e.kind.label(), 0.16, Align::Min),
                            (&d.vendor, 0.24, Align::Min),
                            (&pending, 0.21, Align::Max),
                            (&status, 0.22, Align::Min),
                        ],
                        false,
                        false,
                    );
                    if row
                        .on_hover_text(format!(
                            "{} · {status}\nOpen receipt #{}",
                            d.vendor, e.receipt
                        ))
                        .clicked()
                    {
                        self.open_review(
                            e.receipt,
                            if e.kind == Window::Refund {
                                Kind::Refund
                            } else {
                                Kind::Purchase
                            },
                        );
                    }
                }
            },
        );
    }

    pub(super) fn statements_page(&mut self, ui: &mut Ui, t: Palette, view: &Snapshot) {
        p::header(ui, "Statements", |ui| {
            if p::primary(ui, t, "Import CSV").clicked() {
                self.page = IMPORT;
            }
        });
        let rows = &view.book.statements.rows;
        if rows.is_empty() {
            p::empty(
                ui,
                t,
                "\u{e8a5}",
                "No statement entries",
                "Drop a CSV here or choose Import CSV. Debits can be linked to purchases and credits to expected refunds.",
            );
            return;
        }
        p::filter_bar(
            ui,
            t,
            &mut self.tx_search,
            "Filter merchant, currency or date…",
            &format!("{} entries", rows.len()),
        );
        filters(
            ui,
            &mut self.tx_filter,
            &["All", "Debits", "Credits", "Unused", "Linked"],
        );
        let mut filter = p::TextFilter::new(self.tx_search.trim());
        let entries: Vec<_> = view
            .transactions
            .iter()
            .map(|&i| &rows[i])
            .filter(|row| {
                let keep = match self.tx_filter {
                    1 => row.units < 0,
                    2 => row.units > 0,
                    3 => !view.owners.contains_key(&row.id),
                    4 => view.owners.contains_key(&row.id),
                    _ => true,
                };
                keep && (filter.matches(&row.merchant)
                    || filter.matches(&row.currency)
                    || filter.matches(&row.date.to_string()))
            })
            .collect();
        let Some(entry) = entries
            .iter()
            .find(|r| Some(r.id) == self.tx_id)
            .or(entries.first())
        else {
            ui.label("No statement entries match this filter.");
            return;
        };
        p::panel(ui, t, |ui| {
            ui.add(Label::new(p::section(&entry.merchant)).truncate())
                .on_hover_text(&entry.merchant);
            ui.horizontal_wrapped(|ui| {
                ui.label(format!(
                    "{} · {} · import #{}",
                    entry.date,
                    money(entry.units, &entry.currency),
                    entry.batch
                ));
                if let Some(&id) = view.owners.get(&entry.id) {
                    if ui.button(format!("View receipt #{id}")).clicked() {
                        self.open_review(
                            id,
                            if entry.units < 0 {
                                Kind::Purchase
                            } else {
                                Kind::Refund
                            },
                        );
                    }
                } else if entry.units < 0 {
                    if ui.button("Create receipt").clicked() {
                        self.begin(Begin::Debit(entry.id));
                    }
                } else {
                    ui.label(p::small(t, "Apply in Review → Refund credits."));
                }
                if ui.button("Remove import…").clicked() {
                    let batch = rows.iter().filter(|r| r.batch == entry.batch);
                    if batch.clone().any(|r| view.owners.contains_key(&r.id)) {
                        self.worker.error = Some(
                            "Unlink the matched transactions from this import before removing it."
                                .into(),
                        );
                    } else {
                        self.confirm = Some(Confirm::Remove(entry.batch, batch.count()));
                    }
                }
            });
        });
        p::row(
            ui,
            t,
            &[
                ("Date", 0.17, Align::Min),
                ("Merchant", 0.39, Align::Min),
                ("Amount", 0.24, Align::Max),
                ("Receipt", 0.20, Align::Min),
            ],
            true,
            false,
        );
        ScrollArea::vertical().id_salt("statement rows").show_rows(
            ui,
            p::ROW,
            entries.len(),
            |ui, range| {
                for row in &entries[range] {
                    let link = view
                        .owners
                        .get(&row.id)
                        .map_or_else(|| "Unused".into(), |id| format!("#{id}"));
                    if p::row(
                        ui,
                        t,
                        &[
                            (&row.date.to_string(), 0.17, Align::Min),
                            (&row.merchant, 0.39, Align::Min),
                            (&money(row.units, &row.currency), 0.24, Align::Max),
                            (&link, 0.20, Align::Min),
                        ],
                        false,
                        entry.id == row.id,
                    )
                    .on_hover_text(format!("#{} · {}", row.id, row.merchant))
                    .clicked()
                    {
                        self.tx_id = Some(row.id);
                    }
                }
            },
        );
    }
}
