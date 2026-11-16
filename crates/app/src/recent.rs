//! Persistent list of recently opened files, with pinned favorites.
//!
//! Storage is deliberately dependency-free: a UTF-8 text file, one entry
//! per line in display order — pinned entries first (prefixed `*\t`),
//! then plain paths, each block most recent first (non-UTF-8 paths are
//! stored lossily — acceptable for a convenience list). Bare-path files
//! from before pinning existed load as all-unpinned. Writes are atomic
//! (temp file + rename), never in place.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Cap on *unpinned* entries; pinned ones are explicit user choices and
/// are never evicted to make room.
pub const MAX_RECENT_FILES: usize = 10;

/// Line prefix marking a pinned entry in the storage file.
const PIN_PREFIX: &str = "*\t";

/// One recent file and whether the user pinned it to the top.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecentFile {
    pub path: PathBuf,
    pub pinned: bool,
}

/// The recent-files list, kept in sync with its backing file on every change.
/// Invariant: `entries` is display order — pinned block first, then
/// unpinned, each block most recent first.
#[derive(Default)]
pub struct RecentFiles {
    entries: Vec<RecentFile>,
    /// `None` (e.g. no resolvable config dir, or tests): in-memory only.
    storage: Option<PathBuf>,
}

impl RecentFiles {
    /// Loads from the platform config dir (`<config>/openpdfreader/recent-files`).
    pub fn load_default() -> Self {
        match dirs::config_dir() {
            Some(config) => Self::load_from(config.join("openpdfreader").join("recent-files")),
            None => Self::default(),
        }
    }

    /// Loads from `storage`; a missing or unreadable file yields an empty
    /// list (first run) rather than an error.
    pub fn load_from(storage: PathBuf) -> Self {
        let mut entries: Vec<RecentFile> = fs::read_to_string(&storage)
            .map(|contents| {
                contents
                    .lines()
                    .filter(|line| !line.is_empty())
                    .map(|line| match line.strip_prefix(PIN_PREFIX) {
                        Some(path) => RecentFile {
                            path: PathBuf::from(path),
                            pinned: true,
                        },
                        None => RecentFile {
                            path: PathBuf::from(line),
                            pinned: false,
                        },
                    })
                    .collect()
            })
            .unwrap_or_default();
        // Normalize hand-edited files back to the invariant (stable, so
        // recency within each block survives) and apply the unpinned cap.
        entries.sort_by_key(|entry| !entry.pinned);
        let mut unpinned_seen = 0;
        entries.retain(|entry| {
            if entry.pinned {
                return true;
            }
            unpinned_seen += 1;
            unpinned_seen <= MAX_RECENT_FILES
        });
        Self {
            entries,
            storage: Some(storage),
        }
    }

    /// Display order: pinned first, then unpinned, most recent first.
    pub fn entries(&self) -> &[RecentFile] {
        &self.entries
    }

    /// Records an open of `path` (deduplicated, canonicalized when
    /// possible): the entry moves to the front of its block — pinned
    /// stay pinned — the unpinned block is capped, and the list persists.
    pub fn add(&mut self, path: &Path) -> io::Result<()> {
        // Canonicalize so the same file reached via different paths dedupes;
        // fall back to the given path if resolution fails.
        let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let pinned = self.take(&path).is_some_and(|entry| entry.pinned);
        let insert_at = if pinned { 0 } else { self.unpinned_start() };
        self.entries.insert(insert_at, RecentFile { path, pinned });
        self.cap_unpinned();
        self.save()
    }

    /// Drops `path` from the list (exact match against the stored entry —
    /// the file may no longer exist, so no canonicalization) and persists.
    pub fn remove(&mut self, path: &Path) -> io::Result<()> {
        if self.take(path).is_none() {
            return Ok(());
        }
        self.save()
    }

    /// Flips `path`'s pinned state, moves it to the front of its new
    /// block and persists. Returns the new state (`None`: not in the list).
    pub fn toggle_pin(&mut self, path: &Path) -> io::Result<Option<bool>> {
        let Some(entry) = self.take(path) else {
            return Ok(None);
        };
        let pinned = !entry.pinned;
        let insert_at = if pinned { 0 } else { self.unpinned_start() };
        self.entries.insert(
            insert_at,
            RecentFile {
                path: entry.path,
                pinned,
            },
        );
        self.cap_unpinned();
        self.save()?;
        Ok(Some(pinned))
    }

    /// Removes and returns the entry stored for `path`, if any.
    fn take(&mut self, path: &Path) -> Option<RecentFile> {
        let index = self.entries.iter().position(|entry| entry.path == *path)?;
        Some(self.entries.remove(index))
    }

    /// Index of the first unpinned entry (== the pinned block's length).
    fn unpinned_start(&self) -> usize {
        self.entries
            .iter()
            .position(|entry| !entry.pinned)
            .unwrap_or(self.entries.len())
    }

    /// Evicts the oldest unpinned entries beyond [`MAX_RECENT_FILES`].
    fn cap_unpinned(&mut self) {
        let mut unpinned_seen = 0;
        self.entries.retain(|entry| {
            if entry.pinned {
                return true;
            }
            unpinned_seen += 1;
            unpinned_seen <= MAX_RECENT_FILES
        });
    }

    fn save(&self) -> io::Result<()> {
        let Some(storage) = &self.storage else {
            return Ok(()); // in-memory only
        };
        if let Some(parent) = storage.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut contents = String::new();
        for entry in &self.entries {
            if entry.pinned {
                contents.push_str(PIN_PREFIX);
            }
            contents.push_str(&entry.path.to_string_lossy());
            contents.push('\n');
        }
        // Atomic replace: never leave a half-written list behind.
        let temp = storage.with_extension("tmp");
        fs::write(&temp, contents)?;
        fs::rename(&temp, storage)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_storage(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("openpdfreader-recent-test-{name}"))
    }

    fn paths(recent: &RecentFiles) -> Vec<&Path> {
        recent
            .entries()
            .iter()
            .map(|entry| entry.path.as_path())
            .collect()
    }

    #[test]
    fn missing_storage_loads_empty() {
        let recent = RecentFiles::load_from(temp_storage("does-not-exist"));
        assert!(recent.entries().is_empty());
    }

    #[test]
    fn add_dedupes_moves_to_front_and_truncates() {
        let mut recent = RecentFiles::default(); // in-memory
        for i in 0..MAX_RECENT_FILES + 3 {
            recent.add(Path::new(&format!("/nonexistent/doc-{i}.pdf"))).unwrap();
        }
        assert_eq!(recent.entries().len(), MAX_RECENT_FILES);
        // Re-adding an older entry moves it to the front without duplicating.
        recent.add(Path::new("/nonexistent/doc-5.pdf")).unwrap();
        assert_eq!(recent.entries()[0].path, Path::new("/nonexistent/doc-5.pdf"));
        assert_eq!(
            paths(&recent)
                .iter()
                .filter(|path| **path == Path::new("/nonexistent/doc-5.pdf"))
                .count(),
            1
        );
    }

    #[test]
    fn pinned_entries_stay_on_top_and_survive_eviction() {
        let mut recent = RecentFiles::default();
        recent.add(Path::new("/nonexistent/keep.pdf")).unwrap();
        assert_eq!(
            recent.toggle_pin(Path::new("/nonexistent/keep.pdf")).unwrap(),
            Some(true)
        );

        // Flood the list: the pinned entry neither moves down nor evicts.
        for i in 0..MAX_RECENT_FILES + 5 {
            recent.add(Path::new(&format!("/nonexistent/doc-{i}.pdf"))).unwrap();
        }
        assert_eq!(recent.entries().len(), MAX_RECENT_FILES + 1);
        assert_eq!(recent.entries()[0].path, Path::new("/nonexistent/keep.pdf"));
        assert!(recent.entries()[0].pinned);

        // Re-opening a pinned file keeps it pinned, at the pinned front.
        recent.add(Path::new("/nonexistent/keep.pdf")).unwrap();
        assert!(recent.entries()[0].pinned);

        // Unpinning drops it to the front of the unpinned block.
        assert_eq!(
            recent.toggle_pin(Path::new("/nonexistent/keep.pdf")).unwrap(),
            Some(false)
        );
        assert_eq!(recent.entries()[0].path, Path::new("/nonexistent/keep.pdf"));
        assert!(!recent.entries()[0].pinned);

        // Toggling something absent reports so.
        assert_eq!(recent.toggle_pin(Path::new("/nope.pdf")).unwrap(), None);
    }

    #[test]
    fn remove_drops_the_entry() {
        let mut recent = RecentFiles::default();
        recent.add(Path::new("/nonexistent/a.pdf")).unwrap();
        recent.add(Path::new("/nonexistent/b.pdf")).unwrap();
        recent.remove(Path::new("/nonexistent/a.pdf")).unwrap();
        assert_eq!(paths(&recent), [Path::new("/nonexistent/b.pdf")]);
        // Removing an absent path is a quiet no-op.
        recent.remove(Path::new("/nonexistent/a.pdf")).unwrap();
        assert_eq!(recent.entries().len(), 1);
    }

    #[test]
    fn saves_and_reloads_pins_and_order() {
        let storage = temp_storage("roundtrip");
        let _ = std::fs::remove_file(&storage);

        let mut recent = RecentFiles::load_from(storage.clone());
        recent.add(Path::new("/nonexistent/a.pdf")).unwrap();
        recent.add(Path::new("/nonexistent/b.pdf")).unwrap();
        recent.toggle_pin(Path::new("/nonexistent/a.pdf")).unwrap();

        let reloaded = RecentFiles::load_from(storage.clone());
        assert_eq!(
            paths(&reloaded),
            [Path::new("/nonexistent/a.pdf"), Path::new("/nonexistent/b.pdf")]
        );
        assert!(reloaded.entries()[0].pinned);
        assert!(!reloaded.entries()[1].pinned);
        std::fs::remove_file(storage).unwrap();
    }

    #[test]
    fn pre_pinning_storage_format_loads_as_unpinned() {
        let storage = temp_storage("legacy");
        std::fs::write(&storage, "/nonexistent/old-a.pdf\n/nonexistent/old-b.pdf\n").unwrap();

        let recent = RecentFiles::load_from(storage.clone());
        assert_eq!(
            paths(&recent),
            [Path::new("/nonexistent/old-a.pdf"), Path::new("/nonexistent/old-b.pdf")]
        );
        assert!(recent.entries().iter().all(|entry| !entry.pinned));
        std::fs::remove_file(storage).unwrap();
    }
}
