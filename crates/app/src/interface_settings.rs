//! Persisted choices about the interface: the theme, the language, the side panel, the size
//! of the pages in the organizer and the single-key shortcuts.
//!
//! Same storage policies as `search_settings.rs`: `<key>\t<value>` lines in a
//! plain text file, written atomically (temp + rename); a failed write never
//! blocks the app (the in-memory change survives).

use std::fs;
use std::io;
use std::path::PathBuf;

const THEME_KEY: &str = "theme";
const LANGUAGE_KEY: &str = "language";
const PANEL_KEY: &str = "side-panel";
const PANEL_WIDTH_KEY: &str = "side-panel-width";
const PANEL_TAB_KEY: &str = "side-panel-tab";
const PAGE_SIZE_KEY: &str = "organizer-pages";
const SINGLE_KEYS_KEY: &str = "single-key-shortcuts";
const RESTRICTIONS_KEY: &str = "document-restrictions";

/// Narrowest and widest side panel, in logical pixels.
const PANEL_WIDTHS: std::ops::RangeInclusive<u32> = 180..=400;
/// In the order of the tabs.
const PANEL_TABS: [&str; 3] = ["pages", "contents", "bookmarks"];

/// The side panel as the user left it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SidePanel {
    pub shown: bool,
    pub width: u32,
    /// Position in [`PANEL_TABS`].
    pub tab: u32,
}

impl Default for SidePanel {
    fn default() -> Self {
        Self { shown: true, width: 240, tab: 0 }
    }
}

/// How large the organizer shows the pages.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PageSize {
    Small,
    #[default]
    Medium,
    Large,
}

impl PageSize {
    pub const ALL: [Self; 3] = [Self::Small, Self::Medium, Self::Large];

    fn name(self) -> &'static str {
        match self {
            Self::Small => "small",
            Self::Medium => "medium",
            Self::Large => "large",
        }
    }

    /// Width of a page in the grid, in logical pixels.
    pub fn width(self) -> f64 {
        match self {
            Self::Small => 120.0,
            Self::Medium => 180.0,
            Self::Large => 280.0,
        }
    }
}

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

/// The language of the interface.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LanguageChoice {
    /// The system's, or English when there is no translation for it.
    #[default]
    System,
    English,
    Spanish,
}

impl LanguageChoice {
    /// In the order of the Preferences.
    pub const ALL: [Self; 3] = [Self::System, Self::English, Self::Spanish];

    fn name(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::English => "en",
            Self::Spanish => "es",
        }
    }

    /// The code of the language to show. `locale` is the system's ("es-MX").
    pub fn code(self, locale: Option<&str>) -> &'static str {
        let system = || {
            let language = locale.unwrap_or_default().split(['-', '_', '.', '@']).next().unwrap_or_default();
            if language.eq_ignore_ascii_case("es") { "es" } else { "en" }
        };
        match self {
            Self::System => system(),
            chosen => chosen.name(),
        }
    }
}

pub struct InterfaceSettings {
    theme: ThemeChoice,
    language: LanguageChoice,
    panel: SidePanel,
    page_size: PageSize,
    /// Whether keys without Ctrl or Alt are shortcuts.
    single_keys: bool,
    /// Whether what a document does not allow is refused.
    respect_restrictions: bool,
    /// `None` (tests): in-memory only.
    storage: Option<PathBuf>,
}

impl Default for InterfaceSettings {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::default(),
            language: LanguageChoice::default(),
            panel: SidePanel::default(),
            page_size: PageSize::default(),
            single_keys: true,
            respect_restrictions: true,
            storage: None,
        }
    }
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
        let mut settings = Self { storage: Some(storage.clone()), ..Self::default() };
        let text = fs::read_to_string(&storage).unwrap_or_default();
        for (key, value) in text.lines().filter_map(|line| line.split_once('\t')) {
            let value = value.trim();
            match key {
                THEME_KEY => {
                    if let Some(theme) = ThemeChoice::ALL.into_iter().find(|theme| theme.name() == value) {
                        settings.theme = theme;
                    }
                }
                LANGUAGE_KEY => {
                    if let Some(language) = LanguageChoice::ALL.into_iter().find(|language| language.name() == value) {
                        settings.language = language;
                    }
                }
                PANEL_KEY => settings.panel.shown = value != "hidden",
                PANEL_WIDTH_KEY => {
                    if let Some(width) = value.parse().ok().filter(|width| PANEL_WIDTHS.contains(width)) {
                        settings.panel.width = width;
                    }
                }
                PANEL_TAB_KEY => {
                    if let Some(tab) = (0..).zip(PANEL_TABS).find_map(|(tab, name)| (name == value).then_some(tab)) {
                        settings.panel.tab = tab;
                    }
                }
                PAGE_SIZE_KEY => {
                    if let Some(size) = PageSize::ALL.into_iter().find(|size| size.name() == value) {
                        settings.page_size = size;
                    }
                }
                SINGLE_KEYS_KEY => settings.single_keys = value != "off",
                RESTRICTIONS_KEY => settings.respect_restrictions = value != "off",
                _ => {}
            }
        }
        settings
    }

    pub fn panel(&self) -> SidePanel {
        self.panel
    }

    /// Remembers the side panel.
    pub fn set_panel(&mut self, panel: SidePanel) -> io::Result<()> {
        if panel == self.panel {
            return Ok(());
        }
        self.panel = panel;
        self.save()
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

    pub fn language(&self) -> LanguageChoice {
        self.language
    }

    /// Changes the language and persists it.
    pub fn set_language(&mut self, language: LanguageChoice) -> io::Result<()> {
        if language == self.language {
            return Ok(());
        }
        self.language = language;
        self.save()
    }

    pub fn page_size(&self) -> PageSize {
        self.page_size
    }

    /// Changes how large the organizer shows the pages, and persists it.
    pub fn set_page_size(&mut self, size: PageSize) -> io::Result<()> {
        if size == self.page_size {
            return Ok(());
        }
        self.page_size = size;
        self.save()
    }

    pub fn single_keys(&self) -> bool {
        self.single_keys
    }

    /// Turns the single-key shortcuts on or off, and persists it.
    pub fn set_single_keys(&mut self, on: bool) -> io::Result<()> {
        if on == self.single_keys {
            return Ok(());
        }
        self.single_keys = on;
        self.save()
    }

    pub fn respects_restrictions(&self) -> bool {
        self.respect_restrictions
    }

    /// Whether to refuse what a document does not allow, and persists it.
    pub fn set_respect_restrictions(&mut self, on: bool) -> io::Result<()> {
        if on == self.respect_restrictions {
            return Ok(());
        }
        self.respect_restrictions = on;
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
        let SidePanel { shown, width, tab } = self.panel;
        let tab = PANEL_TABS.get(tab as usize).unwrap_or(&PANEL_TABS[0]);
        fs::write(
            &temp,
            format!(
                "{THEME_KEY}\t{}\n{LANGUAGE_KEY}\t{}\n{PANEL_KEY}\t{}\n{PANEL_WIDTH_KEY}\t{width}\n{PANEL_TAB_KEY}\t{tab}\n{PAGE_SIZE_KEY}\t{}\n{SINGLE_KEYS_KEY}\t{}\n{RESTRICTIONS_KEY}\t{}\n",
                self.theme.name(),
                self.language.name(),
                if shown { "shown" } else { "hidden" },
                self.page_size.name(),
                if self.single_keys { "on" } else { "off" },
                if self.respect_restrictions { "on" } else { "off" },
            ),
        )?;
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
    fn the_size_of_the_pages_survives_a_reload() {
        let storage = temp_storage("page-size");
        let _ = fs::remove_file(&storage);
        let mut settings = InterfaceSettings::load_from(storage.clone());
        assert_eq!(settings.page_size(), PageSize::Medium);
        settings.set_page_size(PageSize::Large).unwrap();
        assert_eq!(InterfaceSettings::load_from(storage.clone()).page_size(), PageSize::Large);
        fs::write(&storage, "organizer-pages\thuge\n").unwrap();
        assert_eq!(InterfaceSettings::load_from(storage.clone()).page_size(), PageSize::Medium);
        fs::remove_file(&storage).unwrap();
    }

    #[test]
    fn single_keys_are_on_until_turned_off_and_that_survives_a_reload() {
        let storage = temp_storage("single-keys");
        let _ = fs::remove_file(&storage);
        let mut settings = InterfaceSettings::load_from(storage.clone());
        assert!(settings.single_keys());
        settings.set_single_keys(false).unwrap();
        assert!(!InterfaceSettings::load_from(storage.clone()).single_keys());
        fs::remove_file(&storage).unwrap();
    }

    #[test]
    fn restrictions_are_respected_until_told_otherwise_and_that_survives_a_reload() {
        let storage = temp_storage("restrictions");
        let _ = fs::remove_file(&storage);
        let mut settings = InterfaceSettings::load_from(storage.clone());
        assert!(settings.respects_restrictions());
        settings.set_respect_restrictions(false).unwrap();
        assert!(!InterfaceSettings::load_from(storage.clone()).respects_restrictions());
        fs::remove_file(&storage).unwrap();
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
    fn the_language_follows_the_system_until_chosen_and_survives_a_reload() {
        for (locale, code) in [
            (Some("es-MX"), "es"), (Some("es"), "es"), (Some("en-US"), "en"),
            (Some("fr-FR"), "en"), (Some("est-EE"), "en"), (Some("C"), "en"), (None, "en"),
        ] {
            assert_eq!(LanguageChoice::System.code(locale), code, "{locale:?}");
        }
        assert_eq!(LanguageChoice::English.code(Some("es-MX")), "en");
        assert_eq!(LanguageChoice::Spanish.code(Some("en-US")), "es");

        let storage = temp_storage("language");
        let _ = fs::remove_file(&storage);
        let mut settings = InterfaceSettings::load_from(storage.clone());
        assert_eq!(settings.language(), LanguageChoice::System);
        settings.set_language(LanguageChoice::Spanish).unwrap();
        assert_eq!(InterfaceSettings::load_from(storage.clone()).language(), LanguageChoice::Spanish);
        fs::remove_file(storage).unwrap();
    }

    #[test]
    fn the_side_panel_stays_as_it_was_left() {
        let storage = temp_storage("panel");
        let _ = fs::remove_file(&storage);
        let mut settings = InterfaceSettings::load_from(storage.clone());
        assert_eq!(settings.panel(), SidePanel { shown: true, width: 240, tab: 0 });
        let left = SidePanel { shown: false, width: 300, tab: 2 };
        settings.set_panel(left).unwrap();
        assert_eq!(InterfaceSettings::load_from(storage.clone()).panel(), left);

        // A width that would not be reachable by dragging is not taken.
        fs::write(&storage, "side-panel-width\t9000\nside-panel-tab\tcontents\n").unwrap();
        let panel = InterfaceSettings::load_from(storage.clone()).panel();
        assert_eq!(panel, SidePanel { shown: true, width: 240, tab: 1 });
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
