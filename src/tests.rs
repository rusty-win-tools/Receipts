use crate::{
    register::{Book, DebitState, Details, Kind, Refund, Snapshot, Window},
    statement::{Mapping, Sheet},
};
use chrono::NaiveDate as Date;

fn day(value: &str) -> Date {
    value.parse().unwrap()
}

fn data() -> Details {
    Details {
        vendor: "Fixture Market".into(),
        purchased: day("2024-02-29"),
        currency: "USD".into(),
        total: 1250,
        note: String::new(),
        reference: None,
        return_by: Some(day("2024-03-15")),
        returned: false,
        warranty: Some(day("2025-02-28")),
        refund: Some(Refund {
            expected: 501,
            due: day("2024-03-20"),
        }),
    }
}

fn fixture(rows: &str) -> Book {
    let csv = format!("Date,Description,Amount,Currency\n{rows}");
    let sheet = Sheet::parse(csv.as_bytes(), String::new()).unwrap();
    let mut book = Book::default();
    let preview = book
        .statements
        .preview(&sheet, &Mapping::guess(&sheet))
        .unwrap();
    book.statements.import(&preview).unwrap();
    book.store(None, data()).unwrap();
    book
}

#[test]
fn vendor_rank_ambiguity_and_manual_options_never_auto_link() {
    let book = fixture(
        "2024-02-29,Other,-12.50,USD\n\
         2024-03-03,FIXTURE-MARKET,-12.50,USD\n\
         2024-03-07,Card Fixture Market 2,-12.50,USD\n\
         2024-03-08,Fixture Market,-12.50,USD\n\
         2024-02-29,Fixture Market,-12.51,USD\n\
         2024-02-29,Fixture Market,-12.50,EUR\n\
         2024-02-29,Fixture Market,12.50,USD",
    );
    let view = Snapshot::build(book).unwrap();
    let ranking = view.review(1, Kind::Purchase).unwrap();
    assert_eq!(ranking.suggested, 3);
    let ids: Vec<_> = ranking.choices.iter().map(|c| c.row(&view).id).collect();
    assert_eq!(ids, [2, 3, 1, 4, 5]);
    assert_eq!(view.summaries[&1].debit_state, DebitState::Ambiguous);
    assert!(view.book.receipts[&1].debit.is_none());
    assert!(view.owners.is_empty());
}

#[test]
fn competing_receipts_share_a_suggestion_but_not_a_confirmation() {
    let mut book = fixture("2024-03-01,Fixture Market,-12.50,USD");
    assert_eq!(book.duplicate(None, &data()), Some(1));
    let second = book.store(None, data()).unwrap();
    let view = Snapshot::build(book.clone()).unwrap();
    assert!(
        view.summaries
            .values()
            .all(|s| s.debit_state == DebitState::Ambiguous)
    );
    book.link(1, 1, Kind::Purchase).unwrap();
    assert!(book.link(second, 1, Kind::Purchase).is_err());
    assert!(book.remove_batch(1).is_err());
    let view = Snapshot::build(book.clone()).unwrap();
    assert!(
        view.review(second, Kind::Purchase)
            .unwrap()
            .choices
            .is_empty()
    );
    book.unlink(1, 1).unwrap();
    book.link(second, 1, Kind::Purchase).unwrap();
    let encoded = serde_json::to_vec(&book).unwrap();
    let view = Snapshot::build(serde_json::from_slice(&encoded).unwrap()).unwrap();
    assert_eq!(view.owners[&1], second);
    book.receipts.get_mut(&1).unwrap().debit = Some(1);
    assert!(Snapshot::build(book).is_err());
}

#[test]
fn manual_correction_allows_mismatched_debit_but_never_currency_or_sign() {
    let mut book = fixture(
        "2024-03-10,Example,-12.51,USD\n\
         2024-03-01,Example,-12.50,EUR\n\
         2024-03-01,Example,12.50,USD",
    );
    assert!(book.link(1, 2, Kind::Purchase).is_err());
    assert!(book.link(1, 3, Kind::Purchase).is_err());
    book.link(1, 1, Kind::Purchase).unwrap();
    let view = Snapshot::build(book.clone()).unwrap();
    assert_eq!(view.summaries[&1].debit_state, DebitState::AmountDiffers);
    assert_eq!(view.book.receipts[&1].data.total, 1250);
    let mut corrected = data();
    corrected.currency = "EUR".into();
    assert!(book.store(Some(1), corrected.clone()).is_err());
    corrected.currency = "USD".into();
    corrected.total = 1251;
    book.store(Some(1), corrected).unwrap();
    assert_eq!(
        Snapshot::build(book.clone()).unwrap().summaries[&1].debit_state,
        DebitState::Confirmed
    );
    book.unlink(1, 1).unwrap();
    book.remove_batch(1).unwrap();
    assert!(book.statements.rows.is_empty());
    assert!(book.receipts.contains_key(&1));
}

#[test]
fn partial_credits_reconcile_exactly_and_undo_reopens_refund() {
    let mut book = fixture(
        "2024-03-15,Fixture Market,2.00,USD\n\
         2024-03-16,Fixture Market,3.01,USD\n\
         2024-03-17,Fixture Market,3.02,USD\n\
         2024-02-28,Fixture Market,1.00,USD\n\
         2024-03-05,Fixture Market,5.01,EUR\n\
         2024-03-05,Fixture Market,-5.01,USD",
    );
    for bad in [4, 5, 6] {
        assert!(book.link(1, bad, Kind::Refund).is_err());
    }
    book.link(1, 1, Kind::Refund).unwrap();
    assert!(book.link(1, 1, Kind::Refund).is_err());
    assert!(book.link(1, 3, Kind::Refund).is_err());
    let view = Snapshot::build(book.clone()).unwrap();
    let ranking = view.review(1, Kind::Refund).unwrap();
    assert_eq!(ranking.suggested, 1);
    assert_eq!(ranking.choices[0].row(&view).id, 2);
    assert_eq!(view.summaries[&1].pending, 301);
    let mut invalid = data();
    invalid.refund = None;
    assert!(book.store(Some(1), invalid).is_err());
    book.link(1, 2, Kind::Refund).unwrap();
    let view = Snapshot::build(book.clone()).unwrap();
    assert_eq!(view.summaries[&1].pending, 0);
    assert_eq!(view.summaries[&1].received, 501);
    assert!(view.review(1, Kind::Refund).unwrap().choices.is_empty());
    let due = view
        .deadlines
        .iter()
        .find(|e| e.kind == Window::Refund)
        .unwrap();
    assert_eq!(due.status(day("2024-03-21")), "Received");
    book.unlink(1, 1).unwrap();
    let view = Snapshot::build(book).unwrap();
    assert_eq!(view.summaries[&1].pending, 200);
    let due = view
        .deadlines
        .iter()
        .find(|e| e.kind == Window::Refund)
        .unwrap();
    assert!(due.active(day("2024-03-22")));
    assert_eq!(due.status(day("2024-03-22")), "Overdue by 2d");
}

#[test]
fn deadlines_distinguish_expiry_today_and_active_overdue_balances() {
    let mut book = Book::default();
    let id = book.store(None, data()).unwrap();
    let view = Snapshot::build(book.clone()).unwrap();
    let [returns, refund, warranty] = view.deadlines.as_slice() else {
        panic!("expected three deadlines")
    };
    assert!(returns.active(day("2024-03-15")));
    assert_eq!(returns.status(day("2024-03-15")), "Ends today");
    assert!(!returns.active(day("2024-03-16")));
    assert_eq!(refund.status(day("2024-03-20")), "Due today");
    assert_eq!(warranty.status(day("2025-03-01")), "Expired 1d ago");
    let mut edited = data();
    edited.returned = true;
    book.store(Some(id), edited).unwrap();
    let view = Snapshot::build(book).unwrap();
    assert!(!view.deadlines[0].active(day("2024-03-01")));
    assert_eq!(view.deadlines[0].status(day("2024-03-01")), "Returned");
}

#[test]
fn export_contains_balance_but_not_private_file_path() {
    let mut book = fixture("2024-03-11,Fixture Market,1.01,USD");
    let mut edited = data();
    edited.reference = Some(std::env::current_dir().unwrap().join("fixture.pdf"));
    edited.note = "=example, \"quoted\"".into();
    book.store(Some(1), edited).unwrap();
    book.link(1, 1, Kind::Refund).unwrap();
    let view = Snapshot::build(book).unwrap();
    let mut csv = csv::Writer::from_writer(Vec::new());
    view.write_register(&mut csv, day("2024-03-21")).unwrap();
    let bytes = csv.into_inner().unwrap();
    let row = csv::Reader::from_reader(bytes.as_slice())
        .records()
        .next()
        .unwrap()
        .unwrap();
    assert!(!row.iter().any(|v| v.contains("fixture.pdf")));
    assert_eq!(&row[5], "'=example, \"quoted\"");
    assert_eq!(&row[18], "Overdue by 1d");
    assert_eq!(&row[20], "4.00");
}

#[test]
#[ignore = "Requires Windows PDF support and a Latin-script OCR profile language"]
fn windows_ocr_reads_a_synthetic_pdf() -> anyhow::Result<()> {
    use std::{fmt::Write, fs, path::PathBuf};
    struct Fixture(PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let dir = PathBuf::from(format!(".ocr-fixture-{}", std::process::id()));
    fs::create_dir(&dir)?;
    let fixture = Fixture(dir);
    let text = "BT /F1 44 Tf 50 670 Td (SAMPLE TOTAL 42) Tj ET\n";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>".into(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
        format!("<< /Length {} >>\nstream\n{text}endstream", text.len()),
    ];
    let mut pdf = "%PDF-1.4\n".to_string();
    let mut xref = "xref\n0 6\n0000000000 65535 f \n".to_string();
    for (index, obj) in objects.iter().enumerate() {
        writeln!(xref, "{:010} 00000 n ", pdf.len())?;
        writeln!(pdf, "{} 0 obj\n{obj}\nendobj", index + 1)?;
    }
    let offset = pdf.len();
    writeln!(
        pdf,
        "{xref}trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{offset}\n%%EOF"
    )?;
    let path = fixture.0.join("synthetic.pdf");
    fs::write(&path, pdf)?;
    let recognized = crate::ocr::recognize(&std::env::current_dir()?.join(path))?;
    assert!(recognized.to_ascii_uppercase().contains("TOTAL"));
    Ok(())
}
