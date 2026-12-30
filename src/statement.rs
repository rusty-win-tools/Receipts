use anyhow::{Context, Result, bail, ensure};
use chrono::{Datelike, NaiveDate as Date};
use csv::{ReaderBuilder, StringRecord, Trim};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::Read,
    path::Path,
};

const MAX_FILE: usize = 16 * 1024 * 1024;
const MAX_ROWS: usize = 100_000;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Order {
    Ymd,
    Mdy,
    Dmy,
}

pub fn date(input: &str, order: Order) -> Result<Date> {
    let separator = input
        .chars()
        .find(|c| matches!(c, '-' | '/' | '.'))
        .context("use a date separator: - / or .")?;
    let mut fields = input.trim().split(separator);
    let [a, b, c] = std::array::from_fn(|_| fields.next().unwrap_or_default());
    let (year, month, day) = match order {
        Order::Ymd => (a, b, c),
        Order::Mdy => (c, a, b),
        Order::Dmy => (c, b, a),
    };
    ensure!(
        fields.next().is_none()
            && year.len() == 4
            && month.len() <= 2
            && day.len() <= 2
            && [a, b, c]
                .iter()
                .all(|s| !s.is_empty() && s.bytes().all(|v| v.is_ascii_digit())),
        "check the date order and use a four-digit year"
    );
    Date::from_ymd_opt(year.parse()?, month.parse()?, day.parse()?)
        .filter(|d| (1900..=9998).contains(&d.year()))
        .context("invalid calendar date (years 1900–9998)")
}

pub fn currency(value: &str) -> Result<String> {
    let code = value.trim().to_ascii_uppercase();
    ensure!(
        code.len() == 3 && code.bytes().all(|b| b.is_ascii_uppercase()),
        "enter a three-letter currency code, for example USD or EUR"
    );
    Ok(code)
}

fn precision(code: &str) -> usize {
    match code {
        "BIF" | "CLP" | "DJF" | "GNF" | "ISK" | "JPY" | "KMF" | "KRW" | "PYG" | "RWF" | "UGX"
        | "VND" | "VUV" | "XAF" | "XOF" | "XPF" => 0,
        "BHD" | "IQD" | "JOD" | "KWD" | "LYD" | "OMR" | "TND" => 3,
        "CLF" | "UYW" => 4,
        _ => 2,
    }
}

pub fn decimal(units: i64, code: &str) -> String {
    let digits = precision(code);
    if digits == 0 {
        return units.to_string();
    }
    let scale = 10_u64.pow(digits as u32);
    let n = units.unsigned_abs();
    let sign = if units < 0 { "-" } else { "" };
    format!("{sign}{}.{:0digits$}", n / scale, n % scale)
}

pub fn money(units: i64, code: &str) -> String {
    format!("{code} {}", decimal(units, code))
}

pub fn amount(text: &str, code: &str, comma: bool) -> Result<i64> {
    let mut s = text.trim();
    ensure!(s.len() <= 80, "amount is too long");
    let mut sign = None;
    if s.starts_with('(') && s.ends_with(')') {
        sign = Some(-1);
        s = s[1..s.len() - 1].trim();
    }
    let mut symbol = false;
    while let Some(c) = s.chars().next() {
        match c {
            '-' | '+' | '−' if sign.is_none() => sign = Some(if c == '+' { 1 } else { -1 }),
            '$' | '£' | '€' | '¥' | '₹' if !symbol => {
                ensure!(
                    match c {
                        '$' => matches!(
                            code,
                            "USD"
                                | "CAD"
                                | "AUD"
                                | "NZD"
                                | "HKD"
                                | "SGD"
                                | "MXN"
                                | "ARS"
                                | "CLP"
                                | "COP"
                                | "TWD"
                        ),
                        '£' => code == "GBP",
                        '€' => code == "EUR",
                        '¥' => matches!(code, "JPY" | "CNY"),
                        _ => code == "INR",
                    },
                    "currency symbol conflicts with the currency code"
                );
                symbol = true;
            }
            _ => break,
        }
        s = s[c.len_utf8()..].trim_start();
    }
    let (point, group) = if comma { (',', '.') } else { ('.', ',') };
    let (whole, fraction) = match s.split_once(point) {
        Some((_, "")) => bail!("missing digits after the decimal separator"),
        Some(pair) => pair,
        None => (s, ""),
    };
    let digits = precision(code);
    ensure!(
        fraction.len() <= digits && fraction.bytes().all(|v| v.is_ascii_digit()),
        "check the decimal separator; {code} accepts at most {digits} decimal places"
    );
    let whole = whole.replace(['\u{a0}', '\u{202f}'], " ");
    ensure!(
        !whole.contains(' ') || !whole.contains(group),
        "mixed thousands separators"
    );
    let mut parts = whole.split([group, ' ']).peekable();
    let mut units = 0_i64;
    let mut first = true;
    while let Some(part) = parts.next() {
        if first && part.is_empty() && !fraction.is_empty() && parts.peek().is_none() {
            break;
        }
        ensure!(
            !part.is_empty() && part.bytes().all(|v| v.is_ascii_digit()),
            "invalid amount"
        );
        ensure!(
            if first {
                parts.peek().is_none() || part.len() <= 3
            } else {
                part.len() == 3
            },
            "invalid thousands grouping; check the decimal separator"
        );
        for byte in part.bytes() {
            units = units
                .checked_mul(10)
                .and_then(|n| n.checked_add(i64::from(byte - b'0')))
                .context("amount is too large")?;
        }
        first = false;
    }
    for byte in fraction
        .bytes()
        .chain(std::iter::repeat_n(b'0', digits - fraction.len()))
    {
        units = units
            .checked_mul(10)
            .and_then(|n| n.checked_add(i64::from(byte - b'0')))
            .context("amount is too large")?;
    }
    Ok(units * sign.unwrap_or(1))
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Entry {
    pub id: u64,
    pub batch: u64,
    pub date: Date,
    pub merchant: String,
    pub units: i64,
    pub currency: String,
}

impl Entry {
    fn key(&self) -> (Date, String, i64, String) {
        (
            self.date,
            self.merchant.to_lowercase(),
            self.units,
            self.currency.clone(),
        )
    }
}

pub struct Sheet {
    pub name: String,
    pub headers: StringRecord,
    pub records: Vec<StringRecord>,
    pub delimiter: u8,
}

// Do not let a malformed quoted field silently swallow later statement rows.
fn check_quotes(bytes: &[u8], delimiter: u8) -> Result<()> {
    let mut start = true;
    let mut quoted = false;
    let mut closed = false;
    let mut input = bytes.iter().copied().peekable();
    while let Some(b) = input.next() {
        if quoted {
            if b == b'"' {
                if input.peek() == Some(&b'"') {
                    input.next();
                } else {
                    quoted = false;
                    closed = true;
                }
            }
        } else if b == delimiter || matches!(b, b'\r' | b'\n') {
            start = true;
            closed = false;
        } else if b == b'"' && start {
            quoted = true;
            start = false;
        } else {
            ensure!(
                !closed && b != b'"',
                "malformed CSV quoting; double embedded quotes"
            );
            start = false;
        }
    }
    ensure!(!quoted, "unclosed quoted CSV field");
    Ok(())
}

impl Sheet {
    pub fn open(path: &Path) -> Result<Self> {
        let mut bytes = Vec::new();
        File::open(path)
            .context("Cannot open this statement")?
            .take(MAX_FILE as u64 + 1)
            .read_to_end(&mut bytes)
            .context("Cannot read this statement")?;
        ensure!(bytes.len() <= MAX_FILE, "Select a CSV of 16 MiB or less");
        Self::parse(
            &bytes,
            path.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
        )
    }

    pub(crate) fn parse(bytes: &[u8], name: String) -> Result<Self> {
        let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
        ensure!(
            !bytes.contains(&0) && std::str::from_utf8(bytes).is_ok(),
            "Export a UTF-8 CSV, not UTF-16 or a spreadsheet file"
        );
        let delimiter = b"\t;,"
            .iter()
            .copied()
            .max_by_key(|d| {
                ReaderBuilder::new()
                    .delimiter(*d)
                    .from_reader(bytes)
                    .headers()
                    .map_or(0, StringRecord::len)
            })
            .unwrap();
        check_quotes(bytes, delimiter)?;
        let mut reader = ReaderBuilder::new()
            .delimiter(delimiter)
            .trim(Trim::All)
            .from_reader(bytes);
        let headers = reader.headers().context("Unreadable CSV header")?.clone();
        ensure!(
            (3..=64).contains(&headers.len()) && headers.iter().all(|h| h.len() <= 128),
            "Use a header row with 3–64 columns and short column names"
        );
        let mut records = Vec::new();
        for (n, result) in reader.records().enumerate() {
            ensure!(
                n < MAX_ROWS,
                "Split the statement into files of at most {MAX_ROWS} rows"
            );
            let row = result.map_err(|_| {
                anyhow::anyhow!(
                    "Record {}: expected {} fields. Check delimiters and quotes.",
                    n + 2,
                    headers.len()
                )
            })?;
            if row.iter().any(|s| !s.is_empty()) {
                records.push(row);
            }
        }
        ensure!(!records.is_empty(), "The CSV contains no data rows");
        Ok(Self {
            name,
            headers,
            records,
            delimiter,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Sign {
    Negative,
    Positive,
    Split,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Mapping {
    pub date: Option<usize>,
    pub merchant: Option<usize>,
    pub amount: Option<usize>,
    pub credit: Option<usize>,
    pub currency: Option<usize>,
    pub code: String,
    pub order: Order,
    pub sign: Sign,
    pub comma: bool,
    pub repeats: bool,
}

impl Mapping {
    pub fn guess(sheet: &Sheet) -> Self {
        let keys: Vec<_> = sheet
            .headers
            .iter()
            .map(|s| s.to_ascii_lowercase().replace([' ', '_', '-'], ""))
            .collect();
        let find = |choices: &[&str]| {
            choices
                .iter()
                .find_map(|s| keys.iter().position(|k| k == s))
        };
        let debit = find(&["debit", "debits", "withdrawal", "moneyout", "debitamount"]);
        let credit = find(&["credit", "credits", "deposit", "moneyin", "creditamount"]);
        let amount = find(&[
            "amount",
            "value",
            "transactionamount",
            "signedamount",
            "total",
        ]);
        let sign = if amount.is_none() && debit.is_some() && credit.is_some() {
            Sign::Split
        } else if amount.is_none() && debit.is_some() {
            Sign::Positive
        } else {
            Sign::Negative
        };
        Self {
            date: find(&[
                "date",
                "transactiondate",
                "posteddate",
                "postingdate",
                "posted",
                "bookingdate",
            ]),
            merchant: find(&[
                "merchant",
                "vendor",
                "payee",
                "description",
                "details",
                "name",
                "narrative",
            ]),
            amount: amount.or(debit),
            credit,
            currency: find(&["currency", "currencycode", "ccy"]),
            code: String::new(),
            order: Order::Ymd,
            sign,
            comma: false,
            repeats: false,
        }
    }

    fn columns(&self, width: usize) -> Result<()> {
        let mut used = HashSet::new();
        let mut check = |name: &str, index: Option<usize>| -> Result<()> {
            let col = index.with_context(|| format!("Select a {name} column"))?;
            ensure!(
                col < width && used.insert(col),
                "Select a separate column for {name}"
            );
            Ok(())
        };
        check("date", self.date)?;
        check("merchant", self.merchant)?;
        check("amount / debit", self.amount)?;
        if self.sign == Sign::Split {
            check("credit", self.credit)?;
        }
        if self.currency.is_some() {
            check("currency", self.currency)?;
        } else {
            currency(&self.code)?;
        }
        Ok(())
    }

    fn entry(&self, record: &StringRecord, batch: u64, id: u64) -> Result<Entry> {
        let currency = currency(self.currency.map_or(self.code.as_str(), |c| &record[c]))?;
        let merchant = record[self.merchant.unwrap()]
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        ensure!(
            !merchant.is_empty() && merchant.len() <= 512,
            "merchant must be 1–512 bytes"
        );
        let date = date(&record[self.date.unwrap()], self.order).context("date")?;
        let field = &record[self.amount.unwrap()];
        let units = match self.sign {
            Sign::Negative => amount(field, &currency, self.comma).context("amount")?,
            Sign::Positive => -amount(field, &currency, self.comma).context("amount")?,
            Sign::Split => {
                let second = &record[self.credit.unwrap()];
                ensure!(
                    !field.is_empty() || !second.is_empty(),
                    "both debit and credit are blank"
                );
                let part = |s: &str| {
                    if s.is_empty() {
                        Ok(0)
                    } else {
                        amount(s, &currency, self.comma).map(i64::abs)
                    }
                };
                let debit = part(field).context("debit")?;
                let credit = part(second).context("credit")?;
                ensure!(
                    credit == 0 || debit == 0,
                    "both debit and credit are nonzero"
                );
                credit - debit
            }
        };
        Ok(Entry {
            id,
            batch,
            date,
            merchant,
            units,
            currency,
        })
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Statements {
    last_id: u64,
    pub rows: Vec<Entry>,
}

pub struct Preview {
    pub rows: Vec<Entry>,
    pub existing: usize,
    pub repeated: usize,
    pub zero: usize,
    pub debits: usize,
}

impl Statements {
    pub fn validate(&self) -> Result<()> {
        let mut previous = 0;
        for row in &self.rows {
            ensure!(
                row.id > previous
                    && row.id <= self.last_id
                    && row.batch > 0
                    && row.batch <= row.id
                    && !row.merchant.is_empty()
                    && row.merchant.len() <= 512
                    && row.units != 0
                    && row.units != i64::MIN
                    && (1900..=9998).contains(&row.date.year())
                    && currency(&row.currency)? == row.currency,
                "Invalid saved statement entry"
            );
            previous = row.id;
        }
        Ok(())
    }

    pub fn get(&self, id: u64) -> Option<&Entry> {
        self.rows
            .binary_search_by_key(&id, |entry| entry.id)
            .ok()
            .map(|i| &self.rows[i])
    }

    pub fn preview(&self, sheet: &Sheet, map: &Mapping) -> Result<Preview> {
        map.columns(sheet.headers.len())?;
        let mut prior = HashMap::new();
        for entry in &self.rows {
            *prior.entry(entry.key()).or_insert(0_usize) += 1;
        }
        let mut seen = HashSet::new();
        let mut out = Preview {
            rows: Vec::new(),
            existing: 0,
            repeated: 0,
            zero: 0,
            debits: 0,
        };
        let batch = self
            .last_id
            .checked_add(1)
            .context("Statement ID limit reached")?;
        for (n, row) in sheet.records.iter().enumerate() {
            let id = batch
                .checked_add(out.rows.len() as u64)
                .context("Statement ID limit reached")?;
            let entry = map
                .entry(row, batch, id)
                .with_context(|| format!("Data row {}", n + 1))?;
            if entry.units == 0 {
                out.zero += 1;
                continue;
            }
            let key = entry.key();
            if !map.repeats && !seen.insert(key.clone()) {
                out.repeated += 1;
                continue;
            }
            if let Some(count) = prior.get_mut(&key)
                && *count > 0
            {
                *count -= 1;
                out.existing += 1;
                continue;
            }
            out.debits += usize::from(entry.units < 0);
            out.rows.push(entry);
        }
        Ok(out)
    }

    pub fn import(&mut self, preview: &Preview) -> Result<()> {
        let first = preview.rows.first().context("No new entries")?;
        ensure!(
            Some(first.id) == self.last_id.checked_add(1),
            "Rebuild the preview before importing"
        );
        self.rows.extend_from_slice(&preview.rows);
        self.last_id = self.rows.last().unwrap().id;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(data: &str) -> Sheet {
        Sheet::parse(data.as_bytes(), String::new()).unwrap()
    }

    #[test]
    fn exact_minor_units_and_errors() {
        assert_eq!(amount("(£1,234.05)", "GBP", false).unwrap(), -123405);
        assert_eq!(amount("1 234,501", "KWD", true).unwrap(), 1234501);
        assert_eq!(amount("¥200", "JPY", false).unwrap(), 200);
        assert_eq!(decimal(-1, "USD"), "-0.01");
        assert_eq!(decimal(i64::MAX, "USD"), "92233720368547758.07");
        for bad in [
            "",
            "2.005",
            "--2",
            "$€3",
            "12,34",
            "1e3",
            "92233720368547758.08",
        ] {
            assert!(amount(bad, "USD", false).is_err());
        }
        assert!(amount("12.25", "JPY", false).is_err());
    }

    #[test]
    fn quoted_bom_multiline_split_and_date_order() {
        let sheet = fixture(
            "\u{feff}Credit,Payee,Debit,Date,Currency\r\n,\"Test \"\"A\"\",\r\nShop\",\"1,234.50\",29/02/2024,usd\r\n3.5,Fixture,,01/03/2024,EUR",
        );
        let mut map = Mapping::guess(&sheet);
        map.order = Order::Dmy;
        let preview = Statements::default().preview(&sheet, &map).unwrap();
        assert_eq!(preview.rows[0].merchant, "Test \"A\", Shop");
        assert_eq!(preview.rows[0].units, -123450);
        assert_eq!(preview.rows[0].date.to_string(), "2024-02-29");
        assert_eq!(preview.rows[1].units, 350);
        assert_eq!(preview.rows[1].currency, "EUR");
    }

    #[test]
    fn mapped_positive_spend_and_multiset_overlap() {
        let sheet = fixture(
            "Cost;Where;When\n9,25;TEST;02.29.2024\n9,25;test;02.29.2024\n-3,50;Fixture;03.01.2024",
        );
        let mut map = Mapping {
            date: Some(2),
            merchant: Some(1),
            amount: Some(0),
            code: "EUR".into(),
            sign: Sign::Positive,
            comma: true,
            order: Order::Mdy,
            ..Mapping::guess(&sheet)
        };
        let mut db = Statements::default();
        let first = db.preview(&sheet, &map).unwrap();
        assert_eq!(
            (first.rows[0].units, first.rows[1].units, first.repeated),
            (-925, 350, 1)
        );
        db.import(&first).unwrap();
        assert!(db.preview(&sheet, &map).unwrap().rows.is_empty());
        map.repeats = true;
        let extra = db.preview(&sheet, &map).unwrap();
        assert_eq!((extra.rows.len(), extra.existing), (1, 2));
        db.import(&extra).unwrap();
        assert!(db.preview(&sheet, &map).unwrap().rows.is_empty());
    }

    #[test]
    fn invalid_row_rejects_whole_batch_without_echoing_fields() {
        let sheet = fixture("Date,Merchant,Debit,Credit\n2024-01-01,X,1,\n2024-01-02,Fixture,2,3");
        let mut map = Mapping::guess(&sheet);
        map.code = "USD".into();
        let db = Statements::default();
        let error = db.preview(&sheet, &map).err().unwrap();
        let message = format!("{error:#}");
        assert!(message.contains("row 2") && !message.contains("Fixture"));
        assert!(db.rows.is_empty());
        assert!(Sheet::parse(b"A,B,C\n2024-01-01,F,\"4", String::new()).is_err());
        assert!(date("2025-02-29", Order::Ymd).is_err());
    }
}
