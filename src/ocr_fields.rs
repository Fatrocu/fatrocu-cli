//! Literal, line-linked review suggestions. Never infer missing digits.
use chrono::NaiveDate;
use std::collections::BTreeMap;

#[derive(Debug, serde::Serialize)]
pub struct Candidate {
    pub field: &'static str,
    pub value: String,
    pub line: usize,
    pub evidence: String,
}

fn money(value: &str) -> bool {
    let Some((whole, fraction)) = value.split_once(',') else {
        return false;
    };
    if fraction.len() != 2 || !digits(fraction) {
        return false;
    }
    let mut parts = whole.split('.');
    let first = parts.next().unwrap_or_default();
    // Withhold ungrouped thousands: OCR can turn 15.443,15 into 154443,15.
    digits(first) && first.len() <= 3 && parts.all(|s| s.len() == 3 && digits(s))
}
fn digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit())
}

fn identifier(s: &str) -> bool {
    s.len() <= 48
        && s.starts_with(|c: char| c.is_ascii_alphanumeric())
        && s.bytes()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || b"-_/".contains(&c))
        && s.ends_with(|c: char| c.is_ascii_digit())
}

pub fn suggest(text: &str) -> Vec<Candidate> {
    let mut fields: BTreeMap<&'static str, Option<Candidate>> = BTreeMap::new();
    for (i, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.len() > 512 {
            continue;
        }
        let values: Vec<_> = line.split_whitespace().collect();
        let keys: Vec<_> = values
            .iter()
            .map(|v| {
                v.trim_end_matches(':')
                    .replace(['İ', 'ı'], "I")
                    .to_uppercase()
            })
            .collect();
        let labels: Vec<_> = keys.iter().map(String::as_str).collect();
        let mut add = |field: &'static str, value: &str| {
            fields
                .entry(field)
                .and_modify(|current| {
                    if current.as_ref().is_some_and(|v| v.value != value) {
                        *current = None
                    }
                })
                .or_insert_with(|| {
                    Some(Candidate {
                        field,
                        value: value.into(),
                        line: i + 1,
                        evidence: line.into(),
                    })
                });
        };
        for (j, v) in values.iter().enumerate() {
            if v.len() == 10
                && (matches!(
                    j.checked_sub(1).map(|n| labels[n]),
                    Some("TARIH" | "TARIHI" | "DÜZENLEME")
                ) && !labels[..j].contains(&"ÖDEME")
                    || j == 0 && labels.get(1) == Some(&"SAAT"))
                && NaiveDate::parse_from_str(v, "%d.%m.%Y").is_ok()
            {
                add("date", v);
            }
        }
        let id = match labels.as_slice() {
            ["FIŞ" | "FIS" | "Z" | "BELGE" | "FATURA" | "IŞLEM", "NO", ..] => Some(2),
            ["BELGENO" | "FATURANO", ..] => Some(1),
            _ => None,
        };
        if let Some(at) = id
            && let Some(v) = values.get(at)
            && identifier(v)
            && matches!(
                labels.get(at + 1),
                None | Some(&"KASA" | &"DÜZENLEME" | &"TARIH")
            )
        {
            add("document_number", v);
        }
        let amount = match labels.as_slice() {
            ["TOPKDV", ..] => Some(("tax_total", 1)),
            ["TOPLAM", "KDV", ..] => Some(("tax_total", 2)),
            ["TOPLAM", ..] => Some(("gross_total", 1)),
            ["GENEL", "TOPLAM", ..]
            | ["ÖDENECEK", "TUTAR", ..]
            | ["VERGILER", "DAHIL", ..]
            | ["TRANSFER", "TUTARI", ..] => Some(("gross_total", 2)),
            ["NET", "TUTAR", ..] => Some(("net_total", 2)),
            _ => None,
        };
        if let Some((field, prefix)) = amount {
            let rest = &values[prefix..];
            let rest = rest.strip_prefix(&["*"]).unwrap_or(rest);
            if let [amount] | [amount, "TL" | "₺"] = rest {
                let value = amount.strip_prefix('*').unwrap_or(amount);
                if money(value) {
                    add(field, value)
                }
            }
        }
    }
    fields.into_values().flatten().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn literal_suggestions_preserve_evidence() {
        let text = "FİŞ NO 0008 KASA 02\n01.12.2026 SAAT 13:34\nTOPKDV *245,00\nTOPLAM *2.695,00 TL\nEKÜ NO 0001 Z NO 0427";
        let result = suggest(text);
        assert_eq!(result.len(), 4);
        assert!(
            result
                .iter()
                .any(|s| s.field == "gross_total" && s.value == "2.695,00")
        );
        assert!(
            result
                .iter()
                .any(|s| s.field == "document_number" && s.value == "0008")
        );
        for s in result {
            assert_eq!(text.lines().nth(s.line - 1), Some(s.evidence.as_str()));
        }
    }
    #[test]
    fn net_is_separate_and_unclear_ids_are_withheld() {
        let fields = suggest(
            "BELGE NO TxsT-42
Net tutar 1.200,00 TL
Genel toplam 1.500,00",
        );
        assert_eq!(fields.len(), 2);
        assert_eq!(fields[0].field, "gross_total");
        assert_eq!(fields[1].field, "net_total");
    }

    #[test]
    fn rejects_conflicts_and_unreadable_values() {
        assert!(suggest("TOPLAM 12,00\nTOPLAM 14,00\nTOPLAM 12,00\nZ NO 03??\n31.02.2026 SAAT 00:00\nSON ÖDEME TARİHİ 05.12.2026").is_empty());
        for n in [
            "154443,15",
            "9,0O",
            "1.67,21",
            "3,2",
            "1..010,00",
            "-1,50",
            "2,00 3,00",
        ] {
            assert!(suggest(&format!("TOPLAM {n}")).is_empty())
        }
        assert_eq!(suggest("BELGE NO ABC-005 DÜZENLEME 12.12.2026").len(), 2);
    }
}
