//! Local second reads never overwrite a conflicting value.
use crate::{
    extraction::run_helper,
    ocr_fields::{Candidate, identifier, money},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    process::Command,
};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Conflict {
    pub field: String,
    pub first: String,
    pub second: String,
    pub line: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Review {
    pub candidates: Vec<Candidate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detected_kind: Option<crate::model::DocumentKind>,
    pub conflicts: Vec<Conflict>,
    pub second_pass: String,
    pub regions: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_warning: Option<String>,
}

#[derive(Deserialize)]
struct Reading {
    field: String,
    word_line: usize,
    text: String,
    score: f64,
}

impl Reading {
    fn value(&self) -> Option<&str> {
        let s = self.text.trim();
        if !(0.97..=1.).contains(&self.score) || s.len() > 64 {
            return None;
        }
        match self.field.as_str() {
            "date" if s.len() == 10 && chrono::NaiveDate::parse_from_str(s, "%d.%m.%Y").is_ok() => {
                Some(s)
            }
            "document_number" if s.len() >= 2 && identifier(s) => Some(s),
            "tax_total" | "net_total" | "gross_total" => {
                let v = s.strip_prefix('*').unwrap_or(s).trim();
                let v = v.strip_suffix("TL").unwrap_or(v).trim();
                money(v).then_some(v)
            }
            _ => None,
        }
    }
}

impl Review {
    pub fn first(text: &str) -> Self {
        Self {
            candidates: crate::ocr_fields::suggest(text),
            detected_kind: crate::ocr_fields::detect_kind(text),
            conflicts: vec![],
            second_pass: "not_applicable".into(),
            regions: 0,
            image_warning: None,
        }
    }
    pub(crate) fn check(&mut self, text: &str, folder: &Path) {
        let Some(root) = std::env::var_os("FATROCU_RAPID_DIR").filter(|s| !s.is_empty()) else {
            self.second_pass = "not_configured".into();
            return;
        };
        let result = read_regions(Path::new(&root), folder, &self.candidates)
            .and_then(|items| self.apply(text, items));
        self.second_pass = if result.is_err() {
            "failed"
        } else if self.regions == 0 {
            "not_needed"
        } else {
            "rapidocr"
        }
        .into();
    }
    fn apply(&mut self, text: &str, items: Vec<Reading>) -> Result<()> {
        let lines: Vec<_> = text
            .lines()
            .enumerate()
            .filter(|(_, l)| !l.trim().is_empty())
            .collect();
        let mut seen = BTreeSet::new();
        ensure!(
            items.len() <= 5
                && items
                    .iter()
                    .all(|i| i.word_line < lines.len() && seen.insert(&i.field)),
            "Unexpected second reading"
        );
        self.regions = items.len();
        for item in items {
            let Some(value) = item.value() else { continue };
            let (line, evidence) = lines[item.word_line];
            if let Some(index) = self.candidates.iter().position(|c| c.field == item.field) {
                let first = &self.candidates[index];
                if first.value != value {
                    self.conflicts.push(Conflict {
                        field: item.field.clone(),
                        first: first.value.clone(),
                        second: value.into(),
                        line: line + 1,
                    });
                    self.candidates.remove(index);
                }
            } else if evidence.len() <= 512 {
                self.candidates.push(Candidate {
                    field: item.field.clone(),
                    value: value.into(),
                    line: line + 1,
                    evidence: evidence.trim().into(),
                    second_read: true,
                    confidence: Some((item.score * 100.).round() as u8),
                });
            }
        }
        Ok(())
    }
}

fn read_regions(root: &Path, folder: &Path, fields: &[Candidate]) -> Result<Vec<Reading>> {
    use sha2::{Digest, Sha256};
    ensure!(root.is_absolute(), "Use an absolute OCR runtime directory");
    let model = root.join("latin.onnx");
    ensure!(
        fs::metadata(&model)?.len() < 16 * 1024 * 1024
            && hex::encode(Sha256::digest(fs::read(&model)?))
                == "e9d7a33667e8aaa702862975186adf2012e3f390cc0f9422865957125f8071cf",
        "Invalid Latin model"
    );
    let python = root.join(if cfg!(windows) {
        "python/python.exe"
    } else {
        "python/bin/python"
    });
    let helper = folder.join("rapid.py");
    fs::write(&helper, include_str!("rapid.py"))?;
    let values: BTreeMap<_, _> = fields.iter().map(|c| (&c.field, &c.value)).collect();
    fs::write(folder.join("fields.json"), serde_json::to_vec(&values)?)?;
    run_helper(
        Command::new(python)
            .arg("-I")
            .arg(helper)
            .arg(folder)
            .arg(model)
            .env("OMP_NUM_THREADS", "1")
            .env("OPENBLAS_NUM_THREADS", "1"),
    )?;
    let result = folder.join("second.json");
    ensure!(
        fs::metadata(&result)?.len() <= 65536,
        "OCR response too large"
    );
    serde_json::from_slice(&fs::read(result)?).context("Invalid OCR response")
}

#[cfg(test)]
mod tests {
    use super::*;
    fn amount(s: &str, score: f64) -> Reading {
        Reading {
            field: "gross_total".into(),
            word_line: 0,
            text: s.into(),
            score,
        }
    }
    #[test]
    fn withholds_disagreements_and_unreliable_values() {
        let text = "TOPLAM 3.575,68";
        let mut review = Review::first(text);
        review.apply(text, vec![amount("*3.575,08", 0.99)]).unwrap();
        assert!(review.candidates.is_empty());
        assert_eq!(review.conflicts[0].first, "3.575,68");
        for bad in [amount("3.575,00", 0.96), amount("3,575,00", 1.)] {
            let mut empty = Review::first("TOPLAN");
            empty.apply("TOPLAN", vec![bad]).unwrap();
            assert!(empty.candidates.is_empty());
        }
    }
    #[test]
    fn adds_only_unique_fields_and_preserves_the_original_line() {
        let text = "Title\n\nTOPLAN *?,00";
        let mut r = Review::first(text);
        assert!(
            r.apply(text, vec![amount("1,00", 1.), amount("2,00", 1.)])
                .is_err()
        );
        let mut read = amount("*2,00 TL", 0.99);
        read.word_line = 1;
        r.apply(text, vec![read]).unwrap();
        assert_eq!(r.candidates[0].line, 3);
        assert_eq!(r.candidates[0].value, "2,00");
        assert!(r.candidates[0].second_read);
        assert_eq!(r.candidates[0].confidence, Some(99));
    }
}
