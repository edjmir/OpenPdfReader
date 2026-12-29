//! The typefaces a text box can be written in, and how text is laid out in
//! them.
//!
//! Layout is public and shared: the app previews a box with the very lines,
//! line pitch and height the writer uses, whatever the font.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;

use pdf_core::FontStyle;

use crate::free_text::{helvetica_advance, FREE_TEXT_PADDING};
use crate::system_font::{self, SystemFont};

/// Helvetica's ascender and descender (AFM), and the usual pitch between
/// baselines, in ems.
const HELVETICA_ASCENT: f64 = 0.718;
const HELVETICA_DESCENT: f64 = 0.207;
const LEADING: f64 = 1.2;

/// Widest line pitch, in ems: some fonts (symbols, stacked scripts) declare
/// absurd vertical metrics.
const MAX_LEADING: f64 = 2.0;

/// Fontconfig's weight for "Regular".
const REGULAR_WEIGHT: f64 = 80.0;

/// Fontconfig's weights that count as bold: SemiBold to Black, and "Bold".
const BOLD_WEIGHTS: std::ops::RangeInclusive<f64> = 180.0..=210.0;
const BOLD_WEIGHT: f64 = 200.0;

/// How far from its family's regular an italic or a bold may be: an italic
/// is of the same weight, a bold clearly heavier.
const SAME_WEIGHT: f64 = 20.0;
const HEAVIER: f64 = 60.0;

/// One face of an installed family.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FaceFile {
    path: PathBuf,
    postscript_name: String,
    /// The weight to use a variable font at, when not its default one.
    weight: Option<u16>,
}

/// A font family installed on this computer that text boxes can embed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledFont {
    pub family: String,
    regular: FaceFile,
    bold: Option<FaceFile>,
    italic: Option<FaceFile>,
    bold_italic: Option<FaceFile>,
}

impl InstalledFont {
    fn face(&self, style: FontStyle) -> Option<&FaceFile> {
        match (style.bold, style.italic) {
            (false, false) => Some(&self.regular),
            (true, false) => self.bold.as_ref(),
            (false, true) => self.italic.as_ref(),
            (true, true) => self.bold_italic.as_ref(),
        }
    }
}

/// The installed families a text box can be written in, sorted by name:
/// those whose upright regular face is a TrueType font. Empty when
/// fontconfig's `fc-list` is not available — Helvetica needs no file.
pub fn installed_fonts() -> Vec<InstalledFont> {
    Command::new("fc-list")
        .arg("--format=%{family[0]}\t%{index}\t%{variable}\t%{fontformat}\t%{color}\t%{slant}\t%{weight}\t%{width}\t%{postscriptname[0]}\t%{file}\n")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| parse_font_list(&String::from_utf8_lossy(&output.stdout)))
        .unwrap_or_default()
}

/// One line of `fc-list`'s answer.
struct ListedFace<'a> {
    path: &'a str,
    postscript_name: &'a str,
    index: u32,
    true_type: bool,
    upright: bool,
    weight: f64,
    width: f64,
}

impl ListedFace<'_> {
    /// Whether the file draws this very face by default. A non-zero index is
    /// a later face of a collection, or a variable font's named instance.
    fn is_default(&self) -> bool {
        self.true_type && self.index == 0
    }

    fn file(&self, weight: Option<u16>) -> FaceFile {
        FaceFile {
            path: PathBuf::from(self.path),
            postscript_name: self.postscript_name.to_owned(),
            weight,
        }
    }
}

/// Groups `fc-list`'s answer into families: the upright face nearest to the
/// regular weight and width, and the bold and italic ones that go with it. A
/// family whose regular cannot be embedded is left out, rather than offered
/// in its Thin or Black.
fn parse_font_list(listing: &str) -> Vec<InstalledFont> {
    let mut families: HashMap<&str, Vec<ListedFace>> = HashMap::new();
    for line in listing.lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        let [family, index, variable, format, color, slant, weight, width, postscript_name, path] =
            fields[..]
        else {
            continue;
        };
        // The name has to survive a round trip through the annotation's
        // style string; no real family uses these characters.
        let nameable = !family.is_empty() && !family.contains(['\'', '"', ';', ',', '\\']);
        // The variable entry repeats the named instances listed beside it.
        if !nameable || variable == "True" {
            continue;
        }
        let Ok(index) = index.parse() else { continue };
        let number = |text: &str, default: f64| text.parse::<f64>().unwrap_or(default);
        families.entry(family).or_default().push(ListedFace {
            path,
            postscript_name,
            index,
            true_type: format == "TrueType" && color != "True",
            upright: slant == "0",
            weight: number(weight, REGULAR_WEIGHT),
            width: number(width, 100.0),
        });
    }

    let mut fonts: Vec<InstalledFont> = families
        .into_iter()
        .filter_map(|(family, faces)| {
            let distance = |face: &ListedFace| {
                (face.weight - REGULAR_WEIGHT).abs() + (face.width - 100.0).abs()
            };
            let regular = faces.iter().filter(|face| face.upright).min_by(|one, other| {
                distance(one)
                    .total_cmp(&distance(other))
                    .then(other.is_default().cmp(&one.is_default()))
            })?;
            if !regular.is_default() {
                return None;
            }
            let italic = faces
                .iter()
                .filter(|face| {
                    !face.upright
                        && face.is_default()
                        && face.width == regular.width
                        && (face.weight - regular.weight).abs() <= SAME_WEIGHT
                })
                .min_by(|one, other| {
                    let away = |face: &ListedFace| (face.weight - regular.weight).abs();
                    away(one).total_cmp(&away(other))
                });
            Some(InstalledFont {
                family: family.to_owned(),
                regular: regular.file(None),
                bold: bold_of(regular, &faces),
                italic: italic.map(|face| face.file(None)),
                bold_italic: italic.and_then(|italic| bold_of(italic, &faces)),
            })
        })
        .collect();
    fonts.sort_by_key(|font| (font.family.to_lowercase(), font.family.clone()));
    fonts
}

/// The bold of `face` among its family's `faces`: a file of its own, or the
/// same variable file further along its weight axis.
fn bold_of(face: &ListedFace, faces: &[ListedFace]) -> Option<FaceFile> {
    // Fontconfig keeps the instance of a variable font in the high half.
    let instance = |bold: &ListedFace| {
        bold.path == face.path && bold.index > 0xFFFF && bold.index & 0xFFFF == 0
    };
    faces
        .iter()
        .filter(|bold| {
            bold.upright == face.upright
                && bold.true_type
                && bold.width == face.width
                && BOLD_WEIGHTS.contains(&bold.weight)
                && bold.weight >= face.weight + HEAVIER
                && (bold.index == 0 || instance(bold))
        })
        .min_by(|one, other| {
            let away = |bold: &ListedFace| (bold.weight - BOLD_WEIGHT).abs();
            away(one).total_cmp(&away(other)).then(one.index.cmp(&other.index))
        })
        .map(|bold| {
            // Fontconfig's scale to the font's own (OpenType) one.
            let weight = match bold.weight {
                weight if weight < 190.0 => 600,
                weight if weight < 203.0 => 700,
                weight if weight < 208.0 => 800,
                _ => 900,
            };
            bold.file((bold.index != 0).then_some(weight))
        })
}

/// A typeface ready to lay text out: built-in Helvetica, or an installed
/// font. Cheap to clone.
#[derive(Clone)]
pub struct TextFace {
    /// `None` for Helvetica, which every viewer has.
    installed: Option<Arc<SystemFont>>,
    style: FontStyle,
}

impl TextFace {
    /// The base-14 Helvetica: never embedded, limited to Western European
    /// characters.
    pub fn built_in(style: FontStyle) -> Self {
        Self { installed: None, style }
    }

    /// Reads an installed font in one of its styles. `None` when the family
    /// has no such face, when it cannot be embedded after all (no outlines,
    /// or a licence that forbids it) or its file is gone.
    pub fn load(font: &InstalledFont, style: FontStyle) -> Option<Self> {
        let face = font.face(style)?;
        let font = system_font::load_file(&face.path, &face.postscript_name, face.weight)?;
        Some(Self { installed: Some(Arc::new(font)), style })
    }

    pub(crate) fn style(&self) -> FontStyle {
        self.style
    }

    /// The font file behind it; `None` for Helvetica.
    pub(crate) fn system_font(&self) -> Option<&Arc<SystemFont>> {
        self.installed.as_ref()
    }

    /// Whether every character of `text` can be drawn (line breaks and tabs
    /// count: they are layout, not glyphs).
    pub fn supports(&self, text: &str) -> bool {
        self.unsupported(text).is_empty()
    }

    /// The characters of `text` that cannot be drawn, once each.
    pub fn unsupported(&self, text: &str) -> Vec<char> {
        let advances = self.advances(text);
        let mut missing: Vec<char> = text
            .chars()
            .filter(|character| {
                !matches!(character, '\n' | '\r' | '\t') && !advances.contains_key(character)
            })
            .collect();
        missing.sort_unstable();
        missing.dedup();
        missing
    }

    /// The advance, in thousandths of an em, of each distinct character of
    /// `text` this face can draw.
    fn advances(&self, text: &str) -> HashMap<char, f64> {
        let mut characters: Vec<char> = text.chars().chain([' ']).collect();
        characters.sort_unstable();
        characters.dedup();
        match &self.installed {
            None => characters
                .into_iter()
                .filter_map(|character| Some((character, helvetica_advance(character, self.style.bold)?)))
                .collect(),
            Some(font) => {
                characters.retain(|&character| !needs_shaping(character));
                system_font::advances(font, &characters)
            }
        }
    }

    /// Ascender and descender (both positive), in ems.
    pub(crate) fn extents(&self) -> (f64, f64) {
        match &self.installed {
            None => (HELVETICA_ASCENT, HELVETICA_DESCENT),
            Some(font) => (font.ascent as f64 / 1000.0, -font.descent as f64 / 1000.0),
        }
    }

    /// Distance between consecutive baselines, in points: 1.2 × the size,
    /// more for a font whose lines would collide at that.
    pub fn leading(&self, font_size: f64) -> f64 {
        let (ascent, descent) = self.extents();
        font_size * (ascent + descent).clamp(LEADING, MAX_LEADING)
    }

    /// Height a box needs to show `line_count` lines, padding included.
    pub fn height(&self, line_count: usize, font_size: f64) -> f64 {
        line_count.max(1) as f64 * self.leading(font_size) + 2.0 * FREE_TEXT_PADDING
    }

    /// Breaks `text` into the lines a box `box_width` points wide shows at
    /// `font_size`: explicit line breaks are kept, words wrap at spaces, and
    /// a word wider than the box is split rather than left to overflow.
    /// Characters the face cannot draw take no room.
    pub fn wrap(&self, text: &str, font_size: f64, box_width: f64) -> Vec<String> {
        let advances = self.advances(text);
        let width_of = |text: &str| -> f64 {
            let units: f64 = text.chars().filter_map(|character| advances.get(&character)).sum();
            units * font_size / 1000.0
        };
        let available = (box_width - 2.0 * FREE_TEXT_PADDING).max(font_size);
        let mut lines = Vec::new();
        for paragraph in text.replace('\r', "").split('\n') {
            let mut line = String::new();
            for word in paragraph.split([' ', '\t']).filter(|word| !word.is_empty()) {
                let candidate = if line.is_empty() {
                    word.to_owned()
                } else {
                    format!("{line} {word}")
                };
                if width_of(&candidate) <= available {
                    line = candidate;
                    continue;
                }
                if !line.is_empty() {
                    lines.push(std::mem::take(&mut line));
                }
                // The word starts a line of its own; split it while it is
                // wider than the box.
                for character in word.chars() {
                    let mut grown = line.clone();
                    grown.push(character);
                    if !line.is_empty() && width_of(&grown) > available {
                        lines.push(std::mem::replace(&mut line, character.to_string()));
                    } else {
                        line = grown;
                    }
                }
            }
            lines.push(line);
        }
        lines
    }
}

/// Whether drawing `character` right takes a shaping engine — joining,
/// reordering, right-to-left runs, stacked marks. Text is written one glyph
/// per character, which would garble these scripts even in a font that has
/// them, so they are refused instead.
fn needs_shaping(character: char) -> bool {
    matches!(u32::from(character),
        0x0300..=0x036F      // combining marks
        | 0x0590..=0x109F    // Hebrew, Arabic, Indic, Thai … Myanmar
        | 0x1100..=0x11FF    // conjoining Hangul
        | 0x1700..=0x18AF    // Philippine scripts, Khmer, Mongolian
        | 0x1900..=0x1CFF    // Limbu … Vedic
        | 0x1DC0..=0x1DFF    // combining marks
        | 0x200B..=0x200F | 0x2028..=0x202E | 0x2060..=0x206F // invisible controls
        | 0x20D0..=0x20FF    // combining marks for symbols
        | 0xA800..=0xABFF    // Syloti … Meetei
        | 0xD7B0..=0xD7FF    // conjoining Hangul
        | 0xFB1D..=0xFDFF | 0xFE00..=0xFE0F | 0xFE20..=0xFE2F | 0xFE70..=0xFEFF
        | 0x10800..=0x11FFF  // historic right-to-left and Indic scripts
        | 0x1E800..=0x1EFFF  // Mende, Adlam, Arabic mathematical
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wrap(text: &str, size: f64, width: f64) -> Vec<String> {
        TextFace::built_in(FontStyle::default()).wrap(text, size, width)
    }

    #[test]
    fn wrapping_breaks_at_spaces_keeps_line_breaks_and_splits_long_words() {
        // "Hello" is 22.78pt at 10pt, a space 2.78pt: two words need 48.34.
        let wide = 48.34 + 2.0 * FREE_TEXT_PADDING + 0.01;
        assert_eq!(wrap("Hello Hello", 10.0, wide), ["Hello Hello"]);
        assert_eq!(wrap("Hello Hello", 10.0, wide - 0.5), ["Hello", "Hello"]);

        // Explicit breaks survive, blank lines included; runs of spaces fold.
        assert_eq!(wrap("one\n\ntwo   three\r\nfour", 10.0, 400.0), ["one", "", "two three", "four"]);
        assert_eq!(wrap("", 10.0, 100.0), [""]);

        // A word wider than the box is split, never left to overflow.
        let lines = wrap("WWWWWWWW", 10.0, 30.0 + 2.0 * FREE_TEXT_PADDING);
        assert_eq!(lines, ["WWW", "WWW", "WW"]);
        // Even an absurdly narrow box makes progress (one glyph per line).
        assert_eq!(wrap("ab", 10.0, 0.0), ["a", "b"]);
    }

    #[test]
    fn height_grows_by_one_leading_per_line() {
        let face = TextFace::built_in(FontStyle::default());
        assert_eq!(face.height(1, 10.0), 12.0 + 2.0 * FREE_TEXT_PADDING);
        assert_eq!(face.height(3, 10.0), 36.0 + 2.0 * FREE_TEXT_PADDING);
        assert_eq!(face.height(0, 10.0), face.height(1, 10.0));
    }

    #[test]
    fn helvetica_reports_what_it_cannot_draw_once_each() {
        let face = TextFace::built_in(FontStyle::default());
        assert!(face.supports("Señor “X”\n\t€"));
        assert_eq!(face.unsupported("aΩbΩ日"), ['Ω', '日']);
    }

    #[test]
    fn the_family_list_keeps_regular_embeddable_faces_only() {
        let listing = "\
Open Sans\t0\tFalse\tTrueType\tFalse\t0\t200\t100\tOpenSans-Bold\t/b.ttf
Open Sans\t0\tFalse\tTrueType\tFalse\t100\t80\t100\tOpenSans-Italic\t/i.ttf
Open Sans\t0\tFalse\tTrueType\tFalse\t0\t80\t100\tOpenSans-Regular\t/r.ttf
Open Sans\t0\tFalse\tTrueType\tFalse\t0\t80\t75\tOpenSans-Condensed\t/c.ttf
adwaita\t0\tTrue\tTrueType\tFalse\t0\t[0 200]\t100\t\t/v.ttf
adwaita\t0\tFalse\tTrueType\tFalse\t0\t80\t100\tAdwaita-Regular\t/v.ttf
Thin First\t0\tFalse\tTrueType\tFalse\t0\t0\t100\tThin\t/t.ttf
Thin First\t262144\tFalse\tTrueType\tFalse\t0\t80\t100\tRegular\t/t.ttf
Latin Modern\t0\tFalse\tCFF\tFalse\t0\t80\t100\tLM\t/lm.otf
Emoji\t0\tFalse\tTrueType\tTrue\t0\t80\t100\tEmoji\t/e.ttf
Odd;Name\t0\tFalse\tTrueType\tFalse\t0\t80\t100\tOdd\t/o.ttf
garbage
";
        let fonts = parse_font_list(listing);
        let found: Vec<(&str, &str)> = fonts
            .iter()
            .map(|font| (font.family.as_str(), font.regular.postscript_name.as_str()))
            .collect();
        assert_eq!(found, [("adwaita", "Adwaita-Regular"), ("Open Sans", "OpenSans-Regular")]);
        // Each style is a face of the family, or nothing.
        let name = |face: &Option<FaceFile>| face.as_ref().map(|face| face.postscript_name.clone());
        assert_eq!(name(&fonts[1].bold).as_deref(), Some("OpenSans-Bold"));
        assert_eq!(name(&fonts[1].italic).as_deref(), Some("OpenSans-Italic"));
        assert_eq!(fonts[1].bold_italic, None);
        assert_eq!((&fonts[0].bold, &fonts[0].italic), (&None, &None));
    }

    #[test]
    fn a_variable_family_takes_its_bold_from_the_same_file() {
        let listing = "\
Var\t0\tFalse\tTrueType\tFalse\t0\t80\t100\tVar-Regular\t/v.ttf
Var\t0\tTrue\tTrueType\tFalse\t0\t[80 210]\t100\t\t/v.ttf
Var\t196608\tFalse\tTrueType\tFalse\t0\t180\t100\tVar-SemiBold\t/v.ttf
Var\t262144\tFalse\tTrueType\tFalse\t0\t200\t100\tVar-Bold\t/v.ttf
Var\t327680\tFalse\tTrueType\tFalse\t100\t200\t100\tVar-BoldSlanted\t/v.ttf
Heavy\t0\tFalse\tTrueType\tFalse\t0\t210\t100\tHeavy\t/h.ttf
Pack\t0\tFalse\tTrueType\tFalse\t0\t80\t100\tPack\t/p.ttc
Pack\t1\tFalse\tTrueType\tFalse\t0\t200\t100\tPack-Bold\t/p.ttc
";
        let fonts = parse_font_list(listing);
        let [heavy, pack, var] = fonts.as_slice() else { panic!("{fonts:?}") };
        let bold = var.bold.as_ref().unwrap();
        assert_eq!((bold.postscript_name.as_str(), bold.weight), ("Var-Bold", Some(700)));
        // Slanted only through an axis: no italic file to start from.
        assert_eq!((&var.italic, &var.bold_italic), (&None, &None));
        // A black-only family has nothing bolder, and a collection's later
        // faces cannot be embedded.
        assert_eq!((&heavy.bold, &pack.bold), (&None, &None));
    }

    #[test]
    fn scripts_that_need_shaping_are_refused() {
        for character in ['ع', 'ש', 'ह', 'ไ', '\u{301}', '\u{200f}'] {
            assert!(needs_shaping(character), "{character:?}");
        }
        for character in ['a', 'ñ', 'Ω', 'Ж', '日', '한', '…', '😀'] {
            assert!(!needs_shaping(character), "{character:?}");
        }
    }
}
