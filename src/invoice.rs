//! Conservative invoice routing. Never guess a party or amount from an unlabelled table.
use crate::{
    extraction::{extract, normalize_date},
    model::*,
    ocr,
};
use anyhow::Result;
use std::path::Path;

fn folded(s: &str) -> String {
    s.replace('İ', "i").to_lowercase().replace('ı', "i")
}
fn after<'a>(line: &'a str, labels: &[&str]) -> Option<&'a str> {
    labels.iter().find_map(|label| {
        line.split_once(label)
            .map(|(_, s)| s.trim_start_matches([' ', ':']))
    })
}
fn amount(s: &str) -> Option<String> {
    let n = s
        .trim_start_matches(['₺', ' '])
        .split_whitespace()
        .next()?
        .trim_end_matches('₺');
    let value = decimal(n).ok()?;
    (value.scale() <= 2).then(|| value.to_string())
}
pub(crate) fn parse(text: &str, d: &mut Document) -> bool {
    let lines: Vec<_> = text
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let normalized: Vec<_> = lines.iter().map(|s| folded(s)).collect();
    if !normalized
        .iter()
        .any(|s| s.contains("fatura") || s.contains("invoice"))
    {
        return false;
    }
    let mut ids = std::collections::BTreeSet::new();
    let mut totals = std::collections::BTreeSet::new();
    let mut dates = std::collections::BTreeSet::new();
    let mut buyer = false;
    let mut base = None;
    for (i, s) in normalized.iter().enumerate() {
        if s.starts_with("sayin") || s.starts_with("alici") {
            buyer = true;
        }
        if let Some(n) = after(
            s,
            &["fatura numarasi", "fatura no", "belge no", "invoice number"],
        )
        .and_then(|v| v.split_whitespace().next())
            && n.chars().any(|c| c.is_ascii_digit())
            && n.len() <= 64
        {
            let original = lines[i]
                .split_whitespace()
                .find(|w| folded(w).trim_start_matches(':') == n);
            ids.insert(original.unwrap_or(n).trim_start_matches(':').to_string());
        }
        if let Some(date) = after(
            s,
            &[
                "düzenleme tarihi",
                "fatura tarihi",
                "düzenleme",
                "invoice date",
            ],
        )
        .and_then(|v| v.split_whitespace().next())
        {
            let date = normalize_date(date);
            if chrono::NaiveDate::parse_from_str(&date, "%Y-%m-%d").is_ok() {
                dates.insert(date);
            }
        }
        if let Some(v) = after(
            s,
            &[
                "ödenecek tutar",
                "genel toplam",
                "vergiler dahil toplam tutar",
                "grand total",
            ],
        ) {
            let direct = amount(v);
            let below = || {
                normalized
                    .iter()
                    .skip(i + 1)
                    .take(2)
                    .find(|l| l.ends_with(" tl") && l.split_whitespace().count() == 2)
                    .and_then(|l| amount(l))
            };
            if let Some(n) = direct.or_else(|| if v.is_empty() { below() } else { None }) {
                totals.insert(n);
                for (unit, currency) in [
                    ("tl", "TRY"),
                    ("try", "TRY"),
                    ("eur", "EUR"),
                    ("usd", "USD"),
                ] {
                    if v.ends_with(unit) || (v.is_empty() && unit == "tl") {
                        d.set("currency", Some(currency.into()));
                    }
                }
            }
        }
        if let Some(v) =
            after(s, &["vkn/tckn", "vkn", "tckn"]).and_then(|v| v.split_whitespace().next())
            && valid_tax_id(v)
        {
            let key = if buyer {
                "buyer_tax_id"
            } else {
                "seller_tax_id"
            };
            if d.value(key).is_empty() {
                d.set(key, Some(v.into()));
            }
        }
        if let Some(n) = after(s, &["mal hizmet toplami", "mal hizmet toplam tutari"]) {
            base = amount(n);
        }
        if let Some(v) = after(s, &["hesaplanan kdv %", "hesaplanan kdv (%"])
            && let Some((rate, n)) = v.split_once(' ')
            && let Ok(rate) = rate.trim_end_matches(')').parse::<u8>()
            && rate <= 100
            && let Some(n) = amount(n)
        {
            d.taxes.push(TaxRow {
                tax_type: Field::new(Some("VAT".into())),
                rate: Field::new(Some(rate.to_string())),
                amount: Field::new(Some(n)),
                base: Field::new(None),
            });
        }
    }
    if d.taxes.len() == 1
        && let Some(b) = base
        && let (Ok(x), Ok(y), Some(t)) = (
            decimal(&b),
            decimal(d.taxes[0].amount.text()),
            totals.first(),
        )
        && x.checked_add(y) == decimal(t).ok()
        && x.checked_add(y).is_some()
    {
        d.taxes[0].base = Field::new(Some(b));
    }
    for (key, values) in [
        ("gross_total", totals),
        ("date", dates),
        ("document_number", ids),
    ] {
        if !values.is_empty() {
            d.set(
                key,
                if values.len() == 1 {
                    values.into_iter().next()
                } else {
                    None
                },
            );
        }
    }
    !d.value("document_number").is_empty()
        || (!d.value("date").is_empty() && !d.value("gross_total").is_empty())
}

/// Local-only dispatch shared by Desktop and CLI. XML must pass the UBL root check.
pub fn local(
    file: &Path,
    p: &Profile,
    t: &Template,
    kind: DocumentKind,
    detect: bool,
    expected: Option<&str>,
) -> Result<Document> {
    let ext = file
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    let explicit = kind == DocumentKind::EArchive && !detect;
    let invoice = Template::builtin(DocumentKind::EArchive);
    let target = if explicit { t } else { &invoice };
    if ext == "xml" || (ext == "pdf" && (explicit || detect)) {
        let d = extract(
            file,
            p,
            target,
            DocumentKind::EArchive,
            &Default::default(),
            false,
            false,
        )?;
        anyhow::ensure!(
            expected.is_none_or(|h| h == d.source_sha256),
            "Source unavailable or changed"
        );
        if ext == "xml"
            || d.extraction_method == "invoice_pdf"
            || (explicit && !d.value("document_number").is_empty())
        {
            return Ok(d);
        }
        if ext == "pdf" && (explicit || detect) {
            let page = ocr::read_page(file, 1, Some(&d.source_sha256))?;
            if page.method != "pdf_text" && page.review.image_warning.is_none() {
                let mut scan = d.clone();
                if parse(&page.text, &mut scan) {
                    scan.extraction_method = "invoice_ocr".into();
                    scan.ocr = Some(page.review);
                    scan.direction(p);
                    return Ok(scan);
                }
            }
            if explicit {
                return Ok(d);
            }
        }
    }
    if explicit && ocr::supported(file) {
        let page = ocr::read_page(file, 1, expected)?;
        let mut d = Document::blank(p, t, kind);
        if page.review.image_warning.is_none() {
            parse(&page.text, &mut d);
        }
        d.source_sha256 = page.source_sha256;
        d.ocr = Some(page.review);
        d.extraction_method = "invoice_ocr".into();
        d.direction(p);
        return Ok(d);
    }
    if detect {
        ocr::draft_detected(file, p, t, expected)
    } else if ocr::supported(file) {
        ocr::draft(file, p, t, kind, expected)
    } else {
        extract(file, p, t, kind, &Default::default(), false, false)
    }
}

#[test]
fn labelled_invoice_ignores_due_date_and_ambiguous_totals() {
    let p = Profile::new("Test".into(), "1234567890".into()).unwrap();
    let kind = DocumentKind::EArchive;
    let mut d = Document::blank(&p, &Template::builtin(kind), kind);
    assert!(parse(
        "e-Fatura\nFatura No: ABC20260001\nFatura Tarihi: 01.12.2026\nSon ödeme tarihi: 30.12.2026\nGenel Toplam: 1.250,50 TL",
        &mut d
    ));
    assert_eq!(d.value("gross_total"), "1250.50");
    assert_eq!(d.value("date"), "2026-12-01");
    parse("Fatura\nGenel toplam 120 TL\nGenel toplam 250 TL", &mut d);
    assert_eq!(d.value("gross_total"), "");
}
