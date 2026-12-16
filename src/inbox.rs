//! Local sightings are not accounting entries. Keep every source visible.
use crate::storage::{Store, outside_repository};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
};

#[derive(Debug, Serialize)]
pub struct Entry {
    pub path: PathBuf,
    pub sha256: Option<String>,
    pub seen_before: bool,
    pub copy_of: Option<PathBuf>,
    pub similar_to: Option<PathBuf>,
    pub issue: Option<String>,
    pub quality: Option<crate::quality::Quality>,
}

#[derive(Clone)]
struct Thumb {
    quality: crate::quality::Quality,
    ratio: f32,
    pixels: std::sync::Arc<[u8]>,
}
// Detect recompression only. Different shots need field-level confirmation.
fn close(a: &Thumb, b: &Thumb) -> bool {
    if (a.ratio / b.ratio - 1.).abs() > 0.005 {
        return false;
    }
    let mut total = 0usize;
    let mut large = 0;
    for (x, y) in a.pixels.iter().zip(b.pixels.iter()) {
        let diff = x.abs_diff(*y) as usize;
        total += diff;
        if diff > 10 {
            large += 1;
        }
        if large > 4 || total > 2 * a.pixels.len() {
            return false;
        }
    }
    true
}
fn inspect(path: &Path, visual: &mut HashMap<String, Thumb>) -> Result<(String, Option<Thumb>)> {
    let (bytes, hash) = read_source(path)?;
    let ext = path
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    if !matches!(ext.as_str(), "png" | "jpg" | "jpeg") {
        return Ok((hash, None));
    }
    if let Some(bits) = visual.get(&hash) {
        return Ok((hash, Some(bits.clone())));
    }
    let image = decode_gray(bytes)?;
    let bits = Thumb {
        quality: crate::quality::analyze(&image),
        ratio: image.width() as f32 / image.height() as f32,
        pixels: image::imageops::thumbnail(&image, 96, 128)
            .into_raw()
            .into(),
    };
    visual.insert(hash.clone(), bits.clone());
    Ok((hash, Some(bits)))
}

impl Store {
    pub fn scan_inbox(&mut self, profile: &str, folder: &Path) -> Result<Vec<Entry>> {
        self.scan_cached(profile, folder, &mut HashMap::new())
    }
    fn scan_cached(
        &mut self,
        profile: &str,
        folder: &Path,
        visual: &mut HashMap<String, Thumb>,
    ) -> Result<Vec<Entry>> {
        self.profile(profile)?;
        let folder = folder.canonicalize()?;
        outside_repository(&folder)?;
        ensure!(folder.is_dir(), "Select a folder");
        let mut paths = Vec::new();
        for item in fs::read_dir(folder)? {
            let item = item?;
            if !item.file_type()?.is_file() {
                continue;
            }
            let path = item.path();
            if matches!(
                path.extension()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_ascii_lowercase()
                    .as_str(),
                "pdf" | "xml" | "png" | "jpg" | "jpeg" | "html" | "htm" | "txt"
            ) {
                paths.push(path);
            }
        }
        paths.sort();
        let mut entries = Vec::new();
        let mut hashes = HashMap::new();
        let mut photos: Vec<(Thumb, PathBuf)> = Vec::new();
        for path in paths {
            let mut e = Entry {
                path,
                sha256: None,
                seen_before: false,
                copy_of: None,
                similar_to: None,
                issue: None,
                quality: None,
            };
            match inspect(&e.path, visual).context("Cannot inspect file") {
                Err(err) => e.issue = Some(format!("{err:#}")),
                Ok((hash, bits)) => {
                    e.quality = bits.as_ref().map(|b| b.quality);
                    if let Some(first) = hashes.get(&hash) {
                        e.copy_of = Some(PathBuf::clone(first));
                    } else {
                        hashes.insert(hash.clone(), e.path.clone());
                        if let Some(bits) = bits {
                            // Similar layouts collide. This hint must never hide a source.
                            e.similar_to = photos
                                .iter()
                                .find(|(b, _)| close(&bits, b))
                                .map(|(_, p)| p.clone());
                            photos.push((bits, e.path.clone()));
                        }
                    }
                    e.sha256 = Some(hash);
                }
            }
            entries.push(e);
        }
        let tx = self.db.transaction()?;
        tx.execute_batch("CREATE TABLE IF NOT EXISTS inbox_seen(profile TEXT REFERENCES profiles(id) ON DELETE CASCADE, hash TEXT, PRIMARY KEY(profile,hash));")?;
        for e in &mut entries {
            if let Some(hash) = &e.sha256 {
                e.seen_before = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM inbox_seen WHERE profile=?1 AND hash=?2)",
                    [profile, hash],
                    |r| r.get(0),
                )?;
            }
        }
        for hash in hashes.keys() {
            tx.execute(
                "INSERT OR IGNORE INTO inbox_seen VALUES (?1,?2)",
                [profile, hash],
            )?;
        }
        visual.retain(|hash, _| hashes.contains_key(hash));
        tx.commit()?;
        Ok(entries)
    }
}

/// Cache only the current folder's fingerprints, never filenames or document bytes.
#[derive(Default)]
pub struct FolderScan {
    visual: HashMap<String, Thumb>,
}
impl FolderScan {
    pub fn refresh(
        &mut self,
        store: &mut Store,
        profile: &str,
        folder: &Path,
    ) -> Result<Vec<Entry>> {
        store.scan_cached(profile, folder, &mut self.visual)
    }
}

pub(crate) fn read_source(path: &Path) -> Result<(Vec<u8>, String)> {
    ensure!(
        fs::symlink_metadata(path)?.is_file(),
        "Expected a regular file"
    );
    let file = fs::File::open(path)?;
    let meta = file.metadata()?;
    const MAX: u64 = 64 * 1024 * 1024;
    ensure!(
        meta.is_file() && (1..=MAX).contains(&meta.len()),
        "Empty file or over 64 MiB"
    );
    let mut bytes = Vec::new();
    file.take(MAX + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 == meta.len() && fs::metadata(path)?.modified()? == meta.modified()?,
        "File changed during scan"
    );
    let hash = hex::encode(Sha256::digest(&bytes));
    Ok((bytes, hash))
}
pub(crate) fn decode_gray(bytes: Vec<u8>) -> Result<image::GrayImage> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(12000);
    limits.max_image_height = Some(12000);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode()?.into_luma8();
    Ok(image)
}
