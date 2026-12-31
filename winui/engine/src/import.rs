use crate::{
    local::local_path,
    statement::{Mapping, Order, Preview, Sheet, Sign, Statements, money},
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};

pub const PAGE: usize = 100;

#[derive(Default)]
pub struct Import {
    sheet: Option<Sheet>,
    preview: Option<Preview>,
    sequence: u64,
}

impl Import {
    pub fn clear(&mut self) {
        self.sheet = None;
        self.preview = None;
        self.sequence += 1;
    }

    pub fn apply(&self, request: &Value, statements: &mut Statements) -> Result<()> {
        self.check(request)?;
        ensure!(
            request["confirmed"] == true,
            "Confirm the preview before importing"
        );
        let preview = self
            .preview
            .as_ref()
            .context("Review the statement first")?;
        statements.import(preview)
    }

    fn check(&self, request: &Value) -> Result<()> {
        ensure!(
            request["ticket"].as_u64() == Some(self.sequence),
            "Statement changed. Review it again"
        );
        Ok(())
    }

    pub fn handle(&mut self, request: &Value, statements: &Statements) -> Result<Value> {
        match request["op"].as_str() {
            Some("clear_import") => {
                self.check(request)?;
                self.clear();
                Ok(json!(true))
            }
            Some("read_statement") => {
                let sheet = if let Some(text) = request["text"].as_str() {
                    ensure!(
                        request["paths"].is_null(),
                        "Choose a file or paste text separately"
                    );
                    ensure!(
                        text.len() <= 16 * 1024 * 1024,
                        "Use up to 16 MiB of statement text"
                    );
                    Sheet::parse(text.as_bytes(), "Pasted statement".into())?
                } else {
                    let paths = request["paths"].as_array().context("Choose a statement")?;
                    let [file] = paths.as_slice() else {
                        bail!("Choose exactly one CSV or TSV statement");
                    };
                    let path = Path::new(file.as_str().context("Choose a statement")?);
                    local_path(path)?;
                    ensure!(
                        path.symlink_metadata()?.is_file()
                            && path
                                .extension()
                                .is_some_and(|e| e.eq_ignore_ascii_case("csv")
                                    || e.eq_ignore_ascii_case("tsv")),
                        "Choose a CSV or TSV file"
                    );
                    Sheet::open(path)?
                };
                self.clear();
                let map = Mapping::guess(&sheet);
                let samples: Vec<String> = sheet.records[0]
                    .iter()
                    .map(|s| s.chars().take(100).collect())
                    .collect();
                let data = json!({
                    "ticket":self.sequence, "name":sheet.name, "count":sheet.records.len(),
                    "delimiter":match sheet.delimiter { b';'=>"semicolon", b'\t'=>"tab", _=>"comma" },
                    "headers":sheet.headers.iter().collect::<Vec<_>>(), "samples":samples,
                    "date":map.date, "merchant":map.merchant, "amount":map.amount,
                    "currency":map.currency, "credit":map.credit,
                    "sign":match map.sign {Sign::Negative=>0,Sign::Positive=>1,Sign::Split=>2}
                });
                self.sheet = Some(sheet);
                Ok(data)
            }
            Some("preview_statement") => {
                self.check(request)?;
                self.preview = None;
                let sheet = self.sheet.as_ref().context("Choose a statement")?;
                let column = |key: &str| request[key].as_u64().map(|n| n as usize);
                let map = Mapping {
                    date: column("date"),
                    merchant: column("merchant"),
                    amount: column("amount"),
                    credit: column("credit"),
                    currency: column("currency"),
                    code: request["code"].as_str().unwrap_or_default().to_owned(),
                    order: match request["order"].as_u64() {
                        Some(0) => Order::Ymd,
                        Some(1) => Order::Mdy,
                        Some(2) => Order::Dmy,
                        _ => bail!("Choose a date order"),
                    },
                    sign: match request["sign"].as_u64() {
                        Some(0) => Sign::Negative,
                        Some(1) => Sign::Positive,
                        Some(2) => Sign::Split,
                        _ => bail!("Choose a sign convention"),
                    },
                    comma: request["comma"] == true,
                    repeats: request["repeats"] == true,
                };
                self.preview = Some(statements.preview(sheet, &map)?);
                self.sequence += 1;
                let mut page = self.page(0)?;
                let preview = self
                    .preview
                    .as_ref()
                    .context("Review the statement first")?;
                let mut totals = BTreeMap::new();
                for row in &preview.rows {
                    let (debit, credit) = totals.entry(&row.currency).or_insert((0_i128, 0_i128));
                    if row.units < 0 {
                        *debit += i128::from(row.units);
                    } else {
                        *credit += i128::from(row.units);
                    }
                }
                page["currency_count"] = json!(totals.len());
                let total = |units: i128, code: &str| match i64::try_from(units) {
                    Ok(n) => money(n, code),
                    Err(_) => format!("{code} {units} minor units"),
                };
                page["totals"] = json!(
                    totals
                        .into_iter()
                        .map(|(code, (debit, credit))| {
                            format!(
                                "{} debits  ·  {} credits",
                                total(debit, code),
                                total(credit, code)
                            )
                        })
                        .collect::<Vec<_>>()
                );
                Ok(page)
            }
            Some("preview_page") => {
                self.check(request)?;
                self.page(request["offset"].as_u64().unwrap_or(0) as usize)
            }
            _ => bail!("Unknown statement action"),
        }
    }

    fn page(&self, offset: usize) -> Result<Value> {
        let p = self
            .preview
            .as_ref()
            .context("Review the statement first")?;
        let rows: Vec<_> = p
            .rows
            .iter()
            .skip(offset)
            .take(PAGE)
            .map(|r| {
                json!({"date":r.date,"merchant":r.merchant,"amount":money(r.units,&r.currency),
                "kind":if r.units<0 {"Debit"} else {"Credit"}})
            })
            .collect();
        Ok(
            json!({"ticket":self.sequence, "total":p.rows.len(), "offset":offset, "rows":rows,
            "debits":p.debits,"existing":p.existing,"repeated":p.repeated,"zero":p.zero}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_drop_keeps_mapping_and_review_totals_exclude_repeats() {
        let mut import = Import::default();
        let statements = Statements::default();
        let sheet = import.handle(&json!({"op":"read_statement","text":
            "Date,Merchant,Amount,Currency\n2024-03-01,A,-1.1,EUR\n2024-03-01,A,-1.1,EUR\n2024-03-02,B,8,JPY"}), &statements).unwrap();
        for paths in [json!([]), json!(["a.csv", "b.csv"]), json!(["..\\a.csv"])] {
            assert!(
                import
                    .handle(&json!({"op":"read_statement","paths":paths}), &statements)
                    .is_err()
            );
        }
        let review = import
            .handle(
                &json!({"op":"preview_statement","ticket":sheet["ticket"],
            "date":0,"merchant":1,"amount":2,"currency":3,"order":0,"sign":0}),
                &statements,
            )
            .unwrap();
        assert_eq!(
            review["totals"],
            json!([
                "EUR -1.10 debits  ·  EUR 0.00 credits",
                "JPY 0 debits  ·  JPY 8 credits"
            ])
        );
        assert_eq!(review["repeated"], 1);
        assert!(statements.rows.is_empty());
    }

    #[test]
    fn all_currencies_are_reviewable_and_saved_only_after_confirmation() -> Result<()> {
        let mut import = Import::default();
        let mut statements = Statements::default();
        let mut text = "Date;Merchant;Amount;Currency\n".to_owned();
        for ch in 'A'..='M' {
            text.push_str(&format!("2024-04-10;Shop;-1;ZZ{ch}\n"));
        }
        let sheet = import.handle(&json!({"op":"read_statement","text":text}), &statements)?;
        assert_eq!(sheet["delimiter"], "semicolon");
        let review = import.handle(
            &json!({"op":"preview_statement","ticket":sheet["ticket"],
            "date":0,"merchant":1,"amount":2,"currency":3,"order":0,"sign":0}),
            &statements,
        )?;
        assert_eq!(review["totals"].as_array().unwrap().len(), 13);
        assert_eq!(review["rows"][0]["kind"], "Debit");
        assert!(
            import
                .handle(
                    &json!({"op":"clear_import","ticket":sheet["ticket"]}),
                    &statements
                )
                .is_err()
        );
        let mut commit = json!({"ticket":review["ticket"]});
        assert!(import.apply(&commit, &mut statements).is_err());
        assert!(statements.rows.is_empty());
        commit["confirmed"] = json!(true);
        import.apply(&commit, &mut statements)?;
        assert_eq!(statements.rows.len(), 13);
        Ok(())
    }
}
