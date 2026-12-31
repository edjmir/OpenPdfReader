//! Which font a new word is drawn with when the one it replaces lacks some of
//! its letters. In order: the same font embedded again in the document with
//! those letters ([`embedded_again`]); the same one installed; one known to be
//! its equal, as Latin Modern is of Computer Modern ([`equivalents`]); and the
//! installed one that measures the most alike ([`FontLook::difference`]).
//!
//! **No PDF is written here**: [`crate::substitute_font`] embeds what is chosen.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use lopdf::{Document, ObjectId};

use crate::font_facts::{is_embedded, FontFacts};
use crate::system_font::{normalize, Installed, Outline, SystemFont};

/// Files over this size are not measured: they are of Chinese or Japanese, and
/// reading them all takes seconds.
const LARGEST_FILE: u64 = 4_000_000;

/// The name of a font without what programs add to it.
pub(crate) fn plain_name(base_font: &str) -> &str {
    let name = match base_font.split_once('+') {
        Some((tag, rest)) if tag.len() == 6 && tag.bytes().all(|byte| byte.is_ascii_uppercase()) => rest,
        _ => base_font,
    };
    // XeTeX names the encoding too.
    name.strip_suffix("-Identity-H").or_else(|| name.strip_suffix("-Identity-V")).unwrap_or(name)
}

/// What a font looks like, as far as the document tells.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct FontLook {
    pub(crate) serif: Option<bool>,
    pub(crate) fixed: bool,
    pub(crate) italic: bool,
    pub(crate) bold: bool,
    /// The rest in thousandths of an em. How thick an upright stroke is.
    pub(crate) stem: Option<f64>,
    pub(crate) x_height: Option<f64>,
    pub(crate) advances: HashMap<char, f64>,
}

impl FontLook {
    /// Adds what the name of the font says.
    pub(crate) fn named(mut self, base_font: Option<&str>) -> Self {
        let Some(name) = base_font.map(plain_name) else { return self };
        if let Some(tex) = TexFont::parse(name) {
            self.serif = Some(tex.family == TexFamily::Roman);
            self.fixed = tex.family == TexFamily::Mono;
            self.italic = matches!(tex.shape, TexShape::Italic | TexShape::Slanted);
            self.bold = tex.bold;
            return self;
        }
        let name = normalize(name);
        let has = |words: &[&str]| words.iter().any(|word| name.contains(word));
        self.bold |= has(&["bold", "black", "heavy"]);
        self.italic |= has(&["italic", "oblique"]);
        self.fixed |= has(&["mono", "courier", "consolas"]);
        if has(&["sans", "arial", "helvetica", "calibri", "verdana", "tahoma"]) {
            self.serif = Some(false);
        } else if has(&["serif", "times", "roman", "georgia", "garamond", "cambria", "palatino"]) {
            self.serif = Some(true);
        }
        self
    }

    /// How different `font` looks: 0 when all that is known is the same.
    /// `None` if it is of another kind.
    fn difference(&self, font: &SystemFont) -> Option<f64> {
        let outline = Outline::of(font)?;
        if self.serif.is_some() && outline.serif != self.serif {
            return None;
        }
        // Not known to be made for text.
        outline.serif?;
        let apart = |one: Option<f64>, other: Option<f64>| match (one, other) {
            (Some(one), Some(other)) if one > 0.0 => (one - other).abs() / one,
            _ => 0.0,
        };
        let shared: Vec<char> = self.advances.keys().copied().collect();
        let theirs = crate::system_font::advances(font, &shared);
        let (mut gaps, mut whole) = (0.0, 0.0);
        for (character, own) in &self.advances {
            // One without the letters that are there is no text font.
            gaps += (own - theirs.get(character)?).abs();
            whole += own;
        }
        let widths = if whole > 0.0 { gaps / whole } else { 0.0 };
        Some(10.0 * widths + 6.0 * apart(self.x_height, outline.x_height) + 5.0 * apart(self.stem, outline.stem))
    }
}

/// The code of each character of a text in a font, and its width.
pub(crate) type CodedText = Vec<(Vec<u8>, f64)>;

/// The same font, embedded in another place of the document with all of `text`:
/// its object, and the code and the width of each character. A space that it
/// lacks has no code: it is only a distance.
pub(crate) fn embedded_again(document: &Document, base_font: &str, text: &str) -> Option<(ObjectId, CodedText)> {
    let wanted = plain_name(base_font);
    let mut ids: Vec<ObjectId> = document
        .objects
        .iter()
        .filter(|(_, object)| {
            let name = object.as_dict().ok().filter(|font| {
                // (The parts of a composite one have neither.)
                font.has(b"FirstChar") || font.has(b"DescendantFonts")
            });
            let name = name.and_then(|font| font.get(b"BaseFont").ok()?.as_name().ok());
            name.is_some_and(|name| plain_name(&String::from_utf8_lossy(name)) == wanted)
        })
        .map(|(&id, _)| id)
        .collect();
    ids.sort_unstable();
    ids.into_iter().find_map(|id| {
        let font = document.get_dictionary(id).ok()?;
        if !is_embedded(document, font) {
            return None;
        }
        let facts = FontFacts::of(document, font).filter(|facts| facts.reliable)?;
        let glyphs = text
            .chars()
            .map(|character| match facts.encode(character, &HashSet::new()) {
                Some(code) => facts.width(&code).map(|width| (code, width)),
                None => (character == ' ').then(|| (Vec::new(), 0.0)),
            })
            .collect::<Option<Vec<_>>>()?;
        Some((id, glyphs))
    })
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum TexFamily {
    Roman,
    Sans,
    Mono,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum TexShape {
    Upright,
    Italic,
    Slanted,
    Caps,
}

/// A font of the Computer Modern family, whoever drew it again.
#[derive(Debug, Clone, Copy, PartialEq)]
struct TexFont {
    family: TexFamily,
    shape: TexShape,
    bold: bool,
    /// The size it was designed for, which changes how thick and wide it is.
    size: f64,
}

impl TexFont {
    fn parse(name: &str) -> Option<Self> {
        use TexFamily::{Mono, Roman, Sans};
        use TexShape::{Caps, Italic, Slanted, Upright};
        let name = name.to_ascii_lowercase();
        let digits = name.find(|c: char| c.is_ascii_digit()).unwrap_or(name.len());
        let (letters, rest) = name.split_at(digits);
        let number: String = rest.chars().take_while(char::is_ascii_digit).collect();
        let size: Option<f64> = number.parse().ok();
        // CMR17, and SFRM1728 for 17.28.
        let style = match letters {
            "cmr" | "sfrm" => Some((Roman, Upright, false)),
            "cmb" | "cmbx" | "sfbx" | "sfrb" => Some((Roman, Upright, true)),
            "cmti" | "sfti" => Some((Roman, Italic, false)),
            "cmbxti" | "sfbi" => Some((Roman, Italic, true)),
            "cmsl" | "sfsl" => Some((Roman, Slanted, false)),
            "cmbxsl" | "sfbl" => Some((Roman, Slanted, true)),
            "cmcsc" | "sfcc" => Some((Roman, Caps, false)),
            "cmss" | "sfss" => Some((Sans, Upright, false)),
            "cmssbx" | "sfsx" => Some((Sans, Upright, true)),
            "cmssi" | "sfsi" => Some((Sans, Slanted, false)),
            "sfso" => Some((Sans, Slanted, true)),
            "cmtt" | "sftt" => Some((Mono, Upright, false)),
            "cmitt" | "sfit" => Some((Mono, Italic, false)),
            "cmsltt" | "sfst" => Some((Mono, Slanted, false)),
            "cmtcsc" | "sftc" => Some((Mono, Caps, false)),
            _ => None,
        };
        if let Some((family, shape, bold)) = style {
            let size = size?;
            let size = if letters.starts_with("sf") { size / 100.0 } else { size };
            return Some(Self { family, shape, bold, size });
        }
        // LMRoman17-Regular, CMUSerif-BoldItalic, NewCMSans10-Regular.
        let family = [
            ("lmromancaps", Roman), ("lmromanslant", Roman), ("lmroman", Roman), ("lmsans", Sans), ("lmmonocaps", Mono),
            ("lmmonoslant", Mono), ("lmmonolt", Mono), ("lmmono", Mono), ("cmuserif", Roman), ("cmusansserif", Sans),
            ("cmutypewriter", Mono), ("newcmsans", Sans), ("newcmmono", Mono), ("newcm", Roman),
        ]
        .into_iter()
        .find(|(start, _)| {
            name.strip_prefix(start).is_some_and(|rest| rest.is_empty() || rest.starts_with(|c: char| c.is_ascii_digit() || c == '-'))
        })?;
        let slanted = family.0.contains("slant") || name.contains("oblique") || name.contains("slanted");
        let shape = match () {
            () if family.0.contains("caps") => Caps,
            () if slanted => Slanted,
            () if name.contains("italic") => Italic,
            () => Upright,
        };
        Some(Self { family: family.1, shape, bold: name.contains("bold"), size: size.unwrap_or(10.0) })
    }

    /// The PostScript names of its equals, the best first.
    fn names(self) -> Vec<String> {
        use TexFamily::{Mono, Roman, Sans};
        use TexShape::{Caps, Italic, Slanted, Upright};
        // The sizes that Latin Modern was drawn for.
        let (family, style, sizes): (_, _, &[u8]) = match (self.family, self.shape, self.bold) {
            (Roman, Upright, false) => ("LMRoman", "Regular", &[5, 6, 7, 8, 9, 10, 12, 17]),
            (Roman, Upright | Caps, true) => ("LMRoman", "Bold", &[5, 6, 7, 8, 9, 10, 12]),
            (Roman, Italic, false) => ("LMRoman", "Italic", &[7, 8, 9, 10, 12]),
            (Roman, Italic, true) => ("LMRoman", "BoldItalic", &[10]),
            (Roman, Slanted, false) => ("LMRomanSlant", "Regular", &[8, 9, 10, 12, 17]),
            (Roman, Slanted, true) => ("LMRomanSlant", "Bold", &[10]),
            (Roman, Caps, false) => ("LMRomanCaps", "Regular", &[10]),
            (Sans, Upright | Caps, false) => ("LMSans", "Regular", &[8, 9, 10, 12, 17]),
            (Sans, Upright | Caps, true) => ("LMSans", "Bold", &[10]),
            (Sans, _, false) => ("LMSans", "Oblique", &[8, 9, 10, 12, 17]),
            (Sans, _, true) => ("LMSans", "BoldOblique", &[10]),
            (Mono, Upright, false) => ("LMMono", "Regular", &[8, 9, 10, 12]),
            (Mono, Italic, false) => ("LMMono", "Italic", &[10]),
            (Mono, Slanted, false) => ("LMMonoSlant", "Regular", &[10]),
            (Mono, Caps, false) => ("LMMonoCaps", "Regular", &[10]),
            (Mono, Upright | Caps, true) => ("LMMonoLt", "Bold", &[10]),
            (Mono, _, true) => ("LMMonoLt", "BoldOblique", &[10]),
        };
        let mut sizes = sizes.to_vec();
        sizes.sort_by(|&one, &other| {
            let away = |size: u8| (f64::from(size) - self.size).abs();
            away(one).total_cmp(&away(other))
        });
        let mut names: Vec<String> = sizes.iter().map(|size| format!("{family}{size}-{style}")).collect();
        // The other ones that were drawn again, all of them for 10 points.
        let slope = |italic, slanted| match self.shape {
            Italic => italic,
            Slanted => slanted,
            Upright | Caps => "",
        };
        let weight = if self.bold { "Bold" } else { "" };
        let (cmu, slope, plain) = match self.family {
            Roman => ("CMUSerif", slope("Italic", "Slanted"), "Roman"),
            Sans => ("CMUSansSerif", slope("Oblique", "Oblique"), ""),
            Mono => ("CMUTypewriter", slope("Italic", "Oblique"), "Regular"),
        };
        let style = match (weight, slope) {
            ("", "") => plain.to_owned(),
            ("", "Slanted") => "RomanSlanted".to_owned(),
            _ => format!("{weight}{slope}"),
        };
        if self.shape != Caps {
            names.push(if style.is_empty() { cmu.to_owned() } else { format!("{cmu}-{style}") });
        }
        names
    }
}

/// Families that were made to take the place of each other.
const EQUAL_FAMILIES: [&[&str]; 11] = [
    &["Arial", "Helvetica", "Liberation Sans", "Nimbus Sans", "TeX Gyre Heros", "Arimo", "Nimbus Sans L"],
    &[
        "Times New Roman", "Times", "Liberation Serif", "Nimbus Roman", "TeX Gyre Termes", "Tinos", "Times New Roman PS",
        "Nimbus Roman No9 L", "NimbusRomNo9L",
    ],
    &["Courier New", "Courier", "Liberation Mono", "Cousine", "Nimbus Mono PS", "TeX Gyre Cursor", "NimbusMonL", "Courier New PS"],
    &["Calibri", "Carlito"],
    &["Cambria", "Caladea"],
    &["Georgia", "Gelasio"],
    &["Arial Narrow", "Liberation Sans Narrow"],
    &["Palatino", "Palatino Linotype", "P052", "TeX Gyre Pagella", "URW Palladio L", "URWPalladioL"],
    &["Bookman", "Bookman Old Style", "URW Bookman", "TeX Gyre Bonum", "URWBookmanL"],
    &["New Century Schoolbook", "Century Schoolbook", "C059", "TeX Gyre Schola", "CenturySchL", "Century Schoolbook L"],
    &["ITC Avant Garde Gothic", "URW Gothic", "TeX Gyre Adventor", "URWGothicL"],
];

/// Whether a font of `family` is that of `base_font`, or was made to take its place.
pub(crate) fn is_equal(base_font: &str, family: &str) -> bool {
    let own = normalize(family_of(plain_name(base_font)).trim_end_matches("MT"));
    let other = normalize(family);
    own == other
        || EQUAL_FAMILIES.iter().any(|families| [&own, &other].iter().all(|name| families.iter().any(|one| normalize(one) == **name)))
}

/// Ways to ask for a font.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum Wanted {
    /// By its PostScript name.
    Named(String),
    /// By its family and style.
    Family { family: String, bold: bool, italic: bool },
}

/// The same font as `base_font`, installed.
pub(crate) fn same(base_font: &str, look: &FontLook) -> Vec<Wanted> {
    let name = plain_name(base_font);
    let family = family_of(name);
    vec![
        Wanted::Named(name.to_owned()),
        Wanted::Family { family: family.to_owned(), bold: look.bold, italic: look.italic },
    ]
}

/// The fonts known to be equal to `base_font`, the best first.
pub(crate) fn equivalents(base_font: &str, look: &FontLook) -> Vec<Wanted> {
    let name = plain_name(base_font);
    if let Some(tex) = TexFont::parse(name) {
        return tex.names().into_iter().map(Wanted::Named).collect();
    }
    let family = normalize(family_of(name).trim_end_matches("MT"));
    EQUAL_FAMILIES
        .iter()
        .find(|families| families.iter().any(|one| normalize(one) == family))
        .into_iter()
        .flat_map(|families| families.iter())
        .filter(|one| normalize(one) != family)
        .map(|one| Wanted::Family { family: (*one).to_owned(), bold: look.bold, italic: look.italic })
        .collect()
}

/// The one of `equals` (what [`equivalents`] said, in its order) to draw `text`
/// with. Those of TeX are in order already; any other family was drawn thicker or
/// thinner by each of its makers.
pub(crate) fn best_equal(base_font: &str, look: &FontLook, text: &str, equals: &[Arc<SystemFont>]) -> Option<Arc<SystemFont>> {
    let mut whole = equals.iter().filter(|font| crate::system_font::glyph_ids(font, text).is_some());
    if TexFont::parse(plain_name(base_font)).is_some() {
        return whole.next().cloned();
    }
    let any_kind = FontLook { serif: None, ..look.clone() };
    whole
        .min_by(|one, other| {
            let away = |font: &SystemFont| any_kind.difference(font).unwrap_or(f64::MAX);
            away(one).total_cmp(&away(other))
        })
        .cloned()
}

/// `TimesNewRoman` of `TimesNewRoman,Bold` and `OpenSans` of `OpenSans-Bold`.
fn family_of(name: &str) -> &str {
    name.split(['-', ',']).next().unwrap_or(name)
}

/// The one of `installed` that looks the most like `look` and has all of `text`.
pub(crate) fn most_alike(installed: &[Installed], look: &FontLook, text: &str) -> Option<SystemFont> {
    let fonts = installed.iter().filter(|font| {
        let name = normalize(&font.postscript_name);
        font.italic == look.italic
            && font.fixed == look.fixed
            && font.width == 100.0
            && if look.bold { (180.0..=205.0).contains(&font.weight) } else { (55.0..=100.0).contains(&font.weight) }
            && !["math", "caps", "smcp", "symbol"].iter().any(|other| name.contains(other))
            && font.file_size().is_some_and(|size| size <= LARGEST_FILE)
    });
    closest(look, text, fonts.filter_map(Installed::load))
}

/// The one of `fonts` that looks the most like `look` and has all of `text`.
fn closest(look: &FontLook, text: &str, fonts: impl Iterator<Item = SystemFont>) -> Option<SystemFont> {
    let mut best: Option<(f64, SystemFont)> = None;
    for font in fonts {
        if crate::system_font::glyph_ids(&font, text).is_none() {
            continue;
        }
        let Some(difference) = look.difference(&font) else { continue };
        if best.as_ref().is_none_or(|(least, _)| difference < *least) {
            best = Some((difference, font));
        }
    }
    best.map(|(_, font)| font)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn first(name: &str) -> String {
        TexFont::parse(plain_name(name)).unwrap_or_else(|| panic!("{name}")).names().remove(0)
    }

    #[test]
    fn computer_modern_becomes_latin_modern_of_the_same_size_and_style() {
        for (name, equal) in [
            ("ABCDEF+CMR17", "LMRoman17-Regular"), ("CMR10", "LMRoman10-Regular"), ("CMBX12", "LMRoman12-Bold"),
            ("CMTI10", "LMRoman10-Italic"), ("CMBXTI10", "LMRoman10-BoldItalic"), ("CMSL10", "LMRomanSlant10-Regular"),
            ("CMSS17", "LMSans17-Regular"), ("CMSSBX10", "LMSans10-Bold"), ("CMSSI8", "LMSans8-Oblique"),
            ("CMTT10", "LMMono10-Regular"), ("CMCSC10", "LMRomanCaps10-Regular"),
            // cm-super, with the size in hundredths.
            ("SFRM1728", "LMRoman17-Regular"), ("SFRM1095", "LMRoman10-Regular"), ("SFBX1440", "LMRoman12-Bold"),
            ("SFTI1200", "LMRoman12-Italic"), ("SFTT0900", "LMMono9-Regular"), ("SFSX1000", "LMSans10-Bold"),
            // The others that descend from it.
            ("LMRoman17-Regular-Identity-H", "LMRoman17-Regular"), ("LMSans10-Bold", "LMSans10-Bold"),
            ("LMMonoLt10-Bold", "LMMonoLt10-Bold"), ("CMUSerif-BoldItalic", "LMRoman10-BoldItalic"),
            ("CMUTypewriter-Regular", "LMMono10-Regular"), ("NewCMSans10-Regular", "LMSans10-Regular"),
        ] {
            assert_eq!(first(name), equal, "{name}");
        }
        for other in ["CMMI10", "CMSY10", "Cambria", "LMMathItalic10-Regular", "Cmbright", "SFProText-Regular"] {
            assert_eq!(TexFont::parse(other), None, "{other}");
        }
    }

    #[test]
    fn names_say_the_family_and_the_style() {
        let look = |name| FontLook::default().named(Some(name));
        assert_eq!(look("ABCDEF+CMSSBX10"), FontLook { serif: Some(false), bold: true, ..FontLook::default() });
        assert_eq!(look("TimesNewRoman,BoldItalic"), FontLook { serif: Some(true), bold: true, italic: true, ..FontLook::default() });
        assert_eq!(look("Inconsolata-Regular").serif, None);
        let bold = look("TimesNewRomanPS-BoldMT");
        assert!(equivalents("TimesNewRomanPS-BoldMT", &bold)
            .contains(&Wanted::Family { family: "Liberation Serif".into(), bold: true, italic: false }));
        assert!(equivalents("ArialMT", &look("ArialMT"))
            .contains(&Wanted::Family { family: "Liberation Sans".into(), bold: false, italic: false }));
        assert!(equivalents("Whatever", &look("Whatever")).is_empty());
        for (base_font, family, equal) in [
            ("ABCDEF+ArialMT", "Helvetica", true), ("TimesNewRomanPS-BoldMT", "Times", true), ("CourierNew,Bold", "Courier", true),
            ("OpenSans-Bold", "Open Sans", true), ("OpenSans-Bold", "Helvetica", false), ("ArialMT", "Times", false),
        ] {
            assert_eq!(is_equal(base_font, family), equal, "{base_font}, {family}");
        }
    }
}
