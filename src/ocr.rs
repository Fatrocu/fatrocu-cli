//! Local text preview only. Never turn OCR output into a verified field.
pub use crate::second_pass::Review;
use crate::{
    extraction::{render_page, run_helper},
    inbox::{decode_gray, read_source},
    quality::{Quality, inspect},
    storage::outside_repository,
};
use anyhow::{Context, Result, ensure};
use std::{fs, path::Path, process::Command};

#[derive(Debug, serde::Serialize)]
pub struct Preview {
    pub page: u32,
    pub pages: u32,
    pub method: &'static str,
    pub text: String,
    #[serde(flatten)]
    pub review: Review,
    pub deskewed: bool,
    pub quality: Option<Quality>,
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
    if std::env::var_os("FATROCU_RAPID_DIR").is_some() {
        command.args(["-c", "tessedit_create_tsv=1", "-c", "tessedit_create_txt=1"]);
    }
    run_helper(&mut command)
        .context("Local OCR needs Tesseract with Turkish language data (tur)")?;
    let text = fs::read_to_string(base.with_extension("txt"))?;
    let mut review = Review::first(text.trim());
    review.check(text.trim(), scratch.path());
    Ok(Preview {
        page,
        pages,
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
