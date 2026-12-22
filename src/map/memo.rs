//! What a refresh of the map keeps from the one before.

/// Files a refresh opened and the bytes it read from them.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ReadStats {
    pub files: usize,
    pub bytes: u64,
}

use std::collections::HashMap;
use std::fs::Metadata;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The version of a file as far as the map cares: replaced, written or grown changes it. A program
/// can set the modification time back, but not the time of the last change (`ctime`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    modified: Option<SystemTime>,
    /// Seconds and nanoseconds.
    changed: (i64, i64),
    len: u64,
    ino: u64,
}

impl Stamp {
    pub fn of(meta: &Metadata) -> Self {
        Self {
            modified: meta.modified().ok(),
            changed: (meta.ctime(), meta.ctime_nsec()),
            len: meta.len(),
            ino: meta.ino(),
        }
    }
}

/// The result of reading each file, kept with the [`Stamp`] it was read at. Each refresh calls
/// [`Memo::turn`] first, so files that a refresh no longer asks for are forgotten.
#[derive(Debug)]
pub struct Memo<T> {
    now: HashMap<PathBuf, (Stamp, T)>,
    before: HashMap<PathBuf, (Stamp, T)>,
}

impl<T> Default for Memo<T> {
    fn default() -> Self {
        Self {
            now: HashMap::new(),
            before: HashMap::new(),
        }
    }
}

impl<T: Clone> Memo<T> {
    pub fn turn(&mut self) {
        self.before = std::mem::take(&mut self.now);
    }

    /// The kept result for `path` if it was read at `stamp`, else what `read` returns.
    pub fn get_or(&mut self, path: &Path, stamp: Stamp, read: impl FnOnce() -> T) -> T {
        if let Some((kept, value)) = self.now.get(path)
            && *kept == stamp
        {
            return value.clone();
        }
        let value = match self.before.remove(path) {
            Some((kept, value)) if kept == stamp => value,
            _ => read(),
        };
        self.now.insert(path.to_path_buf(), (stamp, value.clone()));
        value
    }
}
