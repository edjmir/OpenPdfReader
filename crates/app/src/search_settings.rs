//! Persisted search match options (match case, whole words, accents).
//!
//! Same storage policies as `markup_settings.rs`: `<key>\t<value>` lines in
//! a plain text file, written atomically (temp + rename); a failed write
//! never blocks the app (the in-memory change survives).

use std::fs;
use std::io;
use std::path::PathBuf;

use pdf_core::SearchOptions;

const MATCH_CASE_KEY: &str = "match-case";
const WHOLE_WORDS_KEY: &str = "whole-words";
const IGNORE_ACCENTS_KEY: &str = "ignore-accents";

/// The match options every search runs with, kept across sessions.
#[derive(Default)]
pub struct SearchSettings {
    options: SearchOptions,
    /// `None` (tests): in-memory only.
    storage: Option<PathBuf>,
}

impl SearchSettings {
    /// Loads from the platform config dir
    /// (`<config>/openpdfreader/search-settings`).
    pub fn load_default() -> Self {
        match dirs::config_dir() {
            Some(config) => Self::load_from(config.join("openpdfreader").join("search-settings")),
            None => Self::default(),
        }
    }

    /// Loads the options from `storage`; a missing file (first run), an
    /// unknown key or a malformed value leaves that option off.
    pub fn load_from(storage: PathBuf) -> Self {
        let mut options = SearchOptions::default();
        for line in fs::read_to_string(&storage).unwrap_or_default().lines() {
            let Some((key, value)) = line.split_once('\t') else {
                continue;
            };
            let enabled = value.trim() == "true";
            match key {
                MATCH_CASE_KEY => options.match_case = enabled,
                WHOLE_WORDS_KEY => options.whole_words = enabled,
                IGNORE_ACCENTS_KEY => options.ignore_accents = enabled,
                _ => {}
            }
        }
        Self {
            options,
            storage: Some(storage),
        }
    }

    pub fn options(&self) -> SearchOptions {
        self.options
    }

    /// Makes searches run with `options` from now on and persists them.
    pub fn set_options(&mut self, options: SearchOptions) -> io::Result<()> {
        if options == self.options {
            return Ok(());
        }
        self.options = options;
        self.save()
    }

    fn save(&self) -> io::Result<()> {
        let Some(storage) = &self.storage else {
            return Ok(()); // in-memory only
        };
        if let Some(parent) = storage.parent() {
            fs::create_dir_all(parent)?;
        }
        let contents = format!(
            "{MATCH_CASE_KEY}\t{}\n{WHOLE_WORDS_KEY}\t{}\n{IGNORE_ACCENTS_KEY}\t{}\n",
            self.options.match_case, self.options.whole_words, self.options.ignore_accents
        );
        // Atomic replace: never leave half-written settings behind.
        let temp = storage.with_extension("tmp");
        fs::write(&temp, contents)?;
        fs::rename(&temp, storage)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_storage(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("openpdfreader-search-settings-test-{name}"))
    }

    #[test]
    fn missing_storage_yields_every_option_off() {
        let settings = SearchSettings::load_from(temp_storage("does-not-exist"));
        assert_eq!(settings.options(), SearchOptions::default());
    }

    #[test]
    fn options_survive_a_reload() {
        let storage = temp_storage("reload");
        let _ = fs::remove_file(&storage);
        let options = SearchOptions {
            match_case: true,
            whole_words: false,
            ignore_accents: true,
        };

        let mut settings = SearchSettings::load_from(storage.clone());
        settings.set_options(options).unwrap();

        assert_eq!(SearchSettings::load_from(storage.clone()).options(), options);
        assert!(!storage.with_extension("tmp").exists());
        fs::remove_file(storage).unwrap();
    }

    #[test]
    fn malformed_lines_leave_their_option_off() {
        let storage = temp_storage("malformed");
        fs::write(&storage, "match-case\tmaybe\nnonsense\nfuture\ttrue\nwhole-words\ttrue\n")
            .unwrap();
        let options = SearchSettings::load_from(storage.clone()).options();
        assert_eq!(
            options,
            SearchOptions {
                whole_words: true,
                ..SearchOptions::default()
            }
        );
        fs::remove_file(storage).unwrap();
    }
}
