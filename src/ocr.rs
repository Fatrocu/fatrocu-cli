//! Local text and unverified review drafts. Never approve an OCR value here.
use crate::{
    extraction::{render_page, run_helper},
    inbox::{decode_gray, read_source},
    quality::{Quality, inspect},
    storage::outside_repository,
};
pub use crate::{ocr_fields::Candidate, second_pass::Review};
use anyhow::{Context, Result, ensure};
use std::{fs, path::Path, process::Command};

#[derive(Debug, serde::Serialize)]
pub struct Preview {
    pub page: u32,
    pub pages: u32,
    #[serde(skip)]
    pub source_sha256: String,
    pub method: &'static str,
    pub text: String,
    #[serde(flatten)]
    pub review: Review,
    pub deskewed: bool,
    pub quality: Option<Quality>,
}

/// One source per draft. Do not treat an aggregate VAT amount as an itemized tax row.
pub fn draft(
    source: &Path,
    profile: &crate::model::Profile,
    template: &crate::model::Template,
    kind: crate::model::DocumentKind,
    expected: Option<&str>,
) -> Result<crate::model::Document> {
    draft_inner(source, profile, template, Some(kind), expected)
}

pub fn draft_detected(
    source: &Path,
    profile: &crate::model::Profile,
    template: &crate::model::Template,
    expected: Option<&str>,
) -> Result<crate::model::Document> {
    draft_inner(source, profile, template, None, expected)
}

fn draft_inner(
    source: &Path,
    profile: &crate::model::Profile,
    template: &crate::model::Template,
    kind: Option<crate::model::DocumentKind>,
    expected: Option<&str>,
) -> Result<crate::model::Document> {
    use crate::model::{Document, DocumentKind};
    ensure!(
        (kind == Some(DocumentKind::EArchive)) == (template.family == DocumentKind::EArchive),
        "Document kind does not match template family"
    );
    let page = read_page(source, 1, expected)?;
    ensure!(
        page.pages == 1,
        "Local OCR drafts require a single page. Split the PDF or review each page separately."
    );
    let kind = kind
        .or(page
            .review
            .detected_kind
            .filter(|_| page.review.image_warning.is_none()))
        .context(
            "Cannot safely detect the OKC type. Select the document type manually and retry.",
        )?;
    let mut draft = Document::blank(profile, template, kind);
    draft.source_sha256 = page.source_sha256;
    draft.extraction_method = page.method.into();
    if kind == DocumentKind::ZReport && page.review.image_warning.is_none() {
        draft.device_serial = device_serial(&page.text).unwrap_or_default().into();
    }
    // Keep low-quality readings visible beside the image, but leave entry to the operator.
    for item in page
        .review
        .candidates
        .iter()
        .filter(|_| page.review.image_warning.is_none())
    {
        if let Some(field) = draft.fields.get_mut(&item.field) {
            field.value = Some(if item.field == "date" {
                crate::extraction::normalize_date(&item.value)
            } else {
                item.value.clone()
            });
            field.needs_review = true;
        }
    }
    draft.ocr = Some(page.review);
    Ok(draft)
}

pub fn supported(path: &Path) -> bool {
    matches!(
        path.extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_lowercase()
            .as_str(),
        "pdf" | "png" | "jpg" | "jpeg"
    )
}

pub fn read_page(source: &Path, page: u32, expected: Option<&str>) -> Result<Preview> {
    ensure!(supported(source), "Select a PDF, PNG or JPEG");
    ensure!(page > 0, "Pages start at 1");
    outside_repository(source)?;
    let (bytes, hash) = read_source(source)?;
    ensure!(
        expected.is_none_or(|h| h == hash),
        "File changed. Refresh Inbox before reading"
    );
    let scratch = tempfile::tempdir()?;
    let input = scratch.path().join("page.png");
    let mut pages = 1;
    let gray = if source.extension().unwrap().eq_ignore_ascii_case("pdf") {
        let pdf = pdf_extract::Document::load_mem(&bytes)?;
        pages = pdf.get_pages().len() as u32;
        ensure!(
            pages <= 50 && page <= pages,
            "Page out of range or PDF exceeds 50 pages"
        );
        let mut text = String::new();
        let mut output = pdf_extract::PlainTextOutput::new(&mut text);
        if pdf_extract::output_doc_page(&pdf, &mut output, page).is_ok()
            && text.chars().any(char::is_alphanumeric)
        {
            return Ok(Preview {
                page,
                pages,
                source_sha256: hash,
                method: "pdf_text",
                text: text.trim().to_owned(),
                review: Review::first(text.trim()),
                deskewed: false,
                quality: None,
            });
        }
        let snapshot = scratch.path().join("source.pdf");
        fs::write(&snapshot, bytes)?;
        render_page(&snapshot, page, &input)?;
        decode_gray(fs::read(&input)?)?
    } else {
        ensure!(page == 1, "Image has only one page");
        decode_gray(bytes)?
    };
    let (quality, tilt) = inspect(&gray);
    if let Some(slope) = tilt {
        straighten(&gray, slope).save(&input)?;
    } else if !input.exists() {
        gray.save(&input)?;
    }
    let base = scratch.path().join("read");
    let mut command = Command::new("tesseract");
    command
        .arg(&input)
        .arg(&base)
        .args(["-l", "tur", "--psm", "6"])
        .env("OMP_THREAD_LIMIT", "1");
    if quality.uneven_light {
        command.args(["-c", "thresholding_method=2"]);
    }
    command.args(["-c", "tessedit_create_tsv=1", "-c", "tessedit_create_txt=1"]);
    run_helper(&mut command)
        .context("Local OCR needs Tesseract with Turkish language data (tur)")?;
    let text = fs::read_to_string(base.with_extension("txt"))?;
    let mut review = Review::first(text.trim());
    if let Ok(tsv) = fs::read_to_string(base.with_extension("tsv")) {
        attach_scores(&mut review, text.trim(), &tsv);
    }
    review.check(text.trim(), scratch.path());
    if quality.score < 85 {
        review.detected_kind = None;
        review.image_warning = Some(format!(
            "{} / 100 · {}. Verify manually or retake the photo. Draft fields were left blank.",
            quality.score, quality.hint
        ));
    }
    Ok(Preview {
        page,
        pages,
        source_sha256: hash,
        method: "tesseract_tur",
        text: text.trim().to_owned(),
        review,
        deskewed: tilt.is_some(),
        quality: Some(quality),
    })
}

// Inverse mapping on the temporary OCR copy. The original is never overwritten.
fn straighten(gray: &image::GrayImage, slope: f32) -> image::GrayImage {
    let (w, h) = gray.dimensions();
    let (cx, cy) = ((w - 1) as f32 / 2., (h - 1) as f32 / 2.);
    let (sin, cos) = slope.atan().sin_cos();
    image::GrayImage::from_fn(w, h, |x, y| {
        let (dx, dy) = (x as f32 - cx, y as f32 - cy);
        image::imageops::interpolate_bilinear(
            gray,
            cx + dx * cos + dy * sin,
            cy - dx * sin + dy * cos,
        )
        .unwrap_or(image::Luma([255]))
    })
}

// Match the exact printed token on the same nonempty line. Never substitute image quality.
fn attach_scores(review: &mut Review, text: &str, tsv: &str) {
    let mut rows: Vec<Vec<(&str, &str)>> = Vec::new();
    let mut previous = None;
    for line in tsv.lines().filter(|l| l.starts_with("5\t")) {
        let cols: Vec<_> = line.splitn(12, '\t').collect();
        if cols.len() != 12 {
            return;
        }
        let key = (cols[1], cols[2], cols[3], cols[4]);
        if previous != Some(key) {
            rows.push(Vec::new());
            previous = Some(key);
        }
        rows.last_mut().unwrap().push((cols[11], cols[10]));
    }
    let lines: Vec<_> = text
        .lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty())
        .collect();
    if rows.len() != lines.len() {
        return;
    }
    for candidate in &mut review.candidates {
        let Some(idx) = lines.iter().position(|(i, _)| *i + 1 == candidate.line) else {
            continue;
        };
        let row = &rows[idx];
        if !row
            .iter()
            .map(|(word, _)| *word)
            .eq(candidate.evidence.split_whitespace())
        {
            continue;
        }
        let mut matches = row.iter().filter(|(word, _)| {
            word.trim_start_matches('*').trim_end_matches("TL") == candidate.value
        });
        if let Some((_, score)) = matches.next()
            && matches.next().is_none()
            && let Ok(score) = score.parse::<f64>()
            && (0.0..=100.).contains(&score)
        {
            candidate.confidence = Some(score.round() as u8);
        }
    }
}

fn device_serial(text: &str) -> Option<&str> {
    let mut matches = text.lines().filter_map(|line| {
        let mut words = line.split_whitespace();
        if !matches!(words.next()?, "ÖKC" | "OKC")
            || !matches!(words.next()?, "SİCİL" | "SICIL")
            || words.next()?.trim_end_matches(':') != "NO"
        {
            return None;
        }
        let serial = words.next()?;
        (words.next().is_none() && crate::reconciliation::valid_serial(serial)).then_some(serial)
    });
    let serial = matches.next()?;
    matches.all(|s| s == serial).then_some(serial)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::DocumentKind::*;
    #[test]
    fn classification_ignores_footer_and_abstains_on_mixed_signals() {
        assert_eq!(device_serial("ÖKC SİCİL NO DEM0000085"), Some("DEM0000085"));
        assert_eq!(device_serial("ÖKC SİCİL NO D11\nÖKC SİCİL NO D12"), None);
        for (text, kind) in [
            ("EKÜ NO 0001 Z NO 0427", None),
            ("FİŞ NO 0007 KASA 01\nEKÜ NO 0001 Z NO 0427", Some(Receipt)),
            (
                "günlük z raporu\nZ NO 0007\nSATIŞ FİŞİ ADEDİ 44",
                Some(ZReport),
            ),
            ("UTTS AKARYAKIT\nFİŞ NO 0056", Some(Utts)),
            ("Z RAPORU\nFİŞ NO 0007", None),
            ("Z NO 0007", None),
        ] {
            assert_eq!(Review::first(text).detected_kind, kind);
        }
    }

    #[test]
    fn scores_require_matching_words_and_preserve_old_drafts() {
        let text = "TOPLAM *123,45";
        let mut review = Review::first(text);
        let old = serde_json::to_string(&review).unwrap();
        assert!(!old.contains("confidence") && !old.contains("detected_kind"));
        assert_eq!(review, serde_json::from_str::<Review>(&old).unwrap());
        let tsv =
            "5\t1\t1\t1\t1\t1\t0\t0\t1\t1\t98\tTOPLAM\n5\t1\t1\t1\t1\t2\t0\t0\t1\t1\t63.9\t*123,45";
        for bad in [
            tsv.replace("123", "128"),
            tsv.replace("63.9", "NaN"),
            tsv.replace("63.9", "-1"),
        ] {
            attach_scores(&mut review, text, &bad);
            assert_eq!(review.candidates[0].confidence, None);
        }
        attach_scores(&mut review, text, tsv);
        assert_eq!(review.candidates[0].confidence, Some(64));
    }
}
