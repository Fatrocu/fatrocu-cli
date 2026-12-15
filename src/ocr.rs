//! Local text preview only. Never turn OCR output into a verified field.
use crate::{
    extraction::{render_page, run_helper},
    inbox::{decode_gray, read_source},
    quality::{Quality, analyze},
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
                quality: None,
            });
        }
        let snapshot = scratch.path().join("source.pdf");
        fs::write(&snapshot, bytes)?;
        render_page(&snapshot, page, &input)?;
        decode_gray(fs::read(&input)?)?
    } else {
        ensure!(page == 1, "Image has only one page");
        let gray = decode_gray(bytes)?;
        gray.save(&input)?;
        gray
    };
    let quality = Some(analyze(&gray));
    let base = scratch.path().join("read");
    run_helper(
        Command::new("tesseract")
            .arg(&input)
            .arg(&base)
            .args(["-l", "tur", "--psm", "3"])
            .env("OMP_THREAD_LIMIT", "1"),
    )
    .context("Local OCR needs Tesseract with Turkish language data (tur)")?;
    let text = fs::read_to_string(base.with_extension("txt"))?;
    Ok(Preview {
        page,
        pages,
        method: "tesseract_tur",
        text: text.trim().to_owned(),
        quality,
    })
}
