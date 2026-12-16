use fatrocu_core::{
    model::*,
    reconciliation::{Status::*, *},
};
const HEADER: &str =
    "Mükellef VKN;Tarih;Belge Türü;Satıcı VKN;Belge No;Toplam;Para Birimi;Cihaz Sicili\n";
fn profile() -> Profile {
    Profile::new("Demo".into(), "1234567890".into()).unwrap()
}
fn doc(p: &Profile, device: &str, number: &str, day: &str) -> Document {
    let k = if device.is_empty() {
        DocumentKind::Receipt
    } else {
        DocumentKind::ZReport
    };
    let mut d = Document::blank(p, &Template::builtin(k), k);
    d.device_serial = device.into();
    for (field, v) in [
        ("date", day),
        ("seller_tax_id", "2222222222"),
        ("document_number", number),
        ("currency", "TRY"),
        ("gross_total", "1250.00"),
    ] {
        d.set(field, Some(v.into()));
    }
    d
}
fn record(number: &str) -> String {
    format!("1234567890;03.12.2026;Fiş;2222222222;{number};1.250,00;TRY;\n")
}
#[test]
fn exact_decimal_missing_both_ways_ambiguous_and_replay() {
    let p = profile();
    let csv = format!(
        "\u{feff}{HEADER}{}{}{}{}{}{}",
        record("001"),
        record("2").replace("250,00", "250,01"),
        record("3"),
        record("3"),
        record("4"),
        record("5").replace("TRY", "EUR")
    );
    let l = Ledger::parse(csv.as_bytes(), &p).unwrap();
    let docs = ["001", "2", "3", "5", "6"].map(|n| doc(&p, "", n, "2026-12-03"));
    let result = compare(&p, "2026-12", &docs, Some(&l)).unwrap();
    assert_eq!(
        result.iter().map(|g| g.status).collect::<Vec<_>>(),
        [
            Matched,
            AmountMismatch,
            Ambiguous,
            MissingDocument,
            CurrencyMismatch,
            MissingRecord
        ]
    );
    assert_eq!(result[2].records.len(), 2);
    let msg = draft_message(&p, "2026-12", &result, true).unwrap();
    assert!(
        msg.contains("4 numaralı") && !msg.contains("3 numaralı") && !msg.contains("2222222222")
    );
    assert!(compare(&profile(), "2026-12", &docs, Some(&l)).is_err());
    assert!(compare(&p, "2026-11", &docs, Some(&l)).is_err());
    assert_eq!(
        serde_json::to_value(&result).unwrap(),
        serde_json::to_value(compare(&p, "2026-12", &docs, Some(&l)).unwrap()).unwrap()
    );
}
#[test]
fn z_gaps_never_bridge_devices_months_or_profiles() {
    let p = profile();
    let docs = [
        doc(&p, "A", "2", "2026-11-30"),
        doc(&p, "A", "8", "2026-12-01"),
        doc(&p, "B", "8", "2026-12-01"),
        doc(&p, "B", "9", "2026-12-02"),
        doc(&profile(), "A", "9", "2026-12-02"),
        doc(&p, "A", "11", "2026-12-03"),
        doc(&p, "A", "1", "2026-12-04"),
        doc(&p, "B", "30", "2027-01-01"),
    ];
    let result = compare(&p, "2026-12", &docs, None).unwrap();
    assert_eq!(result.len(), 2);
    assert_eq!(result[0].status, Gap);
    assert_eq!(result[0].detail, "A · 9–10");
    assert_eq!(result[1].status, Reset);
    assert!(
        draft_message(&p, "2026-12", &result, false)
            .unwrap()
            .contains("9–10")
    );
    assert!(check_period(&p, &docs, Some("2026-12")).is_empty());
}
#[test]
fn malformed_export_or_wrong_taxpayer_rejected() {
    let p = profile();
    let input = format!("{HEADER}{}", record("01"));
    for bad in [
        input.replace("1234567890", "0987654321"),
        input.replace("1.250,00", "1.2,00"),
        input.replace("1.250,00", "1.234"),
        input.replace("Tarih", "Tarih;date"),
        input.replace("Fiş", "Z raporu"),
        input.replace("03.12", "31.11"),
    ] {
        assert!(Ledger::parse(bad.as_bytes(), &p).is_err(), "{bad}");
    }
}
#[test]
fn source_hash_disagreement_requires_review() {
    let p = profile();
    let mut d = doc(&p, "", "A1", "2026-12-03");
    d.source_sha256 = "a".repeat(64);
    let csv = format!(
        "taxpayer_id,date,document_type,seller_tax_id,document_number,gross_total,currency,source_sha256\n1234567890,2026-12-03,receipt,2222222222,A2,1250.00,TRY,{}",
        d.source_sha256
    );
    let l = Ledger::parse(csv.as_bytes(), &p).unwrap();
    assert_eq!(
        compare(&p, "2026-12", &[d], Some(&l)).unwrap()[0].status,
        IdentityConflict
    );
}

#[test]
fn benchmark_ten_thousand() {
    let p = profile();
    let mut text = HEADER.to_owned();
    let mut docs = vec![];
    for i in 0..10000 {
        let n = i.to_string();
        text.push_str(&record(&n));
        docs.push(doc(&p, "", &n, "2026-12-03"));
    }
    let start = std::time::Instant::now();
    let l = Ledger::parse(text.as_bytes(), &p).unwrap();
    let rows = compare(&p, "2026-12", &docs, Some(&l)).unwrap();
    assert_eq!(rows.len(), 10000);
    assert!(rows.iter().all(|g| g.status == Matched));
    eprintln!("10k parse + match {:?}", start.elapsed());
}

#[test]
fn padded_z_matches_only_its_device_and_requires_valid_month() {
    let p = profile();
    let docs = [
        doc(&p, "A", "12", "2026-12-03"),
        doc(&p, "B", "12", "2026-12-03"),
    ];
    let input = format!("{HEADER}1234567890;03.12.2026;Z raporu;2222222222;0012;1.250,00;TRY;A\n");
    let ledger = Ledger::parse(input.as_bytes(), &p).unwrap();
    let result = compare(&p, "2026-12", &docs, Some(&ledger)).unwrap();
    assert_eq!(result[0].status, Matched);
    assert_eq!(result[1].status, MissingRecord);
    assert!(compare(&p, "2026-13", &docs, None).is_err());
}
