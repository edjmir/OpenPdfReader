//! Persisted OCR language selection (Tesseract packs).
//!
//! Same storage policies as `recent.rs`: a plain UTF-8 text file — one
//! language code per line, in priority order (the first is Tesseract's
//! primary language) — written atomically (temp + rename), and a failed
//! write never blocks the app (the in-memory change survives).

use std::fs;
use std::io;
use std::path::PathBuf;

/// The user's OCR language selection, checked against the packs actually
/// installed. Invariants: `selected` is never empty, has no duplicates,
/// and — when `available` is known (non-empty) — only holds installed
/// codes.
pub struct OcrLanguages {
    /// Installed packs, sorted (from the tessdata scan); empty when no
    /// tessdata directory was found — then stored codes are trusted
    /// as-is, since the engine has data paths the scan may have missed.
    available: Vec<String>,
    /// Chosen codes in priority order (joined with '+' for the engine).
    selected: Vec<String>,
    /// `None` (tests): in-memory only.
    storage: Option<PathBuf>,
}

impl Default for OcrLanguages {
    /// In-memory selection with the roadmap default (spa+eng) and no
    /// availability info — what headless states and tests start from.
    fn default() -> Self {
        Self {
            available: Vec::new(),
            selected: default_selection(),
            storage: None,
        }
    }
}

/// The roadmap default, spa+eng, as separate codes.
fn default_selection() -> Vec<String> {
    pdf_ocr::DEFAULT_LANGUAGES
        .split('+')
        .map(str::to_owned)
        .collect()
}

impl OcrLanguages {
    /// Loads from the platform config dir
    /// (`<config>/openpdfreader/ocr-languages`), scanning the system's
    /// tessdata directory for installed packs.
    pub fn load_default() -> Self {
        let available = pdf_ocr::available_languages();
        match dirs::config_dir() {
            Some(config) => Self::load_from(
                config.join("openpdfreader").join("ocr-languages"),
                available,
            ),
            None => Self {
                available,
                ..Self::default()
            },
        }
    }

    /// Loads the selection from `storage`; a missing or empty file (first
    /// run) yields the default. See [`Self::normalize`] for how stored
    /// codes are reconciled with `available`.
    pub fn load_from(storage: PathBuf, available: Vec<String>) -> Self {
        let selected: Vec<String> = fs::read_to_string(&storage)
            .map(|contents| {
                contents
                    .lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let mut languages = Self {
            available,
            selected,
            storage: Some(storage),
        };
        languages.normalize();
        languages
    }

    /// Installed packs, sorted; empty when the tessdata scan found none.
    pub fn available(&self) -> &[String] {
        &self.available
    }

    /// Whether `code` is part of the current selection.
    pub fn is_selected(&self, code: &str) -> bool {
        self.selected.iter().any(|selected| selected == code)
    }

    /// The Tesseract language spec, e.g. "spa+eng" (priority order).
    pub fn spec(&self) -> String {
        self.selected.join("+")
    }

    /// Adds or removes `code` from the selection and persists. Guarded:
    /// codes not installed (when availability is known) are ignored, and
    /// the last selected language cannot be removed — OCR needs at least
    /// one. Newly enabled languages get the lowest priority (appended).
    pub fn toggle(&mut self, code: &str) -> io::Result<()> {
        if let Some(index) = self.selected.iter().position(|selected| selected == code) {
            if self.selected.len() == 1 {
                return Ok(());
            }
            self.selected.remove(index);
        } else {
            if !self.available.is_empty() && !self.available.iter().any(|known| known == code) {
                return Ok(());
            }
            self.selected.push(code.to_owned());
        }
        self.save()
    }

    /// Restores the invariants after loading possibly hand-edited or
    /// stale storage: dedupe, drop codes without an installed pack, and
    /// fall back — default selection, then any installed pack — rather
    /// than end up empty.
    fn normalize(&mut self) {
        let mut seen: Vec<String> = Vec::new();
        self.selected.retain(|code| {
            if seen.iter().any(|kept| kept == code) {
                return false;
            }
            seen.push(code.clone());
            true
        });
        if !self.available.is_empty() {
            let available = &self.available;
            self.selected.retain(|code| available.contains(code));
        }
        if self.selected.is_empty() {
            self.selected = default_selection();
            if !self.available.is_empty() {
                let available = &self.available;
                self.selected.retain(|code| available.contains(code));
                if self.selected.is_empty() {
                    // No default pack installed: any real pack beats a
                    // spec that cannot initialize.
                    self.selected.push(self.available[0].clone());
                }
            }
        }
    }

    fn save(&self) -> io::Result<()> {
        let Some(storage) = &self.storage else {
            return Ok(()); // in-memory only
        };
        if let Some(parent) = storage.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut contents = String::new();
        for code in &self.selected {
            contents.push_str(code);
            contents.push('\n');
        }
        // Atomic replace: never leave a half-written selection behind.
        let temp = storage.with_extension("tmp");
        fs::write(&temp, contents)?;
        fs::rename(&temp, storage)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn installed(codes: &[&str]) -> Vec<String> {
        codes.iter().map(|code| (*code).to_owned()).collect()
    }

    fn temp_storage(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("openpdfreader-ocr-languages-test-{name}"))
    }

    #[test]
    fn missing_storage_defaults_to_spa_eng_filtered_by_available() {
        let languages = OcrLanguages::load_from(
            temp_storage("does-not-exist"),
            installed(&["deu", "eng", "spa"]),
        );
        assert_eq!(languages.spec(), "spa+eng");

        // Only one of the defaults installed: keep that one.
        let languages =
            OcrLanguages::load_from(temp_storage("does-not-exist"), installed(&["eng"]));
        assert_eq!(languages.spec(), "eng");

        // Neither default installed: fall back to the first real pack.
        let languages =
            OcrLanguages::load_from(temp_storage("does-not-exist"), installed(&["deu", "fra"]));
        assert_eq!(languages.spec(), "deu");

        // No packs found at all: trust the default spec anyway.
        let languages = OcrLanguages::load_from(temp_storage("does-not-exist"), Vec::new());
        assert_eq!(languages.spec(), "spa+eng");
    }

    #[test]
    fn toggle_appends_removes_and_guards() {
        let mut languages = OcrLanguages {
            available: installed(&["deu", "eng", "spa"]),
            ..OcrLanguages::default()
        };
        assert_eq!(languages.spec(), "spa+eng");

        // Enabling appends at the lowest priority.
        languages.toggle("deu").unwrap();
        assert_eq!(languages.spec(), "spa+eng+deu");

        // Disabling removes in place.
        languages.toggle("eng").unwrap();
        assert_eq!(languages.spec(), "spa+deu");

        // Unknown codes are ignored while availability is known.
        languages.toggle("rus").unwrap();
        assert_eq!(languages.spec(), "spa+deu");

        // The last language cannot be removed.
        languages.toggle("spa").unwrap();
        languages.toggle("deu").unwrap();
        assert_eq!(languages.spec(), "deu");
        languages.toggle("deu").unwrap();
        assert_eq!(languages.spec(), "deu");
        assert!(languages.is_selected("deu"));
    }

    #[test]
    fn saves_and_reloads_priority_order() {
        let storage = temp_storage("roundtrip");
        let _ = std::fs::remove_file(&storage);

        let mut languages =
            OcrLanguages::load_from(storage.clone(), installed(&["deu", "eng", "spa"]));
        languages.toggle("deu").unwrap();
        languages.toggle("spa").unwrap(); // now eng+deu

        let reloaded = OcrLanguages::load_from(storage.clone(), installed(&["deu", "eng", "spa"]));
        assert_eq!(reloaded.spec(), "eng+deu");
        std::fs::remove_file(storage).unwrap();
    }

    #[test]
    fn stale_and_duplicate_stored_codes_are_dropped_on_load() {
        let storage = temp_storage("stale");
        std::fs::write(&storage, "spa\njpn\nspa\n").unwrap();

        // jpn's pack is gone and spa is duplicated: one spa survives.
        let languages = OcrLanguages::load_from(storage.clone(), installed(&["eng", "spa"]));
        assert_eq!(languages.spec(), "spa");
        std::fs::remove_file(storage).unwrap();
    }
}
