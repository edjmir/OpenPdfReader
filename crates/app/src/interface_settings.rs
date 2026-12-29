//! Persisted look of the interface: the theme.
//!
//! Same storage policies as `search_settings.rs`: `<key>\t<value>` lines in a
//! plain text file, written atomically (temp + rename); a failed write never
//! blocks the app (the in-memory change survives).

use std::fs;
use std::io;
use std::path::PathBuf;

const THEME_KEY: &str = "theme";

/// Which colours the interface uses. Documents look the same in all of them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ThemeChoice {
    /// Whatever the desktop is set to.
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeChoice {
    /// In the order of the View menu.
    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    fn name(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

#[derive(Default)]
pub struct InterfaceSettings {
    theme: ThemeChoice,
    /// `None` (tests): in-memory only.
    storage: Option<PathBuf>,
}

impl InterfaceSettings {
    /// Loads from the platform config dir
    /// (`<config>/openpdfreader/interface-settings`).
    pub fn load_default() -> Self {
        match dirs::config_dir() {
            Some(config) => Self::load_from(config.join("openpdfreader").join("interface-settings")),
            None => Self::default(),
        }
    }

    /// Loads from `storage`; a missing file, an unknown key or a malformed
    /// value leaves the default.
    pub fn load_from(storage: PathBuf) -> Self {
        let theme = fs::read_to_string(&storage)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .filter(|&(key, _)| key == THEME_KEY)
            .find_map(|(_, value)| {
                ThemeChoice::ALL.into_iter().find(|theme| theme.name() == value.trim())
            })
            .unwrap_or_default();
        Self {
            theme,
            storage: Some(storage),
        }
    }

    pub fn theme(&self) -> ThemeChoice {
        self.theme
    }

    /// Changes the theme and persists it.
    pub fn set_theme(&mut self, theme: ThemeChoice) -> io::Result<()> {
        if theme == self.theme {
            return Ok(());
        }
        self.theme = theme;
        self.save()
    }

    fn save(&self) -> io::Result<()> {
        let Some(storage) = &self.storage else {
            return Ok(()); // in-memory only
        };
        if let Some(parent) = storage.parent() {
            fs::create_dir_all(parent)?;
        }
        // Atomic replace: never leave half-written settings behind.
        let temp = storage.with_extension("tmp");
        fs::write(&temp, format!("{THEME_KEY}\t{}\n", self.theme.name()))?;
        fs::rename(&temp, storage)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_storage(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("openpdfreader-interface-settings-test-{name}"))
    }

    #[test]
    fn the_theme_follows_the_system_until_chosen_and_survives_a_reload() {
        let storage = temp_storage("reload");
        let _ = fs::remove_file(&storage);
        let mut settings = InterfaceSettings::load_from(storage.clone());
        assert_eq!(settings.theme(), ThemeChoice::System);
        settings.set_theme(ThemeChoice::Dark).unwrap();
        assert_eq!(InterfaceSettings::load_from(storage.clone()).theme(), ThemeChoice::Dark);
        assert!(!storage.with_extension("tmp").exists());
        fs::remove_file(storage).unwrap();
    }

    #[test]
    fn a_malformed_file_leaves_the_default() {
        let storage = temp_storage("malformed");
        fs::write(&storage, "nonsense\ntheme\tpurple\nfuture\tdark\n").unwrap();
        assert_eq!(InterfaceSettings::load_from(storage.clone()).theme(), ThemeChoice::System);
        fs::remove_file(storage).unwrap();
    }
}
