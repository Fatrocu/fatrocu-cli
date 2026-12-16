//! The input represents one ledger row per document, never one row per tax rate.
use crate::model::{Document, DocumentKind, Profile, decimal, valid_tax_id};
use anyhow::{Context, Result, bail, ensure};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::Serialize;
use std::{collections::BTreeMap, io::Read, path::Path};

pub fn valid_serial(v: &str) -> bool {
    (1..=48).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn date(v: &str) -> Result<NaiveDate> {
    NaiveDate::parse_from_str(v, "%Y-%m-%d")
        .or_else(|_| NaiveDate::parse_from_str(v, "%d.%m.%Y"))
        .context("Invalid date")
}

pub fn current_month() -> String {
    chrono::Local::now().format("%Y-%m").to_string()
}

fn amount(v: &str) -> Result<Decimal> {
    let digits = v.trim_start_matches('-');
    let (whole, fraction) = if let Some(pair) = digits.split_once(',') {
        pair
    } else {
        digits.split_once('.').unwrap_or((digits, "0"))
    };
    let mut parts = whole.split('.');
    let first = parts.next().unwrap_or_default();
    let numeric = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    ensure!(
        numeric(first)
            && (!whole.contains('.') || first.len() <= 3)
            && parts.all(|p| p.len() == 3 && numeric(p))
            && numeric(fraction)
            && fraction.len() <= 2,
        "Invalid money"
    );
    decimal(v)
}

#[derive(Debug)]
pub struct Ledger {
    taxpayer: String,
    pub columns: Vec<String>,
    pub rows: Vec<Entry>,
    profile_id: String,
}

#[derive(Debug, Serialize)]
pub struct Entry {
    pub line: u64,
    pub date: NaiveDate,
    pub kind: DocumentKind,
    pub seller: String,
    pub number: String,
    pub gross: Decimal,
    pub currency: String,
    pub device: String,
    pub sha256: String,
}

impl Ledger {
    pub fn read(path: &Path, profile: &Profile) -> Result<Self> {
        crate::storage::outside_repository(path)?;
        let mut bytes = Vec::new();
        let limit = 8 * 1024 * 1024;
        std::fs::File::open(path)?
            .take(limit + 1)
            .read_to_end(&mut bytes)?;
        ensure!(bytes.len() <= limit as usize, "CSV exceeds 8 MiB");
        Self::parse(&bytes, profile)
    }
    pub fn parse(bytes: &[u8], profile: &Profile) -> Result<Self> {
        let delimiter = if bytes
            .split(|b| *b == b'\n')
            .next()
            .unwrap_or_default()
            .contains(&b';')
        {
            b';'
        } else {
            b','
        };
        let mut csv = csv::ReaderBuilder::new()
            .delimiter(delimiter)
            .trim(csv::Trim::All)
            .from_reader(bytes);
        let headers = csv.headers()?.clone();
        let mut columns = vec![];
        let mut positions = vec![];
        for (en, tr) in [
            ("taxpayer_id", "Mükellef VKN"),
            ("date", "Tarih"),
            ("document_type", "Belge Türü"),
            ("seller_tax_id", "Satıcı VKN"),
            ("document_number", "Belge No"),
            ("gross_total", "Toplam"),
            ("currency", "Para Birimi"),
            ("device_serial", "Cihaz Sicili"),
            ("source_sha256", "SHA256"),
        ] {
            let mut found = headers
                .iter()
                .enumerate()
                .filter(|(_, h)| h.eq_ignore_ascii_case(en) || *h == tr);
            if let Some((i, h)) = found.next() {
                ensure!(found.next().is_none(), "Duplicate column: {en}");
                columns.push(format!("{h} → {en}"));
                positions.push(Some(i));
            } else {
                ensure!(
                    matches!(en, "device_serial" | "source_sha256"),
                    "Missing column: {en}"
                );
                positions.push(None);
            }
        }
        let mut rows = vec![];
        for row in csv.records() {
            let r = row?;
            let line = r.position().unwrap().line();
            let get = |i: usize| positions[i].and_then(|idx| r.get(idx)).unwrap_or_default();
            ensure!(get(0) == profile.tax_id, "CSV {line}: taxpayer mismatch");
            let kind = match get(2) {
                "receipt" | "Fiş" => DocumentKind::Receipt,
                "utts" | "UTTS" => DocumentKind::Utts,
                "e_archive" | "e-Arşiv" => DocumentKind::EArchive,
                "z_report" | "Z raporu" => DocumentKind::ZReport,
                _ => bail!("CSV {line}: unknown document type"),
            };
            ensure!(
                valid_tax_id(get(3))
                    && !get(4).is_empty()
                    && get(4).len() <= 64
                    && get(4)
                        .chars()
                        .all(|c| c.is_alphanumeric() || "-._/".contains(c)),
                "CSV {line}: invalid seller or number"
            );
            ensure!(
                get(6).len() == 3 && get(6).bytes().all(|b| b.is_ascii_alphabetic()),
                "CSV {line}: invalid currency"
            );
            if kind == DocumentKind::ZReport {
                ensure!(
                    valid_serial(get(7)) && get(4).parse::<u32>().is_ok(),
                    "CSV {line}: invalid device or Z number"
                );
            }
            ensure!(
                get(8).is_empty()
                    || (get(8).len() == 64 && get(8).bytes().all(|b| b.is_ascii_hexdigit())),
                "CSV {line}: invalid SHA256"
            );
            rows.push(Entry {
                line,
                date: date(get(1)).with_context(|| format!("CSV {line}"))?,
                kind,
                seller: get(3).into(),
                number: get(4).into(),
                gross: amount(get(5)).with_context(|| format!("CSV {line}"))?,
                currency: get(6).to_ascii_uppercase(),
                device: get(7).into(),
                sha256: get(8).to_ascii_lowercase(),
            });
        }
        ensure!(!rows.is_empty(), "CSV is empty");
        Ok(Self {
            taxpayer: profile.tax_id.clone(),
            profile_id: profile.id.clone(),
            columns,
            rows,
        })
    }
}

#[derive(Serialize, Debug, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Matched,
    MissingDocument,
    MissingRecord,
    AmountMismatch,
    CurrencyMismatch,
    Ambiguous,
    Incomplete,
    WrongTaxpayer,
    IdentityConflict,
    Gap,
    Reset,
}

#[derive(Serialize, Debug)]
pub struct Comparison<'a> {
    pub status: Status,
    pub documents: Vec<&'a Document>,
    pub records: Vec<&'a Entry>,
    pub detail: String,
}
type Key<'a> = (u8, &'a str, NaiveDate, &'a str, &'a str);
fn key<'a>(
    kind: DocumentKind,
    seller: &'a str,
    date: NaiveDate,
    number: &'a str,
    device: &'a str,
) -> Key<'a> {
    (
        kind as u8,
        seller,
        date,
        if kind == DocumentKind::ZReport {
            number.trim_start_matches('0')
        } else {
            number
        },
        if kind == DocumentKind::ZReport {
            device
        } else {
            ""
        },
    )
}

pub(crate) fn validate_scope(
    profile: &Profile,
    month: &str,
    ledger: Option<&Ledger>,
) -> Result<NaiveDate> {
    ensure!(
        month.len() == 7
            && month.as_bytes()[4] == b'-'
            && month
                .bytes()
                .enumerate()
                .all(|(i, c)| i == 4 || c.is_ascii_digit())
            && date(&format!("{month}-01")).is_ok(),
        "Use YYYY-MM"
    );
    ensure!(
        ledger.is_none_or(|l| l.taxpayer == profile.tax_id && l.profile_id == profile.id),
        "Wrong ledger profile"
    );
    date(&format!("{month}-01"))
}

pub fn compare<'a>(
    profile: &Profile,
    month: &str,
    docs: &'a [Document],
    ledger: Option<&'a Ledger>,
) -> Result<Vec<Comparison<'a>>> {
    use Status::*;
    let first = validate_scope(profile, month, ledger)?;
    let inside = |d: NaiveDate| {
        use chrono::Datelike;
        d.year() == first.year() && d.month() == first.month()
    };
    let mut results = vec![];
    let mut groups = BTreeMap::<Key, Comparison>::new();
    let mut devices = BTreeMap::<&str, Vec<(NaiveDate, u32, &Document)>>::new();
    let mut hashes = BTreeMap::new();
    for d in docs.iter().filter(|d| d.profile_id == profile.id) {
        let single = |status| Comparison {
            status,
            documents: vec![d],
            records: vec![],
            detail: String::new(),
        };
        let Ok(day) = date(d.value("date")) else {
            continue;
        };
        if !inside(day) {
            continue;
        }
        let seller = d.value("seller_tax_id");
        let buyer = d.value("buyer_tax_id");
        let number = d.value("document_number");
        if d.kind == DocumentKind::EArchive && seller != profile.tax_id && buyer != profile.tax_id {
            results.push(single(if valid_tax_id(seller) && valid_tax_id(buyer) {
                WrongTaxpayer
            } else {
                Incomplete
            }));
            continue;
        }
        if d.kind == DocumentKind::ZReport {
            let Ok(n) = number.parse::<u32>() else {
                results.push(single(Incomplete));
                continue;
            };
            if !valid_serial(&d.device_serial) {
                results.push(single(Incomplete));
                continue;
            }
            devices
                .entry(&d.device_serial)
                .or_default()
                .push((day, n, d));
        }
        if !valid_tax_id(seller) || number.is_empty() {
            results.push(single(Incomplete));
            continue;
        }
        if ledger.is_none() {
            continue;
        }
        let k = key(d.kind, seller, day, number, &d.device_serial);
        if !d.source_sha256.is_empty() {
            hashes.insert(d.source_sha256.as_str(), k);
        }
        groups
            .entry(k)
            .or_insert_with(|| Comparison {
                status: MissingRecord,
                documents: vec![],
                records: vec![],
                detail: String::new(),
            })
            .documents
            .push(d);
    }
    if let Some(ledger) = ledger {
        ensure!(
            ledger.rows.iter().any(|r| inside(r.date)),
            "No ledger rows for this month"
        );
        for r in ledger.rows.iter().filter(|r| inside(r.date)) {
            let k = key(r.kind, &r.seller, r.date, &r.number, &r.device);
            let target = hashes.get(r.sha256.as_str()).copied().unwrap_or(k);
            let group = groups.entry(target).or_insert_with(|| Comparison {
                status: MissingDocument,
                documents: vec![],
                records: vec![],
                detail: String::new(),
            });
            if target != k {
                group.status = IdentityConflict;
            }
            group.records.push(r);
        }
        for mut g in groups.into_values() {
            g.status = match (g.documents.as_slice(), g.records.as_slice()) {
                ([d], [r]) => {
                    if g.status == IdentityConflict
                        || (!r.sha256.is_empty()
                            && !d.source_sha256.is_empty()
                            && r.sha256 != d.source_sha256)
                    {
                        IdentityConflict
                    } else if d.value("currency").is_empty() {
                        Incomplete
                    } else if !d.value("currency").eq_ignore_ascii_case(&r.currency) {
                        CurrencyMismatch
                    } else {
                        match amount(d.value("gross_total")) {
                            Err(_) => Incomplete,
                            Ok(v) if v == r.gross => Matched,
                            _ => AmountMismatch,
                        }
                    }
                }
                ([], [_]) => MissingDocument,
                ([_], []) => MissingRecord,
                _ => Ambiguous,
            };
            results.push(g);
        }
    }
    for (device, mut readings) in devices {
        readings.sort_by_key(|(day, n, _)| (*day, *n));
        for pair in readings.windows(2) {
            let (_, a, left) = pair[0];
            let (_, b, right) = pair[1];
            if b == a.saturating_add(1) || (a == b && left.value("date") == right.value("date")) {
                continue;
            }
            let (status, detail) = if b <= a {
                (Reset, format!("{device} · {a} → {b}"))
            } else {
                (Gap, format!("{device} · {}–{}", a + 1, b - 1))
            };
            results.push(Comparison {
                status,
                documents: vec![left, right],
                records: vec![],
                detail,
            });
        }
    }
    Ok(results)
}

/// Draft only. Exclude monetary values, third-party identifiers and unresolved matches.
pub fn draft_message(
    profile: &Profile,
    month: &str,
    rows: &[Comparison<'_>],
    turkish: bool,
) -> Option<String> {
    draft_with_notes(profile, month, rows, turkish, vec![])
}

pub(crate) fn draft_with_notes(
    profile: &Profile,
    month: &str,
    rows: &[Comparison<'_>],
    turkish: bool,
    mut lines: Vec<String>,
) -> Option<String> {
    for g in rows {
        match g.status {
            Status::MissingDocument => {
                let r = g.records.first()?;
                lines.push(if turkish {
                    format!(
                        "• {} tarihli {} numaralı belgenin kopyası",
                        r.date, r.number
                    )
                } else {
                    format!("• Copy of document {} dated {}", r.number, r.date)
                });
            }
            Status::Gap => lines.push(if turkish {
                format!(
                    "• Olası Z raporu sıra boşluğu (cihaz ve numara): {}",
                    g.detail
                )
            } else {
                format!("• Possible Z report gap (device and number): {}", g.detail)
            }),
            _ => {}
        }
    }
    if lines.is_empty() {
        return None;
    }
    Some(if turkish {
        format!(
            "Merhaba {},\n{} dönemi için aşağıdaki kayıtları kontrol edip varsa belgeleri paylaşabilir misiniz?\n{}\nTeşekkürler.",
            profile.legal_name,
            month,
            lines.join("\n")
        )
    } else {
        format!(
            "Hello {},\nCould you check these records for {} and share any available documents?\n{}\nThank you.",
            profile.legal_name,
            month,
            lines.join("\n")
        )
    })
}
