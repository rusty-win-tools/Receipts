use anyhow::{Context, Result, bail, ensure};
use chrono::{Local, NaiveDate as Date};
use rusty_receipts_engine::{
    import::{Import, PAGE},
    local::{Profile, export},
    ocr,
    register::{Book, DebitState, Details, Kind, Refund, Snapshot, Window},
    statement::{Entry, Order, amount, currency, date, decimal, money},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::Read,
    path::{Path, PathBuf},
};

#[derive(Default)]
pub struct Engine {
    session: Option<Session>,
}

impl Engine {
    pub fn handle(&mut self, request: &Value) -> Result<Value> {
        if self.session.is_none() {
            self.session = Some(Session::open(crate::data_dir()?.join("receipts.json"))?);
        }
        self.session
            .as_mut()
            .context("Profile unavailable")?
            .handle(request, Local::now().date_naive())
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Fields {
    vendor: String,
    purchase: String,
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
    fn parse(self) -> Result<Details> {
        let optional = |value: &str| {
            (!value.trim().is_empty())
                .then(|| date(value, Order::Ymd))
                .transpose()
        };
        let currency = currency(&self.code)?;
        let refund = if self.expected.trim().is_empty() && self.due.trim().is_empty() {
            None
        } else {
            ensure!(
                !self.expected.trim().is_empty() && !self.due.trim().is_empty(),
                "Provide both the refund amount and due date"
            );
            Some(Refund {
                expected: amount(&self.expected, &currency, false).context("Expected refund")?,
                due: date(&self.due, Order::Ymd).context("Refund due")?,
            })
        };
        let details = Details {
            vendor: self.vendor.split_whitespace().collect::<Vec<_>>().join(" "),
            purchased: date(&self.purchase, Order::Ymd).context("Purchase date")?,
            total: amount(&self.total, &currency, false).context("Receipt total")?,
            currency,
            refund,
            note: self.note.trim().to_owned(),
            reference: self.reference,
            return_by: optional(&self.return_by).context("Return deadline")?,
            returned: self.returned,
            warranty: optional(&self.warranty).context("Warranty end")?,
        };
        details.validate()?;
        Ok(details)
    }
}

struct Session {
    profile: Profile,
    snapshot: Snapshot,
    revision: u64,
    import: Import,
}

fn number(request: &Value, key: &str) -> Result<u64> {
    request[key]
        .as_u64()
        .with_context(|| format!("Select a valid {key}"))
}

fn file(request: &Value) -> Result<&Path> {
    Ok(Path::new(
        request["path"].as_str().context("Choose a local file")?,
    ))
}

fn attachment(path: &Path) -> Result<bool> {
    ocr::check_reference(path)?;
    ensure!(
        path.symlink_metadata()?.is_file(),
        "Choose a local file, not a link"
    );
    let file = std::fs::File::open(path)?;
    let allow_ocr = file.metadata()?.len() <= 32 * 1024 * 1024;
    // A reference can outlive a codec installation. Check the container without decoding it.
    let mut head = vec![];
    file.take(1024).read_to_end(&mut head)?;
    let format = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let valid =
        match format.as_str() {
            "pdf" => head.windows(5).any(|s| s == b"%PDF-"),
            "jpg" | "jpeg" => head.starts_with(b"\xff\xd8\xff"),
            "png" => head.starts_with(b"\x89PNG\r\n\x1a\n"),
            "bmp" => head.starts_with(b"BM"),
            "tif" | "tiff" => matches!(
                head.get(..4),
                Some(b"II*\0" | b"MM\0*" | b"II+\0" | b"MM\0+")
            ),
            "webp" => head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP"),
            "heic" => {
                head.get(4..8) == Some(b"ftyp")
                    && head[8..].as_chunks::<4>().0.iter().any(|brand| {
                        matches!(brand, b"heic" | b"heix" | b"hevc" | b"hevx" | b"mif1")
                    })
            }
            _ => false,
        };
    ensure!(
        valid,
        "The selected file does not match its photo or PDF format"
    );
    Ok(allow_ocr)
}

fn entry(row: &Entry) -> Value {
    json!({"id":row.id, "name":row.merchant, "date":row.date,"amount":money(row.units,&row.currency),
        "debit":row.units<0,"batch":row.batch})
}

fn linked_entry(snap: &Snapshot, row: &Entry) -> Value {
    let mut data = entry(row);
    // Match Snapshot's newest-first statement order so a linked row can open the correct page.
    let position = snap.transactions.partition_point(|&index| {
        let item = &snap.book.statements.rows[index];
        (item.date, item.id) > (row.date, row.id)
    });
    data["position"] = json!(position);
    data["reason"] = json!(if row.units < 0 {
        "Purchase debit"
    } else {
        "Refund credit"
    });
    data
}

fn offset(request: &Value) -> usize {
    request["offset"].as_u64().unwrap_or(0) as usize
}

impl Session {
    fn open(path: PathBuf) -> Result<Self> {
        let (profile, book) = Profile::open::<Book>(path)?;
        Ok(Self {
            profile,
            snapshot: Snapshot::build(book)?,
            revision: u64::from(std::process::id()) << 32,
            import: Import::default(),
        })
    }

    fn handle(&mut self, request: &Value, today: Date) -> Result<Value> {
        let op = request["op"].as_str().context("Choose an action")?;
        let saved = &self.snapshot.book;
        match op {
            "list" => return self.list(request, today),
            "draft" => return self.draft(request, today),
            "review" => return self.review(request, today),
            "read_statement" | "clear_import" | "preview_statement" | "preview_page" => {
                let mut value = self.import.handle(request, &saved.statements)?;
                if value.is_object() {
                    value["revision"] = json!(self.revision);
                }
                return Ok(value);
            }
            "ocr" => {
                let path = file(request)?;
                ensure!(
                    attachment(path)?,
                    "OCR accepts up to 32 MiB. Keep the reference or choose a smaller copy."
                );
                return Ok(json!(ocr::recognize(path)?));
            }
            "attach" => {
                let paths = request["paths"]
                    .as_array()
                    .context("Choose an attachment")?;
                let [item] = paths.as_slice() else {
                    bail!("Choose exactly one receipt photo or PDF");
                };
                let path = Path::new(item.as_str().context("Choose a local file")?);
                return Ok(json!({"ocr":attachment(path)?}));
            }
            "export" => {
                export(file(request)?, |out| {
                    self.snapshot.write_register(out, today)
                })?;
                return Ok(json!(true));
            }
            _ => ensure!(
                request["revision"].as_u64() == Some(self.revision),
                "The register changed. Reload this view and review your action"
            ),
        }
        let mut next = saved.clone();
        let mut response = json!({});
        match op {
            "commit" => self.import.apply(request, &mut next.statements)?,
            "save" => {
                let id: Option<u64> = serde_json::from_value(request["id"].clone())?;
                let fields: Fields = serde_json::from_value(request["fields"].clone())?;
                let data = fields.parse()?;
                if let Some(path) = &data.reference
                    && id
                        .and_then(|id| saved.receipts.get(&id))
                        .and_then(|r| r.data.reference.as_ref())
                        != Some(path)
                {
                    attachment(path)?;
                }
                if let Some(other) = saved.duplicate(id, &data)
                    && request["confirm_duplicate"].as_u64() != Some(other)
                {
                    return Ok(json!({"duplicate":other}));
                }
                let receipt = next.store(id, data)?;
                response["id"] = json!(receipt);
                if id.is_none()
                    && let Some(tx) = request["source_tx"].as_u64()
                    && let Some(row) = saved.statements.get(tx)
                    && !self.snapshot.owners.contains_key(&tx)
                    && row.units < 0
                    && row.currency == next.receipts[&receipt].data.currency
                {
                    let r = &next.receipts[&receipt].data;
                    response["offer"] = json!({"name":r.vendor, "date":r.purchased,
                        "amount":money(r.total,&r.currency), "source":entry(row),
                        "different":row.units != -r.total});
                }
            }
            "delete" | "link" | "unlink" | "remove_batch" => {
                ensure!(request["confirmed"] == true, "Confirm this change first");
                let id = number(request, "id")?;
                match op {
                    "delete" => {
                        next.receipts
                            .remove(&id)
                            .context("Receipt no longer exists")?;
                    }
                    "link" => next.link(
                        id,
                        number(request, "tx")?,
                        match request["kind"].as_str() {
                            Some("debit") => Kind::Purchase,
                            Some("credit") => Kind::Refund,
                            _ => bail!("Choose a purchase or refund"),
                        },
                    )?,
                    "unlink" => next.unlink(id, number(request, "tx")?)?,
                    _ => {
                        ensure!(
                            saved
                                .statements
                                .rows
                                .iter()
                                .filter(|r| r.batch == id)
                                .count()
                                == number(request, "count")? as usize,
                            "Recheck the import size"
                        );
                        next.remove_batch(id)?;
                    }
                }
            }
            _ => bail!("Unknown Receipts action"),
        }
        let snapshot = Snapshot::build(next)?;
        self.profile.save(&snapshot.book)?;
        self.snapshot = snapshot;
        self.revision += 1;
        if matches!(op, "commit" | "remove_batch") {
            self.import.clear();
        }
        response["revision"] = json!(self.revision);
        Ok(response)
    }

    fn draft(&self, request: &Value, today: Date) -> Result<Value> {
        let mut data = json!({"revision":self.revision,"purchase":today});
        if let Some(id) = request["id"].as_u64() {
            let r = &self
                .snapshot
                .book
                .receipts
                .get(&id)
                .context("Select a receipt")?
                .data;
            data = json!({"revision":self.revision,"id":id,"vendor":r.vendor,"purchase":r.purchased,
                "code":r.currency,"total":decimal(r.total,&r.currency),"note":r.note,
                "reference":r.reference,"return_by":r.return_by,"returned":r.returned,"warranty":r.warranty,
                "expected":r.refund.map(|f|decimal(f.expected,&r.currency)),"due":r.refund.map(|f|f.due)});
        } else if let Some(tx) = request["tx"].as_u64() {
            let row = self
                .snapshot
                .book
                .statements
                .get(tx)
                .context("Select a transaction")?;
            ensure!(
                row.units < 0 && !self.snapshot.owners.contains_key(&tx),
                "Choose an unlinked debit"
            );
            data = json!({"revision":self.revision,"vendor":row.merchant,"purchase":row.date,
                "code":row.currency,"total":decimal(-row.units,&row.currency)});
        }
        Ok(data)
    }

    fn list(&self, request: &Value, today: Date) -> Result<Value> {
        let snap = &self.snapshot;
        let filter = request["filter"]
            .as_str()
            .unwrap_or("")
            .trim()
            .to_lowercase();
        let mode = request["mode"].as_u64().unwrap_or(0);
        let matches = |s: &str| s.to_lowercase().contains(&filter);
        let mut rows = vec![];
        let mut total = 0;
        let start = offset(request);
        let mut push = |render: &dyn Fn() -> Value| {
            if (start..start.saturating_add(PAGE)).contains(&total) {
                rows.push(render());
            }
            total += 1;
        };
        match request["kind"].as_str() {
            Some("receipts") => {
                for &id in &snap.order {
                    let r = &snap.book.receipts[&id];
                    let d = &r.data;
                    let s = &snap.summaries[&id];
                    let refund = s.deadlines.iter().find(|e| e.kind == Window::Refund);
                    if !(matches(&d.vendor)
                        || matches(&d.note)
                        || matches(&d.currency)
                        || matches(&d.purchased.to_string()))
                        || !match mode {
                            1 => r.debit.is_none(),
                            2 => s.debit_state == DebitState::Ambiguous,
                            3 => s.pending > 0,
                            4 => r.debit.is_some(),
                            5 => refund.is_some_and(|e| e.active(today) && e.date < today),
                            _ => true,
                        }
                    {
                        continue;
                    }
                    push(&|| {
                        json!({"id":id,"name":d.vendor,"date":d.purchased,"amount":money(d.total,&d.currency),
                        "status":s.debit_state.label(),"pending":(s.pending>0).then(||money(s.pending,&d.currency)),
                        "refund_status":refund.map(|e|e.status(today)),"refund":matches!(mode,3|5)})
                    });
                }
            }
            Some("deadlines") => {
                for deadline in &snap.deadlines {
                    let r = &snap.book.receipts[&deadline.receipt].data;
                    let refund = deadline.kind == Window::Refund;
                    if (request["refunds"] == true && !refund)
                        || !(matches(&r.vendor)
                            || matches(&deadline.date.to_string())
                            || matches(&r.currency))
                        || !match mode {
                            1 => deadline.active(today) && (0..=30).contains(&deadline.days(today)),
                            2 => {
                                deadline.active(today)
                                    && deadline.kind == Window::Refund
                                    && deadline.date < today
                            }
                            3 => !deadline.active(today),
                            4 => true,
                            _ => deadline.active(today),
                        }
                    {
                        continue;
                    }
                    push(&|| {
                        json!({"id":deadline.receipt,"name":r.vendor,"date":deadline.date,
                        "refund":refund,"pending":refund.then(||money(snap.summaries[&deadline.receipt].pending,&r.currency)),
                        "status":deadline.status(today),"amount":deadline.kind.label()})
                    });
                }
            }
            Some("statements") => {
                let mut counts = HashMap::new();
                for row in &snap.book.statements.rows {
                    let (count, linked) = counts.entry(row.batch).or_insert((0usize, 0usize));
                    *count += 1;
                    *linked += usize::from(snap.owners.contains_key(&row.id));
                }
                for &index in &snap.transactions {
                    let row = &snap.book.statements.rows[index];
                    let owner = snap.owners.get(&row.id);
                    if !(matches(&row.merchant)
                        || matches(&row.currency)
                        || matches(&row.date.to_string()))
                        || !match mode {
                            1 => row.units < 0 && owner.is_none(),
                            2 => row.units > 0 && owner.is_none(),
                            3 => owner.is_some(),
                            4 => row.units < 0,
                            5 => row.units > 0,
                            6 => owner.is_none(),
                            _ => true,
                        }
                    {
                        continue;
                    }
                    push(&|| {
                        let mut value = entry(row);
                        value["owner"] = json!(owner);
                        let (count, linked) = counts[&row.batch];
                        value["count"] = json!(count);
                        value["linked_count"] = json!(linked);
                        value["status"] =
                            json!(owner.map_or_else(
                                || "Unlinked".to_owned(),
                                |id| format!("Receipt #{id}")
                            ));
                        value
                    });
                }
            }
            _ => bail!("Choose a register view"),
        }
        Ok(
            json!({"revision":self.revision,"offset":start,"rows":rows,"total":total,"today":today,
            "receipts":snap.order.len(),"statements":snap.transactions.len(),
            "pending":snap.summaries.values().filter(|s|s.pending>0).count(),
            "overdue":snap.deadlines.iter().filter(|d|d.active(today) && d.date<today).count(),
            "unmatched":snap.book.receipts.values().filter(|r|r.debit.is_none()).count(),
            "active":snap.deadlines.iter().filter(|d|d.active(today)).count(),
            "matched":snap.book.receipts.values().filter(|r|r.debit.is_some()).count()}),
        )
    }

    fn review(&self, request: &Value, today: Date) -> Result<Value> {
        let id = number(request, "id")?;
        let snap = &self.snapshot;
        let r = snap
            .book
            .receipts
            .get(&id)
            .context("Select a receipt in the register")?;
        let d = &r.data;
        let s = &snap.summaries[&id];
        let code = &d.currency;
        let filter = request["filter"]
            .as_str()
            .unwrap_or("")
            .trim()
            .to_lowercase();
        let start = offset(request);
        let mut total = 0;
        let mut suggestions = 0;
        let mut eligible = 0;
        let mut rows = vec![];
        let mut add = |row: &Entry, render: &dyn Fn() -> Value| {
            if row.merchant.to_lowercase().contains(&filter)
                || row.date.to_string().contains(&filter)
            {
                if (start..start.saturating_add(PAGE)).contains(&total) {
                    rows.push(render());
                }
                total += 1;
            }
        };
        match request["kind"].as_str() {
            Some("linked") => {
                for tx in r.debit.into_iter().chain(r.credits.iter().copied()) {
                    let row = snap
                        .book
                        .statements
                        .get(tx)
                        .context("Linked entry missing")?;
                    add(row, &|| linked_entry(snap, row));
                }
            }
            Some(kind @ ("debit" | "credit")) => {
                let kind = if kind == "debit" {
                    Kind::Purchase
                } else {
                    Kind::Refund
                };
                let review = snap.review(id, kind)?;
                suggestions = review.suggested;
                eligible = review.choices.len();
                let limit = if request["manual"] == true {
                    review.choices.len()
                } else {
                    review.suggested
                };
                for choice in review.choices.iter().take(limit) {
                    let row = choice.row(snap);
                    add(row, &|| {
                        let mut reason = choice.reason(kind);
                        if kind == Kind::Refund {
                            reason.push_str(&format!(
                                " · {} would remain",
                                money(s.pending - row.units, code)
                            ));
                        }
                        let mut data = entry(row);
                        data["reason"] = json!(reason);
                        data
                    });
                }
            }
            _ => bail!("Choose which transactions to review"),
        }
        let deadlines: Vec<_> = s
            .deadlines
            .iter()
            .map(|deadline| {
                format!(
                    "{}  ·  {}  ·  {}",
                    deadline.kind.label(),
                    deadline.date,
                    deadline.status(today)
                )
            })
            .collect();
        let shown_links = match request["kind"].as_str() {
            Some("debit") => r.debit.as_slice(),
            Some("credit") => r.credits.as_slice(),
            _ => &[],
        };
        let linked: Vec<_> = shown_links
            .iter()
            .take(6)
            .filter_map(|&id| {
                snap.book
                    .statements
                    .get(id)
                    .map(|row| linked_entry(snap, row))
            })
            .collect();
        Ok(
            json!({"revision":self.revision,"offset":start,"total":total,"rows":rows,"today":today,
            "suggestions":suggestions,"eligible":eligible,
            "id":id,"name":d.vendor,"date":d.purchased,"amount":money(d.total,code),
            "reference":d.reference,"note":d.note,"status":s.debit_state.label(),"deadlines":deadlines,"returned":d.returned,
            "applied":linked,"applied_count":shown_links.len(),"expected":d.refund.map(|f|money(f.expected,code)),
            "linked":r.debit.is_some(),"has_refund":d.refund.is_some(),"received":money(s.received,code),"pending":money(s.pending,code),
            "complete":d.refund.is_some() && s.pending == 0,
            "progress":d.refund.map(|f| (i128::from(s.received)*100/i128::from(f.expected)) as i64)}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct Fixture(PathBuf);
    impl Fixture {
        fn new(name: &str) -> Self {
            let path = std::env::current_dir()
                .unwrap()
                .join(format!(".receipts-{name}-{}", std::process::id()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
        fn open(&self) -> Session {
            Session::open(self.0.join("receipts.json")).unwrap()
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn today() -> Date {
        "2024-03-21".parse().unwrap()
    }
    fn save(s: &Session) -> Value {
        json!({"op":"save","revision":s.revision,"fields":{"vendor":"Synthetic Market","total":"12.50","code":"USD",
            "purchase":"2024-02-29","expected":"5.01","due":"2024-03-20"}})
    }
    #[test]
    fn invalid_and_multi_file_attachments_are_rejected_without_saving() {
        let fixture = Fixture::new("attachments");
        let path = fixture.0.join("invalid.png");
        fs::write(&path, b"not an image").unwrap();
        let mut s = fixture.open();
        for paths in [json!([path]), json!([path, path]), json!([fixture.0])] {
            assert!(
                s.handle(&json!({"op":"attach","paths":paths}), today())
                    .is_err()
            );
        }
        assert!(!fixture.0.join("receipts.json").exists());
    }
    #[test]
    fn prefilling_from_a_debit_offers_the_exact_row_but_never_links_it() {
        let fixture = Fixture::new("source");
        let mut s = fixture.open();
        let sheet = s.handle(&json!({"op":"read_statement","text":"Date,Merchant,Amount,Currency\n2024-03-01,Synthetic Market,-12,USD"}),today()).unwrap();
        let preview = s
            .handle(
                &json!({"op":"preview_statement","ticket":sheet["ticket"],
            "date":0,"merchant":1,"amount":2,"currency":3,"order":0,"sign":0}),
                today(),
            )
            .unwrap();
        s.handle(
            &json!({"op":"commit","revision":s.revision,"ticket":preview["ticket"],"confirmed":true}),
            today(),
        )
        .unwrap();
        let mut request = save(&s);
        request["source_tx"] = json!(1);
        let result = s.handle(&request, today()).unwrap();
        assert_eq!(result["offer"]["source"]["amount"], "USD -12.00");
        assert_eq!(result["offer"]["different"], true);
        assert_eq!(fixture.open().snapshot.book.receipts[&1].debit, None);
    }
    #[test]
    fn duplicate_receipt_requires_confirmation_and_invalid_edit_is_not_saved() {
        let fixture = Fixture::new("duplicate");
        let mut s = fixture.open();
        s.handle(&save(&s), today()).unwrap();
        let mut second = save(&s);
        assert_eq!(s.handle(&second, today()).unwrap()["duplicate"], 1);
        assert_eq!(fixture.open().snapshot.book.receipts.len(), 1);
        second["confirm_duplicate"] = json!(1);
        s.handle(&second, today()).unwrap();
        let mut edit = save(&s);
        edit["id"] = json!(1);
        edit["fields"]["due"] = json!("");
        assert!(s.handle(&edit, today()).is_err());
        assert_eq!(fixture.open().snapshot.book.receipts.len(), 2);
    }
    #[test]
    fn explicit_partial_credit_survives_reload_and_blocks_removing_linked_batch() {
        let fixture = Fixture::new("credit");
        let mut s = fixture.open();
        s.handle(&save(&s), today()).unwrap();
        let input=s.handle(&json!({"op":"read_statement","text":"Date,Merchant,Amount,Currency\n2024-03-16,Synthetic Market,2.00,USD"}),today()).unwrap();
        let preview=s.handle(&json!({"op":"preview_statement","ticket":input["ticket"],"date":0,"merchant":1,"amount":2,"currency":3,"sign":0,"order":0}),today()).unwrap();
        s.handle(
            &json!({"op":"commit","revision":s.revision,"ticket":preview["ticket"],"confirmed":true}),
            today(),
        )
        .unwrap();
        let mut link = json!({"op":"link","revision":s.revision,"kind":"credit","id":1,"tx":1});
        assert!(s.handle(&link, today()).is_err());
        link["confirmed"] = json!(true);
        s.handle(&link, today()).unwrap();
        assert!(s.handle(&json!({"op":"remove_batch","id":1,"count":1,"confirmed":true,"revision":s.revision}),today()).is_err());
        let data = fixture
            .open()
            .review(&json!({"id":1,"kind":"linked"}), today())
            .unwrap();
        assert_eq!(data["pending"], "USD 3.01");
        assert_eq!(data["total"], 1);
    }

    #[test]
    fn due_dates_and_refund_views_follow_local_calendar_including_the_last_day() -> Result<()> {
        let fixture = Fixture::new("overdue");
        let mut s = fixture.open();
        let mut receipt = save(&s);
        receipt["fields"]["return_by"] = json!("2024-03-20");
        receipt["fields"]["warranty"] = json!("2025-03-20");
        s.handle(&receipt, today())?;
        let due = "2024-03-20".parse()?;
        let register = json!({"kind":"receipts","filter":"usd","mode":5});
        assert_eq!(s.list(&register, due)?["total"], 0);
        let overdue = s.list(&register, today())?;
        assert_eq!(overdue["total"], 1);
        assert_eq!(overdue["rows"][0]["refund_status"], "Overdue by 1d");
        let all = s.list(&json!({"kind":"deadlines","mode":4}), today())?;
        assert_eq!(all["total"], 3);
        assert_eq!(all["active"], 2);
        let refunds = s.list(&json!({"kind":"deadlines","mode":4,"refunds":true}), due)?;
        assert_eq!(refunds["total"], 1);
        assert_eq!(refunds["rows"][0]["status"], "Due today");
        assert_eq!(refunds["rows"][0]["pending"], "USD 5.01");
        Ok(())
    }

    #[test]
    fn link_review_tracks_the_original_statement_position_and_remaining_balance() -> Result<()> {
        let fixture = Fixture::new("review");
        let mut s = fixture.open();
        s.handle(&save(&s), today())?;
        let sheet = s.handle(&json!({"op":"read_statement","text":
            "Date,Merchant,Amount,Currency\n2024-03-01,Synthetic Market,-12.50,USD\n2024-03-18,Synthetic Market,5.01,USD\n2024-03-18,Other,9.99,USD"}), today())?;
        let preview = s.handle(
            &json!({"op":"preview_statement","ticket":sheet["ticket"],
            "date":0,"merchant":1,"amount":2,"currency":3,"order":0,"sign":0}),
            today(),
        )?;
        s.handle(&json!({"op":"commit","ticket":preview["ticket"],"revision":s.revision,"confirmed":true}),today())?;
        for (kind, tx) in [("debit", 1), ("credit", 2)] {
            let matches = s.review(&json!({"kind":kind,"id":1,"filter":"2024-03"}), today())?;
            assert_eq!(matches["total"], 1);
            s.handle(&json!({"op":"link","id":1,"tx":tx,"kind":kind,"revision":s.revision,"confirmed":true}),today())?;
        }
        let paid = s.review(&json!({"id":1,"kind":"credit"}), today())?;
        assert_eq!(paid["complete"], true);
        assert_eq!(paid["applied"][0]["position"], 1);
        let linked = s.list(
            &json!({"kind":"statements","mode":3,"filter":"usd"}),
            today(),
        )?;
        assert_eq!(linked["rows"][0]["linked_count"], 2);
        assert_eq!(
            s.list(&json!({"kind":"statements","mode":6}), today())?["total"],
            1
        );
        assert_eq!(
            s.list(&json!({"kind":"receipts","mode":4}), today())?["total"],
            1
        );
        s.handle(
            &json!({"op":"unlink","id":1,"tx":2,"revision":s.revision,"confirmed":true}),
            today(),
        )?;
        assert_eq!(
            s.list(&json!({"kind":"receipts","mode":5}), today())?["overdue"],
            1
        );
        Ok(())
    }
}
