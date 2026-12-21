//! Optional per-user archive. The dashboard reads it; only `collect` writes it.
use crate::{
    gateway::{ROW_BYTES, Request},
    http, settings,
};
use anyhow::{Context, Result, ensure};
use rustix::fs::OFlags;
use std::{
    collections::BTreeSet,
    fs::{self, DirBuilder, File, Metadata, OpenOptions},
    io::{BufWriter, ErrorKind, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

pub const STORE_MAX: usize = 5000;
const STORE_BYTES: usize = (ROW_BYTES + 1) * STORE_MAX;

pub fn path() -> Option<PathBuf> {
    settings::xdg_base("XDG_STATE_HOME", ".local/state")
        .map(|dir| dir.join("llmtop/requests.ndjson"))
}

fn open_file() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32);
    options
}

fn read_file(path: &Path) -> Result<BTreeSet<Request>> {
    let file = match open_file().read(true).open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(BTreeSet::new()),
        Err(e) => return Err(e.into()),
    };
    ensure!(
        file.metadata()?.is_file(),
        "history path is not a regular file"
    );
    let bytes = http::read_bounded(file, STORE_BYTES)?;
    let text = std::str::from_utf8(&bytes).context("history must be UTF-8 NDJSON")?;
    let mut rows = BTreeSet::new();
    for (i, line) in text
        .lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty())
    {
        let row = Request::parse(line)
            .with_context(|| format!("invalid history record at line {}", i + 1))?;
        insert(&mut rows, row);
    }
    Ok(rows)
}

fn insert(rows: &mut BTreeSet<Request>, row: Request) -> bool {
    if rows.len() == STORE_MAX && rows.first().is_some_and(|first| &row <= first) {
        return false;
    }
    let added = rows.insert(row);
    if rows.len() > STORE_MAX {
        rows.pop_first();
    }
    added
}

pub struct Archive {
    _lock: File,
    path: PathBuf,
    rows: BTreeSet<Request>,
}
impl Archive {
    pub fn open(path: PathBuf) -> Result<Self> {
        let dir = path.parent().context("missing archive directory")?;
        if let Some(parent) = dir.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        match DirBuilder::new().mode(0o700).create(dir) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
        let meta = fs::symlink_metadata(dir)?;
        ensure!(
            meta.is_dir()
                && meta.uid() == rustix::process::geteuid().as_raw()
                && meta.mode() & 0o022 == 0,
            "archive directory must be owned by this user and not writable by others"
        );
        let lock = open_file()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .open(dir.join("collect.lock"))?;
        ensure!(
            lock.metadata()?.is_file(),
            "collector lock is not a regular file"
        );
        lock.try_lock()
            .context("cannot lock history; is another `llmtop collect` running?")?;
        let rows = read_file(&path).context("cannot read existing history")?;
        let archive = Self {
            _lock: lock,
            path,
            rows,
        };
        // Upgrade archives created by older releases with broader file permissions.
        if fs::metadata(&archive.path).is_ok_and(|m| m.mode() & 0o077 != 0) {
            archive.save()?;
        }
        Ok(archive)
    }

    pub fn extend(&mut self, rows: Vec<Request>) -> bool {
        let mut changed = false;
        for row in rows {
            changed |= insert(&mut self.rows, row);
        }
        changed
    }
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn save(&self) -> Result<()> {
        let mut temp = tempfile::NamedTempFile::new_in(
            self.path.parent().context("missing archive directory")?,
        )?;
        let mut writer = BufWriter::with_capacity(64 * 1024, temp.as_file_mut());
        for row in &self.rows {
            serde_json::to_writer(&mut writer, row)?;
            writer.write_all(b"\n")?;
        }
        writer.flush()?;
        drop(writer);
        temp.as_file().sync_all()?;
        temp.persist(&self.path)?;
        Ok(())
    }
}

/// Check the file identity before rereading it; writers replace it atomically.
#[derive(Default)]
pub struct Watcher {
    previous: Option<Option<(u64, u64, u64, std::time::SystemTime)>>,
}
impl Watcher {
    pub fn poll(&mut self, path: &Path) -> Result<Option<Vec<Request>>> {
        fn stamp(m: Metadata) -> std::io::Result<(u64, u64, u64, std::time::SystemTime)> {
            Ok((m.dev(), m.ino(), m.len(), m.modified()?))
        }
        let current = match fs::symlink_metadata(path) {
            Ok(meta) => Some(stamp(meta)?),
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        if self.previous == Some(current) {
            return Ok(None);
        }
        self.previous = None;
        let rows = read_file(path)?;
        self.previous = Some(current);
        Ok(Some(rows.into_iter().rev().collect()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(n: u64) -> Request {
        Request::parse(&format!(
            r#"{{"time":"2026-01-01T00:00:00.{n:09}Z","model":"test-model","input":1}}"#
        ))
        .unwrap()
    }

    #[test]
    fn archive_is_private_bounded_and_reopenable() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("llmtop/requests.ndjson");
        let mut archive = Archive::open(file.clone()).unwrap();
        assert!(Archive::open(file.clone()).is_err());
        assert!(archive.extend((0..5100).rev().map(row).collect()));
        assert_eq!(archive.len(), STORE_MAX);
        assert!(!archive.extend(vec![row(99), row(100), row(5099)]));
        archive.save().unwrap();
        assert_eq!(fs::metadata(&file).unwrap().mode() & 0o777, 0o600);
        assert_eq!(
            fs::metadata(file.parent().unwrap()).unwrap().mode() & 0o777,
            0o700
        );
        let mut watcher = Watcher::default();
        assert_eq!(
            watcher.poll(&file).unwrap().unwrap().first(),
            Some(&row(5099))
        );
        assert!(watcher.poll(&file).unwrap().is_none());
        drop(archive);
        let mut archive = Archive::open(file.clone()).unwrap();
        assert!(archive.extend(vec![row(5100)]));
        archive.save().unwrap();
        let again = watcher.poll(&file).unwrap().unwrap();
        assert_eq!(again.len(), STORE_MAX);
        assert_eq!(again.first(), Some(&row(5100)));
        assert_eq!(again.last(), Some(&row(101)));
    }
}
