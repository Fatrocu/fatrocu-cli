//! Read-only checks on saved drafts and approved records for one taxpayer.
mod ledger;
use crate::model::{Document, DocumentKind, Profile, decimal, valid_tax_id};
pub use ledger::*;
use std::collections::BTreeMap;

#[derive(Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    ExactCopy,
    DifferentTaxpayer,
    PossibleDuplicate,
    AmountMismatch,
}

#[derive(serde::Serialize)]
pub struct Finding<'a> {
    pub reason: Reason,
    pub document: &'a Document,
    pub reference: Option<&'a Document>,
}

pub fn check<'a>(profile: &Profile, documents: &'a [Document]) -> Vec<Finding<'a>> {
    check_period(profile, documents, None)
}

pub fn check_period<'a>(
    profile: &Profile,
    documents: &'a [Document],
    month: Option<&str>,
) -> Vec<Finding<'a>> {
    use Reason::*;
    let mut hashes = BTreeMap::new();
    let mut identities = BTreeMap::new();
    let mut findings = vec![];
    for d in documents.iter().rev().filter(|d| {
        d.profile_id == profile.id
            && month.is_none_or(|m| {
                d.value("date").get(..7) == Some(m)
                    && chrono::NaiveDate::parse_from_str(d.value("date"), "%Y-%m-%d").is_ok()
            })
    }) {
        let seller = d.value("seller_tax_id");
        let buyer = d.value("buyer_tax_id");
        let invoice = d.kind == DocumentKind::EArchive;
        if invoice
            && valid_tax_id(seller)
            && valid_tax_id(buyer)
            && seller != profile.tax_id
            && buyer != profile.tax_id
        {
            findings.push(Finding {
                reason: DifferentTaxpayer,
                document: d,
                reference: None,
            });
            continue;
        }
        if !d.source_sha256.is_empty() {
            let first = *hashes.entry(&d.source_sha256).or_insert(d);
            if d.id != first.id {
                findings.push(Finding {
                    reason: ExactCopy,
                    document: d,
                    reference: Some(first),
                });
                continue;
            }
        }
        let date = d.value("date");
        let number = d.value("document_number");
        if !valid_tax_id(seller)
            || number.is_empty()
            || chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").is_err()
        {
            continue;
        }
        // Receipt numbers can recur across registers. Never merge or approve a candidate.
        let device = if d.kind == DocumentKind::ZReport {
            if !valid_serial(&d.device_serial) {
                continue;
            }
            d.device_serial.as_str()
        } else {
            ""
        };
        let key = (d.kind as u8, seller, date, number, device);
        let first = *identities.entry(key).or_insert(d);
        if first.id == d.id {
            continue;
        }
        let currency = d.value("currency");
        let mismatch = !currency.is_empty()
            && currency.eq_ignore_ascii_case(first.value("currency"))
            && matches!((decimal(first.value("gross_total")),decimal(d.value("gross_total"))),(Ok(a),Ok(b)) if a!=b);
        findings.push(Finding {
            reason: if mismatch {
                AmountMismatch
            } else {
                PossibleDuplicate
            },
            document: d,
            reference: Some(first),
        });
    }
    findings
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Template;

    #[test]
    fn twenty_files_isolate_duplicates_mismatch_and_parse_error() {
        let p = Profile::new("Demo".into(), "1234567890".into()).unwrap();
        let template = Template::builtin(DocumentKind::EArchive);
        let mut docs = vec![];
        let mut errors = 0;
        for i in 0..20 {
            let mut d = Document::blank(&p, &template, DocumentKind::EArchive);
            let n = if i < 18 { i % 16 } else { i };
            let buyer = if i == 18 { "9999999999" } else { &p.tax_id };
            let xml = format!(
                r#"<Invoice><ID>A{n}</ID><IssueDate>2026-12-01</IssueDate><AccountingSupplierParty><Party><ID schemeID="VKN">2222222222</ID></Party></AccountingSupplierParty><AccountingCustomerParty><Party><ID schemeID="VKN">{buyer}</ID></Party></AccountingCustomerParty></Invoice>"#
            );
            let source = if i == 19 { "<Invoice" } else { &xml };
            if crate::extraction::parse_ubl(source, &mut d).is_err() {
                errors += 1;
                continue;
            }
            use sha2::{Digest, Sha256};
            d.source_sha256 = hex::encode(Sha256::digest(source));
            docs.push(d);
        }
        let results = check(&p, &docs);
        assert_eq!((docs.len() - results.len(), errors), (16, 1));
        assert_eq!(
            results
                .iter()
                .filter(|r| r.reason == Reason::ExactCopy)
                .count(),
            2
        );
        assert_eq!(
            results
                .iter()
                .filter(|r| r.reason == Reason::DifferentTaxpayer)
                .count(),
            1
        );
    }
    #[test]
    fn amount_checks_require_same_profile_and_currency() {
        let p = Profile::new("Demo".into(), "1234567890".into()).unwrap();
        let kind = DocumentKind::Receipt;
        let mut d = Document::blank(&p, &Template::builtin(kind), kind);
        for (k, v) in [
            ("seller_tax_id", "1111111111"),
            ("date", "2026-12-03"),
            ("document_number", "001"),
            ("currency", "TRY"),
            ("gross_total", "1.234,00"),
        ] {
            d.set(k, Some(v.into()));
        }
        let mut other = d.clone();
        other.id = "other".into();
        other.set("gross_total", Some("1234.00".into()));
        let mut docs = [d, other];
        assert_eq!(check(&p, &docs)[0].reason, Reason::PossibleDuplicate);
        docs[1].set("gross_total", Some("1234.01".into()));
        assert_eq!(check(&p, &docs)[0].reason, Reason::AmountMismatch);
        docs[1].set("currency", Some("EUR".into()));
        assert_eq!(check(&p, &docs)[0].reason, Reason::PossibleDuplicate);
        docs[1].profile_id = "another".into();
        assert!(check(&p, &docs).is_empty());
    }
}
