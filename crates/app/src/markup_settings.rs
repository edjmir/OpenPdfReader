//! Persisted settings of the annotation tools: which kind of markup the
//! markup tool makes and the colour of each kind, and the size and colour
//! the text-box tool writes in.
//!
//! Same storage policies as `recent.rs` and `ocr_languages.rs`: a plain
//! UTF-8 text file of `<key>\t<value>` lines, written atomically (temp +
//! rename), and a failed write never blocks the app (the in-memory change
//! survives). Unknown keys are ignored on load, so later tools can add
//! their own lines without breaking older builds.

use std::fs;
use std::io;
use std::path::PathBuf;

use pdf_core::{FontStyle, MarkupKind, Rgb};

/// The colours highlights come in, in display order. Light, because a
/// highlight is a band the text must stay readable through. The first is the
/// default — the classic highlighter yellow every earlier version wrote.
pub const HIGHLIGHT_PALETTE: [Rgb; 6] = [
    Rgb::new(0xff, 0xe6, 0x00), // yellow
    Rgb::new(0x7c, 0xe0, 0x6a), // green
    Rgb::new(0x6c, 0xc8, 0xff), // blue
    Rgb::new(0xff, 0x8f, 0xc7), // pink
    Rgb::new(0xff, 0xa9, 0x40), // orange
    Rgb::new(0xc3, 0x9b, 0xff), // purple
];

/// The colours underlines and strike-throughs come in. Saturated, because a
/// thin line in a highlighter pastel disappears on white paper.
pub const LINE_PALETTE: [Rgb; 6] = [
    Rgb::new(0xe5, 0x39, 0x35), // red
    Rgb::new(0x2e, 0x9e, 0x44), // green
    Rgb::new(0x1e, 0x6f, 0xe0), // blue
    Rgb::new(0x20, 0x20, 0x20), // black
    Rgb::new(0xf0, 0x8c, 0x00), // orange
    Rgb::new(0x8e, 0x44, 0xad), // purple
];

/// Every kind, in the order the tool offers them (and the settings store
/// their colours).
pub const MARKUP_KINDS: [MarkupKind; 3] = [
    MarkupKind::Highlight,
    MarkupKind::Underline,
    MarkupKind::StrikeOut,
];

/// The colours `kind` can be made in.
pub fn palette(kind: MarkupKind) -> &'static [Rgb; 6] {
    match kind {
        MarkupKind::Highlight => &HIGHLIGHT_PALETTE,
        MarkupKind::Underline | MarkupKind::StrikeOut => &LINE_PALETTE,
    }
}

/// What a palette colour is called; empty for any other colour.
pub fn color_name(color: Rgb) -> &'static str {
    const HIGHLIGHTS: [&str; 6] = ["Yellow", "Green", "Light blue", "Pink", "Orange", "Lilac"];
    const LINES: [&str; 6] = ["Red", "Green", "Blue", "Black", "Orange", "Purple"];
    let named = |palette: &[Rgb; 6], names: [&'static str; 6]| {
        palette.iter().position(|&known| known == color).map(|index| names[index])
    };
    named(&HIGHLIGHT_PALETTE, HIGHLIGHTS)
        .or_else(|| named(&LINE_PALETTE, LINES))
        .unwrap_or_default()
}

/// The colour `kind` starts in: yellow highlights, green underlines and red
/// strike-throughs — the conventions of desktop readers.
fn default_color(kind: MarkupKind) -> Rgb {
    match kind {
        MarkupKind::Highlight => HIGHLIGHT_PALETTE[0],
        MarkupKind::Underline => LINE_PALETTE[1],
        MarkupKind::StrikeOut => LINE_PALETTE[0],
    }
}

/// Position of `kind` in [`MARKUP_KINDS`] (and in the stored colours).
fn slot(kind: MarkupKind) -> usize {
    match kind {
        MarkupKind::Highlight => 0,
        MarkupKind::Underline => 1,
        MarkupKind::StrikeOut => 2,
    }
}

/// The name `kind` is stored under.
fn kind_name(kind: MarkupKind) -> &'static str {
    match kind {
        MarkupKind::Highlight => "highlight",
        MarkupKind::Underline => "underline",
        MarkupKind::StrikeOut => "strikeout",
    }
}

/// Storage key of the active kind; each colour is `<kind name>-color`.
const KIND_KEY: &str = "markup-kind";

/// The font sizes (points) the text-box tool steps through.
pub const TEXT_SIZES: [u32; 10] = [8, 9, 10, 11, 12, 14, 16, 18, 24, 36];

/// `size` moved `steps` entries along [`TEXT_SIZES`] (negative = smaller),
/// stopping at either end. `size` need not be on the list — a box from
/// another program may be 9.5pt — in which case the first step lands on the
/// next listed size in that direction.
pub fn stepped_text_size(size: f64, steps: i32) -> f64 {
    let mut size = size;
    for _ in 0..steps.unsigned_abs() {
        let next = if steps < 0 {
            TEXT_SIZES.iter().rev().map(|&listed| f64::from(listed)).find(|listed| *listed < size)
        } else {
            TEXT_SIZES.iter().map(|&listed| f64::from(listed)).find(|listed| *listed > size)
        };
        match next {
            Some(next) => size = next,
            None => break,
        }
    }
    size
}

/// The size a text box starts in: 12pt, the size forms are usually set in.
const DEFAULT_TEXT_SIZE: u32 = 12;

/// The colour a text box starts in: black, like the form it fills in.
const DEFAULT_TEXT_COLOR: Rgb = LINE_PALETTE[3];

const TEXT_SIZE_KEY: &str = "textbox-size";
const TEXT_COLOR_KEY: &str = "textbox-color";
const TEXT_FONT_KEY: &str = "textbox-font";
const TEXT_STYLE_KEY: &str = "textbox-style";
const UNDERLINE: &str = "underline";

/// The markup tool's settings. Invariant: each kind's colour is always one
/// of its [`palette`].
pub struct MarkupSettings {
    /// What the markup tool makes when a drag is released.
    kind: MarkupKind,
    /// One colour per kind, indexed by [`slot`].
    colors: [Rgb; 3],
    /// Font size of new text boxes, one of [`TEXT_SIZES`].
    text_size: u32,
    /// Colour of new text boxes, one of [`LINE_PALETTE`].
    text_color: Rgb,
    /// Font family of new text boxes; `None` is the built-in Helvetica. Kept
    /// even while that font is not installed.
    text_font: Option<String>,
    /// Bold / italic of new text boxes. Kept even while the font lacks it.
    text_style: FontStyle,
    text_underline: bool,
    /// `None` (tests): in-memory only.
    storage: Option<PathBuf>,
}

impl Default for MarkupSettings {
    /// In-memory settings with the defaults — what headless states and
    /// tests start from.
    fn default() -> Self {
        Self {
            kind: MarkupKind::Highlight,
            colors: MARKUP_KINDS.map(default_color),
            text_size: DEFAULT_TEXT_SIZE,
            text_color: DEFAULT_TEXT_COLOR,
            text_font: None,
            text_style: FontStyle::default(),
            text_underline: false,
            storage: None,
        }
    }
}

impl MarkupSettings {
    /// Loads from the platform config dir
    /// (`<config>/openpdfreader/markup-settings`).
    pub fn load_default() -> Self {
        match dirs::config_dir() {
            Some(config) => Self::load_from(config.join("openpdfreader").join("markup-settings")),
            None => Self::default(),
        }
    }

    /// Loads the settings from `storage`. Each line is taken on its own: a
    /// missing file (first run), a malformed line, an unknown kind or a
    /// colour that is not in its kind's palette (hand-edited, or dropped
    /// from a later palette) leaves that one setting at its default.
    pub fn load_from(storage: PathBuf) -> Self {
        let mut settings = Self {
            storage: Some(storage.clone()),
            ..Self::default()
        };
        let contents = fs::read_to_string(&storage).unwrap_or_default();
        for line in contents.lines() {
            let Some((key, value)) = line.split_once('\t') else {
                continue;
            };
            let value = value.trim();
            if key == KIND_KEY {
                if let Some(&kind) = MARKUP_KINDS.iter().find(|&&kind| kind_name(kind) == value) {
                    settings.kind = kind;
                }
                continue;
            }
            if key == TEXT_SIZE_KEY {
                if let Some(size) = value.parse().ok().filter(|size| TEXT_SIZES.contains(size)) {
                    settings.text_size = size;
                }
                continue;
            }
            if key == TEXT_COLOR_KEY {
                if let Some(color) = Rgb::from_hex(value).filter(|color| LINE_PALETTE.contains(color)) {
                    settings.text_color = color;
                }
                continue;
            }
            if key == TEXT_FONT_KEY {
                settings.text_font = (!value.is_empty()).then(|| value.to_owned());
                continue;
            }
            if key == TEXT_STYLE_KEY {
                let has = |name| value.split(' ').any(|word| word == name);
                settings.text_style = FontStyle { bold: has("bold"), italic: has("italic") };
                settings.text_underline = has(UNDERLINE);
                continue;
            }
            for kind in MARKUP_KINDS {
                if key.strip_suffix("-color") != Some(kind_name(kind)) {
                    continue;
                }
                if let Some(color) = Rgb::from_hex(value).filter(|color| palette(kind).contains(color)) {
                    settings.colors[slot(kind)] = color;
                }
            }
        }
        settings
    }

    /// What the markup tool makes.
    pub fn kind(&self) -> MarkupKind {
        self.kind
    }

    /// Makes the tool produce `kind` from now on and persists it.
    pub fn set_kind(&mut self, kind: MarkupKind) -> io::Result<()> {
        if kind == self.kind {
            return Ok(());
        }
        self.kind = kind;
        self.save()
    }

    /// The colour new markups of `kind` are made in.
    pub fn color(&self, kind: MarkupKind) -> Rgb {
        self.colors[slot(kind)]
    }

    /// Position of `kind`'s colour in its [`palette`].
    pub fn color_index(&self, kind: MarkupKind) -> usize {
        palette(kind)
            .iter()
            .position(|&color| color == self.color(kind))
            .unwrap_or(0)
    }

    /// Picks the colour at `index` of `kind`'s palette and persists it. An
    /// index past the palette is ignored.
    pub fn set_color_index(&mut self, kind: MarkupKind, index: usize) -> io::Result<()> {
        let Some(&color) = palette(kind).get(index) else {
            return Ok(());
        };
        if color == self.color(kind) {
            return Ok(());
        }
        self.colors[slot(kind)] = color;
        self.save()
    }

    /// Font size (points) new text boxes are written in.
    pub fn text_size(&self) -> u32 {
        self.text_size
    }

    /// Moves the text size `steps` entries along [`TEXT_SIZES`] (negative =
    /// smaller), stopping at either end, and persists it.
    pub fn step_text_size(&mut self, steps: i32) -> io::Result<()> {
        let stepped = stepped_text_size(f64::from(self.text_size), steps) as u32;
        if stepped == self.text_size {
            return Ok(());
        }
        self.text_size = stepped;
        self.save()
    }

    /// Colour new text boxes are written in.
    pub fn text_color(&self) -> Rgb {
        self.text_color
    }

    /// Picks the text colour at `index` of [`LINE_PALETTE`] and persists
    /// it. An index past the palette is ignored.
    pub fn set_text_color_index(&mut self, index: usize) -> io::Result<()> {
        let Some(&color) = LINE_PALETTE.get(index) else {
            return Ok(());
        };
        if color == self.text_color {
            return Ok(());
        }
        self.text_color = color;
        self.save()
    }

    /// Font family new text boxes are written in (`None`: Helvetica).
    pub fn text_font(&self) -> Option<&str> {
        self.text_font.as_deref()
    }

    /// Picks the text font and persists it.
    pub fn set_text_font(&mut self, font: Option<String>) -> io::Result<()> {
        if font == self.text_font {
            return Ok(());
        }
        self.text_font = font;
        self.save()
    }

    /// Bold / italic new text boxes are written in.
    pub fn text_style(&self) -> FontStyle {
        self.text_style
    }

    /// Picks the text style and persists it.
    pub fn set_text_style(&mut self, style: FontStyle) -> io::Result<()> {
        if style == self.text_style {
            return Ok(());
        }
        self.text_style = style;
        self.save()
    }

    /// Whether new text boxes are underlined.
    pub fn text_underline(&self) -> bool {
        self.text_underline
    }

    /// Picks whether new text boxes are underlined and persists it.
    pub fn set_text_underline(&mut self, underline: bool) -> io::Result<()> {
        if underline == self.text_underline {
            return Ok(());
        }
        self.text_underline = underline;
        self.save()
    }

    fn save(&self) -> io::Result<()> {
        let Some(storage) = &self.storage else {
            return Ok(()); // in-memory only
        };
        if let Some(parent) = storage.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut contents = format!("{KIND_KEY}\t{}\n", kind_name(self.kind));
        for kind in MARKUP_KINDS {
            contents.push_str(&format!(
                "{}-color\t{}\n",
                kind_name(kind),
                self.color(kind).to_hex()
            ));
        }
        contents.push_str(&format!("{TEXT_SIZE_KEY}\t{}\n", self.text_size));
        contents.push_str(&format!("{TEXT_COLOR_KEY}\t{}\n", self.text_color.to_hex()));
        if let Some(font) = &self.text_font {
            contents.push_str(&format!("{TEXT_FONT_KEY}\t{font}\n"));
        }
        let words = [
            (self.text_style.bold, "bold"),
            (self.text_style.italic, "italic"),
            (self.text_underline, UNDERLINE),
        ];
        let words: Vec<&str> = words.into_iter().filter(|(on, _)| *on).map(|(_, word)| word).collect();
        if !words.is_empty() {
            contents.push_str(&format!("{TEXT_STYLE_KEY}\t{}\n", words.join(" ")));
        }
        // Atomic replace: never leave half-written settings behind.
        let temp = storage.with_extension("tmp");
        fs::write(&temp, contents)?;
        fs::rename(&temp, storage)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HIGHLIGHT: MarkupKind = MarkupKind::Highlight;
    const UNDERLINE: MarkupKind = MarkupKind::Underline;
    const STRIKE_OUT: MarkupKind = MarkupKind::StrikeOut;

    fn temp_storage(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("openpdfreader-markup-settings-test-{name}"))
    }

    #[test]
    fn missing_storage_yields_the_defaults() {
        let settings = MarkupSettings::load_from(temp_storage("does-not-exist"));
        assert_eq!(settings.kind(), HIGHLIGHT);
        assert_eq!(settings.color(HIGHLIGHT), HIGHLIGHT_PALETTE[0]);
        assert_eq!(settings.color_index(HIGHLIGHT), 0);
        assert_eq!(settings.color(UNDERLINE), LINE_PALETTE[1]);
        assert_eq!(settings.color(STRIKE_OUT), LINE_PALETTE[0]);
    }

    #[test]
    fn kind_and_per_kind_colours_survive_a_reload() {
        let storage = temp_storage("reload");
        let _ = fs::remove_file(&storage);

        let mut settings = MarkupSettings::load_from(storage.clone());
        settings.set_color_index(HIGHLIGHT, 3).unwrap();
        settings.set_color_index(UNDERLINE, 2).unwrap();
        settings.set_kind(STRIKE_OUT).unwrap();

        let reloaded = MarkupSettings::load_from(storage.clone());
        assert_eq!(reloaded.kind(), STRIKE_OUT);
        assert_eq!(reloaded.color(HIGHLIGHT), HIGHLIGHT_PALETTE[3]);
        assert_eq!(reloaded.color_index(UNDERLINE), 2);
        // Untouched kinds keep their default; one kind's pick never leaks
        // into another's.
        assert_eq!(reloaded.color(STRIKE_OUT), LINE_PALETTE[0]);
        // The atomic write leaves no temp file behind.
        assert!(!storage.with_extension("tmp").exists());

        fs::remove_file(storage).unwrap();
    }

    #[test]
    fn an_index_past_the_palette_is_ignored() {
        let mut settings = MarkupSettings::default();
        settings.set_color_index(HIGHLIGHT, 2).unwrap();
        settings.set_color_index(HIGHLIGHT, HIGHLIGHT_PALETTE.len()).unwrap();
        assert_eq!(settings.color_index(HIGHLIGHT), 2);
    }

    #[test]
    fn malformed_or_off_palette_storage_falls_back_to_the_default() {
        for (name, contents) in [
            ("garbage", "not a settings file\n"),
            ("bad-hex", "highlight-color\t#zzzzzz\n"),
            ("off-palette", "highlight-color\t#123456\n"),
            // A highlighter pastel is not a line colour.
            ("wrong-palette", "underline-color\t#ffe600\n"),
            ("bad-kind", "markup-kind\tsquiggle\n"),
        ] {
            let storage = temp_storage(name);
            fs::write(&storage, contents).unwrap();
            let settings = MarkupSettings::load_from(storage.clone());
            assert_eq!(settings.kind(), HIGHLIGHT, "{name}");
            assert_eq!(settings.color(HIGHLIGHT), HIGHLIGHT_PALETTE[0], "{name}");
            assert_eq!(settings.color(UNDERLINE), LINE_PALETTE[1], "{name}");
            fs::remove_file(storage).unwrap();
        }
    }

    #[test]
    fn text_box_size_and_colour_step_persist_and_validate() {
        let storage = temp_storage("textbox");
        let _ = fs::remove_file(&storage);

        let mut settings = MarkupSettings::load_from(storage.clone());
        assert_eq!(settings.text_size(), 12);
        assert_eq!(settings.text_color(), LINE_PALETTE[3]);
        settings.step_text_size(1).unwrap();
        assert_eq!(settings.text_size(), 14);
        settings.step_text_size(-3).unwrap();
        assert_eq!(settings.text_size(), 10);
        // Both ends hold.
        settings.step_text_size(-99).unwrap();
        assert_eq!(settings.text_size(), 8);
        settings.step_text_size(99).unwrap();
        assert_eq!(settings.text_size(), 36);
        settings.set_text_color_index(2).unwrap();
        settings.set_text_color_index(LINE_PALETTE.len()).unwrap();

        let reloaded = MarkupSettings::load_from(storage.clone());
        assert_eq!(reloaded.text_size(), 36);
        assert_eq!(reloaded.text_color(), LINE_PALETTE[2]);
        // The markup settings share the file and are not disturbed.
        assert_eq!(reloaded.kind(), HIGHLIGHT);

        // A size off the list or a pastel text colour is not trusted.
        fs::write(&storage, "textbox-size\t13\ntextbox-color\t#ffe600\n").unwrap();
        let odd = MarkupSettings::load_from(storage.clone());
        assert_eq!(odd.text_size(), 12);
        assert_eq!(odd.text_color(), LINE_PALETTE[3]);
        fs::remove_file(storage).unwrap();
    }

    #[test]
    fn stepping_works_from_sizes_that_are_not_on_the_list() {
        assert_eq!(stepped_text_size(12.0, 1), 14.0);
        assert_eq!(stepped_text_size(12.0, -2), 10.0);
        // 9.5pt (another program's box): up to 10, down to 9.
        assert_eq!(stepped_text_size(9.5, 1), 10.0);
        assert_eq!(stepped_text_size(9.5, -1), 9.0);
        // Past either end nothing moves — even from outside the range.
        assert_eq!(stepped_text_size(36.0, 3), 36.0);
        assert_eq!(stepped_text_size(8.0, -1), 8.0);
        assert_eq!(stepped_text_size(72.0, 1), 72.0);
        assert_eq!(stepped_text_size(72.0, -1), 36.0);
        assert_eq!(stepped_text_size(12.0, 0), 12.0);
    }

    #[test]
    fn unknown_keys_are_skipped_and_step_one_files_still_load() {
        // What the first version of this file looked like, plus a line from
        // some future tool.
        let storage = temp_storage("unknown-keys");
        fs::write(&storage, "future-setting\t42\nhighlight-color\t#6cc8ff\n").unwrap();
        let settings = MarkupSettings::load_from(storage.clone());
        assert_eq!(settings.color(HIGHLIGHT), HIGHLIGHT_PALETTE[2]);
        assert_eq!(settings.kind(), HIGHLIGHT);
        fs::remove_file(storage).unwrap();
    }

    #[test]
    fn the_text_font_persists_and_helvetica_is_the_default() {
        let storage = std::env::temp_dir()
            .join(format!("openpdfreader-text-font-{}", std::process::id()));
        let _ = fs::remove_file(&storage);
        let mut settings = MarkupSettings::load_from(storage.clone());
        assert_eq!(settings.text_font(), None);
        settings.set_text_font(Some("Open Sans".to_owned())).unwrap();
        assert_eq!(MarkupSettings::load_from(storage.clone()).text_font(), Some("Open Sans"));
        for (bold, italic) in [(true, true), (false, true), (true, false), (false, false)] {
            let style = FontStyle { bold, italic };
            settings.set_text_style(style).unwrap();
            assert_eq!(MarkupSettings::load_from(storage.clone()).text_style(), style);
        }
        for underline in [true, false] {
            settings.set_text_underline(underline).unwrap();
            assert_eq!(MarkupSettings::load_from(storage.clone()).text_underline(), underline);
        }
        settings.set_text_font(None).unwrap();
        assert_eq!(MarkupSettings::load_from(storage.clone()).text_font(), None);
        fs::remove_file(storage).unwrap();
    }
}
