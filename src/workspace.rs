//! The operator grants a single directory to the backup broker, never to a model.
//! Skills are data. The interpreter can only select existing, permission-checked tools.
use crate::{
    agent::{self, Tool},
    storage::{Store, outside_repository},
};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

pub struct Notebook(Connection);
impl Notebook {
    pub fn open(root: &Path) -> Result<Self> {
        outside_repository(root)?;
        fs::create_dir_all(root)?;
        let db = Connection::open(root.join("assistant.sqlite3"))?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS conversations(scope TEXT NOT NULL,question TEXT NOT NULL,answer TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS skills(name TEXT PRIMARY KEY,task TEXT NOT NULL)")?;
        Ok(Self(db))
    }
    pub fn history(&self, scope: &str) -> Result<Vec<(String, String)>> {
        let mut stmt = self.0.prepare(
            "SELECT question,answer FROM conversations WHERE scope=?1 ORDER BY rowid DESC LIMIT 30",
        )?;
        let mut rows = stmt
            .query_map([scope], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.reverse();
        Ok(rows)
    }
    pub fn record(&self, scope: &str, q: &str, a: &str) -> Result<()> {
        ensure!(
            q.len() <= 2048 && a.len() <= 64000,
            "Conversation too large"
        );
        self.0
            .execute("INSERT INTO conversations VALUES (?1,?2,?3)", [scope, q, a])?;
        Ok(())
    }
    pub fn clear(&self, scope: &str) -> Result<()> {
        self.0
            .execute("DELETE FROM conversations WHERE scope=?1", [scope])?;
        Ok(())
    }
    pub fn skills(&self) -> Result<Vec<(String, String)>> {
        let mut stmt = self
            .0
            .prepare("SELECT name,task FROM skills ORDER BY name")?;
        Ok(stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }
    pub fn add(&self, name: &str, task: &str) -> Result<Vec<Tool>> {
        let name = name.trim();
        ensure!(
            !name.is_empty()
                && name.len() <= 64
                && !name.chars().any(char::is_control)
                && task.len() <= 2048,
            "Invalid skill"
        );
        let tools = agent::recipe(task)?;
        self.0
            .execute("INSERT INTO skills VALUES (?1,?2)", [name, task])
            .context("Choose a unique skill name")?;
        Ok(tools)
    }
    pub fn remove(&self, name: &str) -> Result<()> {
        self.0.execute("DELETE FROM skills WHERE name=?1", [name])?;
        Ok(())
    }
}

pub struct Inventory {
    pub backup: PathBuf,
    pub names: Vec<String>,
    pub duplicates: usize,
}
const MB: u64 = 1024 * 1024;
struct Source {
    name: String,
    bytes: Vec<u8>,
    hash: String,
}
fn verify(data: &[Source], path: &Path, small: bool) -> Result<()> {
    if small {
        let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        for item in data {
            let b: Vec<u8> =
                db.query_row("SELECT data FROM files WHERE name=?1", [&item.name], |r| {
                    r.get(0)
                })?;
            ensure!(b == item.bytes, "Invalid backup");
        }
    } else {
        let mut archive = zip::ZipArchive::new(File::open(path)?)?;
        for item in data {
            let mut b = vec![];
            archive.by_name(&item.name)?.read_to_end(&mut b)?;
            ensure!(b == item.bytes, "Invalid backup");
        }
    }
    Ok(())
}
fn backup(data: &[Source], dir: &Path, small: bool) -> Result<PathBuf> {
    fs::create_dir_all(dir)?;
    ensure!(dir.symlink_metadata()?.is_dir(), "Invalid backup folder");
    let tmp = tempfile::NamedTempFile::new_in(dir)?;
    if small {
        let mut db = Connection::open(tmp.path())?;
        let tx = db.transaction()?;
        tx.execute_batch(
            "CREATE TABLE files(name TEXT PRIMARY KEY,sha256 TEXT NOT NULL,data BLOB NOT NULL)",
        )?;
        for item in data {
            tx.execute(
                "INSERT INTO files VALUES(?1,?2,?3)",
                params![item.name, item.hash, item.bytes],
            )?;
        }
        tx.commit()?;
    } else {
        let mut zip = zip::ZipWriter::new(tmp.as_file());
        for item in data {
            zip.start_file(
                &item.name,
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated),
            )?;
            zip.write_all(&item.bytes)?;
        }
        zip.finish()?;
    }
    tmp.as_file().sync_all()?;
    verify(data, tmp.path(), small)?;
    let path = dir
        .join(uuid::Uuid::new_v4().to_string())
        .with_extension(if small { "sqlite3" } else { "zip" });
    tmp.persist_noclobber(&path)?;
    Ok(path)
}

/// One grant, one non-recursive snapshot. No path is accepted from a task or a skill.
pub fn inventory(
    root: &Path,
    profile: &str,
    folder: &Path,
    cancel: &AtomicBool,
) -> Result<Inventory> {
    let owner = Store::open(root)?.profile(profile)?;
    ensure!(owner.id == profile, "Wrong profile");
    let id = uuid::Uuid::parse_str(profile)?;
    ensure!(
        folder.symlink_metadata()?.is_dir(),
        "Select a regular folder"
    );
    let folder = folder.canonicalize()?;
    let root = root.canonicalize()?;
    outside_repository(&folder)?;
    ensure!(
        folder.parent().is_some() && !folder.starts_with(&root) && !root.starts_with(&folder),
        "Select a separate document folder"
    );
    #[cfg(unix)]
    let handle = File::open(&folder)?;
    let mut data = vec![];
    let mut size = 0;
    for entry in fs::read_dir(&folder)? {
        ensure!(!cancel.load(Ordering::Relaxed), "Task cancelled");
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| anyhow::anyhow!("Invalid filename"))?;
        if name.starts_with('.')
            || !matches!(
                name.rsplit('.')
                    .next()
                    .unwrap_or_default()
                    .to_ascii_lowercase()
                    .as_str(),
                "pdf" | "xml" | "png" | "jpg" | "jpeg"
            )
        {
            continue;
        }
        ensure!(
            !name.contains(['/', '\\', ':'])
                && !name.chars().any(char::is_control)
                && entry.file_type()?.is_file(),
            "Links and special files are blocked"
        );
        #[cfg(unix)]
        let file = {
            use rustix::fs::{Mode, OFlags, openat};
            use std::os::unix::fs::MetadataExt;
            let f = File::from(openat(
                &handle,
                name.as_str(),
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
                Mode::empty(),
            )?);
            ensure!(f.metadata()?.nlink() == 1, "Linked source");
            f
        };
        #[cfg(windows)]
        let file = {
            use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
            let f = File::options()
                .read(true)
                .custom_flags(0x00200000)
                .open(entry.path())?;
            ensure!(
                f.metadata()?.file_attributes() & 0x400 == 0
                    && entry.path().canonicalize()?.parent() == Some(folder.as_path()),
                "Linked source"
            );
            f
        };
        let meta = file.metadata()?;
        ensure!(
            meta.is_file()
                && meta.len() > 0
                && meta.len() <= 64 * MB
                && size + meta.len() <= 128 * MB
                && data.len() < 500,
            "Folder exceeds safe limits"
        );
        let mut bytes = Vec::new();
        file.take(meta.len() + 1).read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 == meta.len() && entry.metadata()?.modified()? == meta.modified()?,
            "Source unavailable or changed"
        );
        size += meta.len();
        data.push(Source {
            name,
            hash: hex::encode(Sha256::digest(&bytes)),
            bytes,
        });
    }
    ensure!(!data.is_empty(), "No supported documents");
    ensure!(!cancel.load(Ordering::Relaxed), "Task cancelled");
    let dir = root.join("folder-backups");
    fs::create_dir_all(&dir)?;
    ensure!(dir.symlink_metadata()?.is_dir(), "Invalid backup folder");
    let path = backup(
        &data,
        &dir.join(id.to_string()),
        size <= 8 * MB && data.len() <= 32,
    )?;
    ensure!(!cancel.load(Ordering::Relaxed), "Task cancelled");
    // Only these derived values cross the capability boundary.
    let duplicates = data.len()
        - data
            .iter()
            .map(|s| &s.hash)
            .collect::<std::collections::HashSet<_>>()
            .len();
    let mut names: Vec<_> = data.into_iter().map(|s| s.name).collect();
    names.sort();
    Ok(Inventory {
        backup: path,
        names,
        duplicates,
    })
}

#[test]
fn isolated_history_grants_and_both_backup_formats() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("db");
    let dir = tmp.path().join("input");
    fs::create_dir(&dir).unwrap();
    let db = Notebook::open(&root).unwrap();
    db.record("a", "hello", "answer").unwrap();
    assert!(db.history("b").unwrap().is_empty());
    drop(db);
    let db = Notebook::open(&root).unwrap();
    assert_eq!(db.history("a").unwrap().len(), 1);
    db.clear("a").unwrap();
    assert!(db.history("a").unwrap().is_empty());
    db.add("test", "Z reports and duplicates").unwrap();
    assert_eq!(db.skills().unwrap().len(), 1);
    assert!(db.add("bad", "delete documents").is_err());
    db.remove("test").unwrap();
    let store = Store::open(&root).unwrap();
    let p = crate::model::Profile::new("Demo".into(), "1234567890".into()).unwrap();
    store.save_profile(&p).unwrap();
    fs::write(dir.join("a.xml"), "synthetic").unwrap();
    fs::write(dir.join("x.env"), "secret").unwrap();
    let run = || inventory(&root, &p.id, &dir, &false.into());
    let result = run().unwrap();
    assert_eq!(result.names, ["a.xml"]);
    assert_eq!(result.backup.extension().unwrap(), "sqlite3");
    fs::write(dir.join("big.pdf"), vec![1; 9 * MB as usize]).unwrap();
    assert_eq!(run().unwrap().backup.extension().unwrap(), "zip");
    assert!(inventory(&root, &p.id, &root, &false.into()).is_err());
    assert!(inventory(&root, &p.id, &dir, &true.into()).is_err());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(dir.join("x.env"), dir.join("bad.xml")).unwrap();
        assert!(run().is_err());
        fs::remove_file(dir.join("bad.xml")).unwrap();
    }
    fs::rename(root.join("folder-backups"), root.join("retained")).unwrap();
    fs::write(root.join("folder-backups"), "blocked").unwrap();
    assert!(run().is_err());
}
