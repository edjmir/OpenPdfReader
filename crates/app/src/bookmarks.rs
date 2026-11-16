//! Persistent per-document page bookmarks (favorites).
//!
//! Storage mirrors `recent.rs`: a dependency-free UTF-8 text file, one
//! bookmark per line as `<0-based page>\t<absolute path>` (non-UTF-8 paths
//! stored lossily — same trade-off as the recent-files list). Writes are
//! atomic (temp file + rename), never in place.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// All bookmarks, grouped by document, kept in sync with the backing file.
#[derive(Default)]
pub struct Bookmarks {
    /// Sorted maps: deterministic file output and stable UI order.
    by_document: BTreeMap<PathBuf, BTreeSet<usize>>,
    /// `None` (e.g. no resolvable config dir, or tests): in-memory only.
    storage: Option<PathBuf>,
}

impl Bookmarks {
    /// Loads from the platform config dir (`<config>/openpdfreader/bookmarks`).
    pub fn load_default() -> Self {
        match dirs::config_dir() {
            Some(config) => Self::load_from(config.join("openpdfreader").join("bookmarks")),
            None => Self::default(),
        }
    }

    /// Loads from `storage`; a missing or unreadable file yields no
    /// bookmarks (first run) rather than an error. Malformed lines are
    /// skipped so one bad line never discards the rest.
    pub fn load_from(storage: PathBuf) -> Self {
        let mut by_document: BTreeMap<PathBuf, BTreeSet<usize>> = BTreeMap::new();
        if let Ok(contents) = fs::read_to_string(&storage) {
            for line in contents.lines() {
                let Some((page, path)) = line.split_once('\t') else {
                    continue;
                };
                let (Ok(page), false) = (page.parse::<usize>(), path.is_empty()) else {
                    continue;
                };
                by_document.entry(PathBuf::from(path)).or_default().insert(page);
            }
        }
        Self {
            by_document,
            storage: Some(storage),
        }
    }

    /// Bookmarked pages of `document`, ascending.
    pub fn pages(&self, document: &Path) -> Vec<usize> {
        self.by_document
            .get(&key(document))
            .map(|pages| pages.iter().copied().collect())
            .unwrap_or_default()
    }

    pub fn contains(&self, document: &Path, page: usize) -> bool {
        self.by_document
            .get(&key(document))
            .is_some_and(|pages| pages.contains(&page))
    }

    /// Toggles `page` on `document` and persists; returns whether the page
    /// is bookmarked afterwards. On a write error the in-memory state has
    /// already changed — callers may log and carry on.
    pub fn toggle(&mut self, document: &Path, page: usize) -> io::Result<bool> {
        let key = key(document);
        let pages = self.by_document.entry(key.clone()).or_default();
        let bookmarked = pages.insert(page);
        if !bookmarked {
            pages.remove(&page);
            // Keep the map (and the file) free of empty documents.
            if pages.is_empty() {
                self.by_document.remove(&key);
            }
        }
        self.save()?;
        Ok(bookmarked)
    }

    /// Removes `page` from `document` (no-op when absent) and persists.
    pub fn remove(&mut self, document: &Path, page: usize) -> io::Result<()> {
        let key = key(document);
        if let Some(pages) = self.by_document.get_mut(&key) {
            pages.remove(&page);
            if pages.is_empty() {
                self.by_document.remove(&key);
            }
        }
        self.save()
    }

    fn save(&self) -> io::Result<()> {
        let Some(storage) = &self.storage else {
            return Ok(()); // in-memory only
        };
        if let Some(parent) = storage.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut contents = String::new();
        for (path, pages) in &self.by_document {
            for page in pages {
                contents.push_str(&page.to_string());
                contents.push('\t');
                contents.push_str(&path.to_string_lossy());
                contents.push('\n');
            }
        }
        // Atomic replace: never leave a half-written list behind.
        let temp = storage.with_extension("tmp");
        fs::write(&temp, contents)?;
        fs::rename(&temp, storage)
    }
}

/// Canonical map key, so the same file reached via different paths shares
/// its bookmarks (same policy as the recent-files list).
fn key(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_storage(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("openpdfreader-bookmarks-test-{name}"))
    }

    #[test]
    fn missing_storage_loads_empty() {
        let bookmarks = Bookmarks::load_from(temp_storage("does-not-exist"));
        assert!(bookmarks.pages(Path::new("/nonexistent/a.pdf")).is_empty());
    }

    #[test]
    fn toggle_adds_then_removes() {
        let mut bookmarks = Bookmarks::default(); // in-memory
        let doc = Path::new("/nonexistent/a.pdf");

        assert!(bookmarks.toggle(doc, 3).unwrap());
        assert!(bookmarks.toggle(doc, 1).unwrap());
        assert!(bookmarks.contains(doc, 3));
        assert_eq!(bookmarks.pages(doc), vec![1, 3]);

        assert!(!bookmarks.toggle(doc, 3).unwrap());
        assert!(!bookmarks.contains(doc, 3));
        assert_eq!(bookmarks.pages(doc), vec![1]);
    }

    #[test]
    fn saves_and_reloads_per_document() {
        let storage = temp_storage("roundtrip");
        let _ = fs::remove_file(&storage);

        let mut bookmarks = Bookmarks::load_from(storage.clone());
        bookmarks.toggle(Path::new("/nonexistent/a.pdf"), 5).unwrap();
        bookmarks.toggle(Path::new("/nonexistent/b.pdf"), 0).unwrap();
        bookmarks.toggle(Path::new("/nonexistent/a.pdf"), 2).unwrap();

        let reloaded = Bookmarks::load_from(storage.clone());
        assert_eq!(reloaded.pages(Path::new("/nonexistent/a.pdf")), vec![2, 5]);
        assert_eq!(reloaded.pages(Path::new("/nonexistent/b.pdf")), vec![0]);
        fs::remove_file(storage).unwrap();
    }

    #[test]
    fn malformed_lines_are_skipped() {
        let storage = temp_storage("malformed");
        fs::write(
            &storage,
            "7\t/nonexistent/good.pdf\nnot a line\n\t/no-page.pdf\nNaN\t/bad.pdf\n9\t\n",
        )
        .unwrap();

        let bookmarks = Bookmarks::load_from(storage.clone());
        assert_eq!(bookmarks.pages(Path::new("/nonexistent/good.pdf")), vec![7]);
        assert!(bookmarks.pages(Path::new("/no-page.pdf")).is_empty());
        assert!(bookmarks.pages(Path::new("/bad.pdf")).is_empty());
        fs::remove_file(storage).unwrap();
    }
}
