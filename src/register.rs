use crate::{
    local::{local_path, safe_text},
    ocr,
    statement::{Entry, Statements, currency, decimal},
};
use anyhow::{Context, Result, ensure};
use chrono::{Datelike, NaiveDate as Date};
use serde::{Deserialize, Serialize};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, HashMap},
    path::PathBuf,
};

#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct Refund {
    pub expected: i64,
    pub due: Date,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Details {
    pub vendor: String,
    pub purchased: Date,
    pub currency: String,
    pub total: i64,
    pub note: String,
    pub reference: Option<PathBuf>,
    pub return_by: Option<Date>,
    pub returned: bool,
    pub warranty: Option<Date>,
    pub refund: Option<Refund>,
}

impl Details {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.vendor.trim().is_empty() && self.vendor.len() <= 512,
            "Enter a vendor (up to 512 bytes)"
        );
        ensure!(
            self.note.len() <= 4096,
            "Shorten the note to at most 4,096 bytes"
        );
        ensure!(
            currency(&self.currency)? == self.currency,
            "Invalid currency"
        );
        ensure!(self.total > 0, "Enter a positive receipt total");
        ensure!(
            (1900..=9998).contains(&self.purchased.year()),
            "Invalid purchase date"
        );
        for (name, day) in [
            ("Return deadline", self.return_by),
            ("Warranty end", self.warranty),
            ("Refund due date", self.refund.map(|r| r.due)),
        ] {
            if let Some(day) = day {
                ensure!(
                    day >= self.purchased && day.year() <= 9998,
                    "{name} must be on or after purchase"
                );
            }
        }
        if let Some(refund) = self.refund {
            ensure!(
                refund.expected > 0 && refund.expected <= self.total,
                "Expected refund must be positive and cannot exceed the receipt total"
            );
        }
        if let Some(reference) = &self.reference {
            local_path(reference)?;
            ensure!(ocr::supported(reference), "Unsupported receipt reference");
        }
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Receipt {
    pub data: Details,
    pub debit: Option<u64>,
    pub credits: Vec<u64>,
}

impl Receipt {
    fn transactions(&self) -> impl Iterator<Item = u64> + '_ {
        self.debit.into_iter().chain(self.credits.iter().copied())
    }

    fn credited(&self, statements: &Statements) -> Result<i64> {
        let mut total = 0_i64;
        for id in &self.credits {
            let row = statements.get(*id).context("Missing linked credit")?;
            ensure!(
                row.units > 0
                    && row.currency == self.data.currency
                    && row.date >= self.data.purchased,
                "A linked credit conflicts with the currency or date. Unlink it first."
            );
            total = total
                .checked_add(row.units)
                .context("Credit total is too large")?;
        }
        ensure!(
            total <= self.data.refund.map_or(0, |r| r.expected),
            "Linked credits exceed the expected refund. Unlink the credits first."
        );
        Ok(total)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Purchase,
    Refund,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Book {
    version: u8,
    last_id: u64,
    pub receipts: BTreeMap<u64, Receipt>,
    pub statements: Statements,
}

impl Default for Book {
    fn default() -> Self {
        Self {
            version: 1,
            last_id: 0,
            receipts: BTreeMap::new(),
            statements: Statements::default(),
        }
    }
}

impl Book {
    pub fn duplicate(&self, id: Option<u64>, data: &Details) -> Option<u64> {
        let name = words(&data.vendor);
        self.receipts.iter().find_map(|(&other, r)| {
            let same_file = data.reference.is_some() && data.reference == r.data.reference;
            let same_fields = data.purchased == r.data.purchased
                && data.total == r.data.total
                && data.currency == r.data.currency
                && name == words(&r.data.vendor);
            (Some(other) != id && (same_file || same_fields)).then_some(other)
        })
    }

    pub fn store(&mut self, id: Option<u64>, data: Details) -> Result<u64> {
        data.validate()?;
        if let Some(id) = id {
            let prior = self
                .receipts
                .get_mut(&id)
                .context("Receipt no longer exists")?;
            if prior.data.currency != data.currency {
                ensure!(
                    prior.debit.is_none() && prior.credits.is_empty(),
                    "Unlink existing matches before changing currency"
                );
            }
            let next = Receipt {
                data,
                debit: prior.debit,
                credits: prior.credits.clone(),
            };
            next.credited(&self.statements)?;
            *prior = next;
            Ok(id)
        } else {
            self.last_id = self
                .last_id
                .checked_add(1)
                .context("Receipt ID limit reached")?;
            self.receipts.insert(
                self.last_id,
                Receipt {
                    data,
                    debit: None,
                    credits: Vec::new(),
                },
            );
            Ok(self.last_id)
        }
    }

    pub fn link(&mut self, id: u64, tx: u64, kind: Kind) -> Result<()> {
        ensure!(
            !self
                .receipts
                .values()
                .any(|r| r.transactions().any(|tid| tid == tx)),
            "This transaction is already linked. Unlink it first."
        );
        let r = self
            .receipts
            .get_mut(&id)
            .context("Receipt no longer exists")?;
        let row = self
            .statements
            .get(tx)
            .context("Transaction no longer exists")?;
        ensure!(
            row.currency == r.data.currency,
            "Cannot link across currencies"
        );
        match kind {
            Kind::Purchase => {
                ensure!(r.debit.is_none(), "Unlink the existing purchase first");
                ensure!(row.units < 0, "Select a debit for the purchase");
                r.debit = Some(tx);
            }
            Kind::Refund => {
                let due = r.data.refund.context("Enter the expected refund first")?;
                ensure!(
                    row.units > 0 && row.date >= r.data.purchased,
                    "Select a credit on or after purchase"
                );
                ensure!(
                    row.units <= due.expected - r.credited(&self.statements)?,
                    "This credit exceeds the outstanding refund"
                );
                r.credits.push(tx);
            }
        }
        Ok(())
    }

    pub fn unlink(&mut self, id: u64, tx: u64) -> Result<()> {
        let r = self
            .receipts
            .get_mut(&id)
            .context("Receipt no longer exists")?;
        ensure!(r.transactions().any(|tid| tid == tx), "No such link");
        if r.debit == Some(tx) {
            r.debit = None;
        } else {
            r.credits.retain(|&tid| tid != tx);
        }
        Ok(())
    }

    pub fn remove_batch(&mut self, batch: u64) -> Result<()> {
        let linked = self
            .receipts
            .values()
            .flat_map(Receipt::transactions)
            .any(|id| self.statements.get(id).is_some_and(|e| e.batch == batch));
        ensure!(
            !linked,
            "Unlink the matched transactions from this import before removing it."
        );
        let before = self.statements.rows.len();
        self.statements.rows.retain(|row| row.batch != batch);
        ensure!(
            self.statements.rows.len() != before,
            "No such statement import"
        );
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Window {
    Return,
    Warranty,
    Refund,
}

impl Window {
    pub fn label(self) -> &'static str {
        match self {
            Self::Return => "Return by",
            Self::Warranty => "Warranty",
            Self::Refund => "Refund",
        }
    }
}

#[derive(Clone, Copy)]
pub struct Deadline {
    pub receipt: u64,
    pub kind: Window,
    pub date: Date,
    pub done: bool,
}

impl Deadline {
    pub fn active(&self, today: Date) -> bool {
        !self.done && (self.kind == Window::Refund || self.date >= today)
    }

    pub fn days(&self, today: Date) -> i64 {
        (self.date - today).num_days()
    }

    pub fn status(&self, today: Date) -> String {
        if self.done {
            return if self.kind == Window::Return {
                "Returned"
            } else {
                "Received"
            }
            .into();
        }
        let days = self.days(today);
        if days < 0 {
            return match self.kind {
                Window::Return => format!("Closed {}d ago", -days),
                Window::Warranty => format!("Expired {}d ago", -days),
                Window::Refund => format!("Overdue by {}d", -days),
            };
        }
        let verb = if self.kind == Window::Refund {
            "Due"
        } else {
            "Ends"
        };
        if days == 0 {
            format!("{verb} today")
        } else {
            format!("{verb} in {days}d")
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DebitState {
    Confirmed,
    AmountDiffers,
    Ambiguous,
    Unmatched,
    Review,
}

impl DebitState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Confirmed => "Confirmed",
            Self::AmountDiffers => "Amount differs",
            Self::Ambiguous => "Ambiguous",
            Self::Unmatched => "Unmatched",
            Self::Review => "Review",
        }
    }
}

pub struct Summary {
    pub received: i64,
    pub pending: i64,
    pub debit_state: DebitState,
    pub deadlines: Vec<Deadline>,
}

pub struct Snapshot {
    pub book: Book,
    pub owners: HashMap<u64, u64>,
    pub summaries: BTreeMap<u64, Summary>,
    pub order: Vec<u64>,
    pub transactions: Vec<usize>,
    pub deadlines: Vec<Deadline>,
}

fn within(days: &[Date], day: Date) -> &[Date] {
    let first = days.partition_point(|d| (day - *d).num_days() > 7);
    let end = days.partition_point(|d| (*d - day).num_days() <= 7);
    &days[first..end]
}

impl Snapshot {
    pub fn build(book: Book) -> Result<Self> {
        ensure!(book.version == 1, "Unsupported Receipts data version");
        book.statements.validate()?;
        let mut owners = HashMap::new();
        let mut purchases = HashMap::<_, Vec<Date>>::new();
        for (&id, r) in &book.receipts {
            ensure!(id > 0 && id <= book.last_id, "Invalid saved receipt ID");
            let d = &r.data;
            d.validate()?;
            if let Some(tx) = r.debit {
                let row = book.statements.get(tx).context("Missing linked debit")?;
                ensure!(
                    row.units < 0 && row.currency == d.currency,
                    "Invalid saved purchase link"
                );
            } else {
                purchases
                    .entry((&d.currency, d.total))
                    .or_default()
                    .push(d.purchased);
            }
            for tx in r.transactions() {
                ensure!(
                    owners.insert(tx, id).is_none(),
                    "A saved transaction is linked twice"
                );
            }
        }
        let mut debits = HashMap::<_, Vec<Date>>::new();
        for row in &book.statements.rows {
            if row.units < 0 && !owners.contains_key(&row.id) {
                debits
                    .entry((&row.currency, -row.units))
                    .or_default()
                    .push(row.date);
            }
        }
        for dates in purchases.values_mut().chain(debits.values_mut()) {
            dates.sort_unstable();
        }
        let mut summaries = BTreeMap::new();
        let mut deadlines = Vec::new();
        for (&id, r) in &book.receipts {
            let d = &r.data;
            let received = r.credited(&book.statements)?;
            let pending = d.refund.map_or(0, |f| f.expected) - received;
            let debit_state = if let Some(tx) = r.debit {
                if book.statements.get(tx).unwrap().units == -d.total {
                    DebitState::Confirmed
                } else {
                    DebitState::AmountDiffers
                }
            } else {
                let key = (&d.currency, d.total);
                let possible = debits
                    .get(&key)
                    .map_or(&[][..], |days| within(days, d.purchased));
                // Even a sole debit is ambiguous when two receipts are competing for it.
                let ambiguous = possible.len() > 1
                    || possible
                        .first()
                        .is_some_and(|&day| within(&purchases[&key], day).len() > 1);
                if ambiguous {
                    DebitState::Ambiguous
                } else if possible.is_empty() {
                    DebitState::Unmatched
                } else {
                    DebitState::Review
                }
            };
            let mut events = Vec::new();
            for (kind, day, done) in [
                (Window::Return, d.return_by, d.returned),
                (Window::Warranty, d.warranty, false),
                (Window::Refund, d.refund.map(|f| f.due), pending == 0),
            ] {
                if let Some(date) = day {
                    events.push(Deadline {
                        receipt: id,
                        kind,
                        date,
                        done,
                    });
                }
            }
            deadlines.extend_from_slice(&events);
            summaries.insert(
                id,
                Summary {
                    received,
                    pending,
                    debit_state,
                    deadlines: events,
                },
            );
        }
        deadlines.sort_by_key(|d| (d.date, d.receipt));
        let mut order: Vec<_> = book.receipts.keys().copied().collect();
        order.sort_unstable_by_key(|id| Reverse((book.receipts[id].data.purchased, *id)));
        let mut transactions: Vec<_> = (0..book.statements.rows.len()).collect();
        transactions.sort_unstable_by_key(|&i| {
            let row = &book.statements.rows[i];
            Reverse((row.date, row.id))
        });
        Ok(Self {
            book,
            owners,
            summaries,
            order,
            transactions,
            deadlines,
        })
    }

    pub fn review(&self, id: u64, kind: Kind) -> Result<Review> {
        let r = self
            .book
            .receipts
            .get(&id)
            .context("Select a receipt first")?;
        let data = &r.data;
        let summary = &self.summaries[&id];
        let mut choices = Vec::new();
        if (kind == Kind::Purchase && r.debit.is_none())
            || (kind == Kind::Refund && summary.pending > 0)
        {
            let vendor = words(&data.vendor);
            for &index in &self.transactions {
                let row = &self.book.statements.rows[index];
                if self.owners.contains_key(&row.id) || row.currency != data.currency {
                    continue;
                }
                let (exact, gap) = match kind {
                    Kind::Purchase if row.units < 0 => (
                        row.units == -data.total,
                        (row.date - data.purchased).num_days(),
                    ),
                    Kind::Refund
                        if row.units > 0
                            && row.units <= summary.pending
                            && row.date >= data.purchased =>
                    {
                        (
                            row.units == summary.pending,
                            (row.date - data.refund.unwrap().due).num_days(),
                        )
                    }
                    _ => continue,
                };
                let vendor_fit = similarity(&vendor, &row.merchant);
                let suggested = match kind {
                    Kind::Purchase => exact && gap.abs() <= 7,
                    Kind::Refund => gap.abs() <= 30 && (exact || vendor_fit > 0),
                };
                choices.push(Choice {
                    index,
                    exact,
                    gap,
                    vendor_fit,
                    suggested,
                });
            }
            choices.sort_by_key(|c| {
                (
                    Reverse(c.suggested),
                    Reverse(c.exact),
                    Reverse(c.vendor_fit),
                    c.gap.abs(),
                )
            });
        }
        let suggested = choices.partition_point(|c| c.suggested);
        Ok(Review {
            id,
            kind,
            choices,
            suggested,
        })
    }

    pub fn write_register(&self, out: &mut csv::Writer<Vec<u8>>, today: Date) -> Result<()> {
        out.write_record([
            "Receipt",
            "Vendor",
            "Purchased",
            "Currency",
            "Total",
            "Notes",
            "Has file",
            "Purchase status",
            "Debit ID",
            "Posted vendor",
            "Posted date",
            "Posted amount",
            "Return by",
            "Return status",
            "Warranty ends",
            "Warranty status",
            "Expected refund",
            "Refund due",
            "Refund status",
            "Received",
            "Outstanding",
            "Credit IDs",
            "As of",
        ])?;
        for &id in &self.order {
            let r = &self.book.receipts[&id];
            let d = &r.data;
            let s = &self.summaries[&id];
            let payment = r.debit.and_then(|tid| self.book.statements.get(tid));
            let status = |kind| {
                s.deadlines
                    .iter()
                    .find(|e| e.kind == kind)
                    .map(|e| e.status(today))
                    .unwrap_or_default()
            };
            let code = &d.currency;
            let date = |value: Option<Date>| value.map(|x| x.to_string()).unwrap_or_default();
            out.write_record([
                id.to_string(),
                safe_text(&d.vendor),
                d.purchased.to_string(),
                code.clone(),
                decimal(d.total, code),
                safe_text(&d.note),
                d.reference.is_some().to_string(),
                s.debit_state.label().into(),
                r.debit.map(|n| n.to_string()).unwrap_or_default(),
                payment.map(|e| safe_text(&e.merchant)).unwrap_or_default(),
                date(payment.map(|e| e.date)),
                payment.map(|e| decimal(e.units, code)).unwrap_or_default(),
                date(d.return_by),
                if d.returned {
                    "Returned".into()
                } else {
                    status(Window::Return)
                },
                date(d.warranty),
                status(Window::Warranty),
                d.refund
                    .map(|f| decimal(f.expected, code))
                    .unwrap_or_default(),
                date(d.refund.map(|f| f.due)),
                status(Window::Refund),
                decimal(s.received, code),
                decimal(s.pending, code),
                r.credits
                    .iter()
                    .map(u64::to_string)
                    .collect::<Vec<_>>()
                    .join("; "),
                today.to_string(),
            ])?;
        }
        Ok(())
    }
}

pub struct Review {
    pub id: u64,
    pub kind: Kind,
    pub choices: Vec<Choice>,
    pub suggested: usize,
}

pub struct Choice {
    pub index: usize,
    pub exact: bool,
    pub gap: i64,
    vendor_fit: u8,
    suggested: bool,
}

impl Choice {
    pub fn reason(&self, kind: Kind) -> String {
        let amount = if self.exact {
            "Exact amount"
        } else if kind == Kind::Purchase {
            "Amount differs"
        } else {
            "Partial"
        };
        let anchor = if kind == Kind::Purchase {
            "purchase"
        } else {
            "due date"
        };
        let vendor = match self.vendor_fit {
            3 => "same vendor",
            2 => "vendor included",
            1 => "shared word",
            _ => "vendor differs",
        };
        format!("{amount} · {vendor} · {:+}d from {anchor}", self.gap)
    }

    pub fn row<'a>(&self, snapshot: &'a Snapshot) -> &'a Entry {
        &snapshot.book.statements.rows[self.index]
    }
}

fn words(label: &str) -> String {
    label
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn similarity(vendor: &str, other: &str) -> u8 {
    let other = words(other);
    if vendor.is_empty() || other.is_empty() {
        return 0;
    }
    if vendor == other {
        return 3;
    }
    if format!(" {other} ").contains(&format!(" {vendor} ")) {
        return 2;
    }
    if vendor
        .split_whitespace()
        .any(|w| w.chars().count() >= 3 && other.split_whitespace().any(|o| o == w))
    {
        return 1;
    }
    0
}
