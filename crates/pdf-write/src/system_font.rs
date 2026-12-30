//! Locating and reading a *system* font for text-edit replacements.
//!
//! When a replacement cannot be drawn in the run's own (subset) font, the
//! best substitute is the very typeface the document names — most PDFs use
//! fonts the user also has installed (Open Sans, Times New Roman, …). This
//! module finds the installed fonts through the `fc-list` CLI (fontconfig; a
//! subprocess like qpdf, no FFI), validates them, and exposes the face's
//! metrics, glyph ids and advances.
//!
//! **No PDF objects live here** — subsetting and the font's object graph are
//! [`crate::substitute_font`]'s job.
//!
//! **Never the nearest one**: `fc-match` answers with some font even for names
//! that do not exist, so only names that are really the same count here.
//!
//! **Validation before use**: fonts are rejected when they have no TrueType or
//! CFF outlines, when their maker forbids embedding them in a document that can
//! be edited ([`may_be_embedded`]), or when they are secondary faces of a
//! collection.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::font_choice::Wanted;

/// FontDescriptor flag bits (PDF 32000, table 123).
const FLAG_FIXED_PITCH: i64 = 1;
const FLAG_SYMBOLIC: i64 = 4;
const FLAG_ITALIC: i64 = 64;

const WEIGHT_AXIS: ttf_parser::Tag = ttf_parser::Tag::from_bytes(b"wght");

/// PDF glyph space: metrics are expressed in thousandths of an em.
const PDF_GLYPH_UNITS: i64 = 1000;

/// A system font file located, verified and ready to subset and embed.
///
/// Every metric is already scaled to **PDF glyph space** (thousandths of an
/// em). The font's own units-per-em is usually 2048, so copying raw font
/// units into a `/FontDescriptor` — as this module used to, through lopdf's
/// `FontData` — overstated every metric by ×2.048.
pub(crate) struct SystemFont {
    /// Cache identity: the file fontconfig answered with, plus face index.
    pub(crate) path: PathBuf,
    pub(crate) index: u32,
    /// Where on its weight axis a variable font is used (700 = bold);
    /// `None` for the outlines the file draws by default.
    pub(crate) weight: Option<u16>,
    pub(crate) bytes: Vec<u8>,
    pub(crate) postscript_name: String,
    /// The name people know it by.
    pub(crate) family: String,
    /// Its outlines are of the CFF kind, not TrueType.
    pub(crate) compact: bool,
    pub(crate) bbox: (i64, i64, i64, i64),
    pub(crate) ascent: i64,
    pub(crate) descent: i64,
    pub(crate) cap_height: i64,
    pub(crate) italic_angle: i64,
    pub(crate) stem_v: i64,
    pub(crate) flags: i64,
}

impl SystemFont {
    /// Parses the face out of the owned bytes.
    ///
    /// Deliberately re-parsed per call rather than stored beside `bytes`: a
    /// `ttf_parser::Face<'a>` borrows the bytes, so keeping both in one
    /// struct would need a self-referential type (i.e. `unsafe`). Parsing is
    /// zero-copy and takes microseconds — do not "optimize" this away.
    fn face(&self) -> Option<ttf_parser::Face<'_>> {
        let mut face = ttf_parser::Face::parse(&self.bytes, self.index).ok()?;
        set_weight(&mut face, self.weight)?;
        Some(face)
    }

    /// Cache key: the same file at the same index and weight is the same
    /// font, however many different `/BaseFont` names asked for it.
    pub(crate) fn identity(&self) -> FontIdentity {
        (self.path.clone(), self.index, self.weight)
    }
}

/// File, face index and variable weight.
pub(crate) type FontIdentity = (PathBuf, u32, Option<u16>);

/// Moves a variable `face` along its weight axis. `None` when it has none,
/// or it does not reach that far.
fn set_weight(face: &mut ttf_parser::Face<'_>, weight: Option<u16>) -> Option<()> {
    let Some(weight) = weight.map(f32::from) else {
        return Some(());
    };
    let axis = face.variation_axes().into_iter().find(|axis| axis.tag == WEIGHT_AXIS)?;
    if !(axis.min_value..=axis.max_value).contains(&weight) {
        return None;
    }
    face.set_variation(WEIGHT_AXIS, weight)
}

/// The glyph ids `text` needs, paired with the character each came from.
///
/// `None` when the face has no real glyph for some character — the caller
/// then falls back to the base-14 substitute rather than drawing `.notdef`
/// boxes. Mapping is 1:1 char→glyph: no shaping, ligatures or RTL.
pub(crate) fn glyph_ids(font: &SystemFont, text: &str) -> Option<Vec<(char, u16)>> {
    let face = font.face()?;
    text.chars()
        .map(|ch| {
            let glyph = face.glyph_index(ch)?;
            // Some faces map unknown characters to .notdef explicitly.
            (glyph.0 != 0).then_some((ch, glyph.0))
        })
        .collect()
}

/// Horizontal advance of `glyph`, in thousandths of an em (0 when unknown —
/// a missing advance is a zero-width glyph, not a reason to fail the save).
pub(crate) fn advance(font: &SystemFont, glyph: u16) -> i64 {
    let Some(face) = font.face() else { return 0 };
    let units = face.units_per_em();
    if units == 0 {
        return 0;
    }
    face.glyph_hor_advance(ttf_parser::GlyphId(glyph))
        .map(|advance| i64::from(advance) * PDF_GLYPH_UNITS / i64::from(units))
        .unwrap_or(0)
}

/// The advance (thousandths of an em) of each of `characters` the face has
/// a real glyph for; the others are left out.
pub(crate) fn advances(font: &SystemFont, characters: &[char]) -> HashMap<char, f64> {
    let Some(face) = font.face() else {
        return HashMap::new();
    };
    let units = f64::from(face.units_per_em());
    characters
        .iter()
        .filter_map(|&character| {
            let glyph = face.glyph_index(character).filter(|glyph| glyph.0 != 0)?;
            let advance = f64::from(face.glyph_hor_advance(glyph).unwrap_or(0));
            Some((character, advance * PDF_GLYPH_UNITS as f64 / units))
        })
        .collect()
}

/// A face that is installed, as fontconfig lists it.
pub(crate) struct Installed {
    path: PathBuf,
    pub(crate) postscript_name: String,
    /// All the names of its family, and of its style.
    families: Vec<String>,
    styles: Vec<String>,
    /// On the scale of fontconfig: 80 is regular and 200 bold.
    pub(crate) weight: f64,
    pub(crate) italic: bool,
    pub(crate) fixed: bool,
    pub(crate) width: f64,
}

impl Installed {
    /// Every face that is the only one of its file, sorted by name. Empty
    /// without fontconfig.
    pub(crate) fn all() -> Vec<Self> {
        let answer = Command::new("fc-list")
            .arg("--format=%{postscriptname[0]}\t%{family}\t%{style}\t%{index}\t%{variable}\t%{color}\t%{slant}\t%{weight}\t%{width}\t%{spacing}\t%{file}\n")
            .output();
        let Some(answer) = answer.ok().filter(|answer| answer.status.success()) else { return Vec::new() };
        let mut all: Vec<Self> = String::from_utf8_lossy(&answer.stdout).lines().filter_map(Self::parse).collect();
        all.sort_by(|one, other| (&one.postscript_name, &one.path).cmp(&(&other.postscript_name, &other.path)));
        all
    }

    fn parse(line: &str) -> Option<Self> {
        let fields: Vec<&str> = line.split('\t').collect();
        let [name, families, styles, index, variable, color, slant, weight, width, spacing, path] = fields[..] else {
            return None;
        };
        let number = |text: &str, usual: f64| text.parse::<f64>().unwrap_or(usual);
        let list = |names: &str| names.split(',').map(normalize).filter(|name| !name.is_empty()).collect::<Vec<_>>();
        (index == "0" && variable != "True" && color != "True").then(|| Self {
            path: PathBuf::from(path),
            postscript_name: name.to_owned(),
            families: list(families),
            styles: list(styles),
            weight: number(weight, 80.0),
            italic: number(slant, 0.0) > 0.0,
            fixed: number(spacing, 0.0) >= 90.0,
            width: number(width, 100.0),
        })
    }

    /// Whether it is the font called `name`: by its PostScript name, or by its
    /// family and style.
    fn is(&self, name: &str) -> bool {
        let name = normalize(name);
        !name.is_empty()
            && (normalize(&self.postscript_name) == name
                || self.families.iter().any(|family| {
                    name.strip_prefix(family.as_str()).is_some_and(|style| {
                        self.styles.iter().any(|own| own == if style.is_empty() { "regular" } else { style })
                    })
                }))
    }

    pub(crate) fn file_size(&self) -> Option<u64> {
        std::fs::metadata(&self.path).ok().map(|file| file.len())
    }

    /// Reads it. `None` when it cannot be embedded.
    pub(crate) fn load(&self) -> Option<SystemFont> {
        let name = if self.postscript_name.is_empty() {
            format!("{}{}", self.families.first()?, self.styles.first().map_or("", String::as_str))
        } else {
            self.postscript_name.clone()
        };
        load_file(&self.path, &name, None)
    }
}

/// The one of `installed` that genuinely is what is `wanted`: never one that is
/// only near.
pub(crate) fn find(installed: &[Installed], wanted: &Wanted) -> Option<SystemFont> {
    match wanted {
        Wanted::Named(name) => installed.iter().filter(|font| font.is(name)).find_map(Installed::load),
        Wanted::Family { family, bold, italic } => {
            let family = normalize(family);
            let mut faces: Vec<&Installed> = installed
                .iter()
                .filter(|font| {
                    font.families.contains(&family) && (font.weight >= 180.0) == *bold && font.italic == *italic
                })
                .collect();
            let usual = if *bold { 200.0 } else { 80.0 };
            let away = |font: &Installed| (font.weight - usual).abs() + (font.width - 100.0).abs();
            faces.sort_by(|one, other| away(one).total_cmp(&away(other)));
            faces.into_iter().find_map(Installed::load)
        }
    }
}

/// What the letters of a font measure, in thousandths of an em.
pub(crate) struct Outline {
    /// `None` when it is not known to be a font for text.
    pub(crate) serif: Option<bool>,
    pub(crate) stem: Option<f64>,
    pub(crate) x_height: Option<f64>,
}

impl Outline {
    pub(crate) fn of(font: &SystemFont) -> Option<Self> {
        let face = font.face()?;
        let scale = PDF_GLYPH_UNITS as f64 / f64::from(face.units_per_em());
        let (stem, x_height) = measure(scale, |letter, builder| {
            face.outline_glyph(face.glyph_index(letter)?, builder).map(|_| ())
        });
        let table = face.raw_face().table(ttf_parser::Tag::from_bytes(b"OS/2")).unwrap_or_default();
        let class = table.get(30).copied().unwrap_or(0);
        let kind = |index: usize| table.get(32 + index).copied().unwrap_or(0);
        let serif = match (kind(0), kind(1)) {
            // Written by hand, for decoration, or symbols.
            (3..=5, _) => None,
            (2, 2..=10) => Some(true),
            (2, 11..=15) => Some(false),
            _ => match class {
                1..=5 | 7 => Some(true),
                8 => Some(false),
                _ => {
                    let name = normalize(&font.family);
                    if name.contains("sans") {
                        Some(false)
                    } else {
                        name.contains("serif").then_some(true)
                    }
                }
            },
        };
        Some(Self { serif, stem, x_height })
    }
}

/// How thick the upright strokes of a font are and how tall its small letters,
/// from the outlines that `draw` gives. `scale` takes them to thousandths.
pub(crate) fn measure(
    scale: f64,
    draw: impl Fn(char, &mut dyn ttf_parser::OutlineBuilder) -> Option<()>,
) -> (Option<f64>, Option<f64>) {
    let lines = |letter: char| {
        let mut lines = Lines::default();
        draw(letter, &mut lines)?;
        (!lines.all.is_empty()).then_some(lines.all)
    };
    let x_height = "xzvun".chars().find_map(lines).map(|lines| {
        lines.iter().flat_map(|line| [line[0].1, line[1].1]).fold(f64::MIN, f64::max) * scale
    });
    // At the middle of these, the first stroke from the left is an upright one.
    let level = x_height.unwrap_or(450.0) / 2.0 / scale;
    let stem = "lihnmrk".chars().find_map(lines).and_then(|lines| {
        let mut crossings: Vec<f64> = lines
            .iter()
            .filter(|[(_, y0), (_, y1)]| (*y0 <= level) != (*y1 <= level))
            .map(|[(x0, y0), (x1, y1)]| x0 + (level - y0) / (y1 - y0) * (x1 - x0))
            .collect();
        crossings.sort_by(f64::total_cmp);
        Some((crossings.get(1)? - crossings.first()?) * scale)
    });
    (stem, x_height)
}

/// An outline as straight lines.
#[derive(Default)]
struct Lines {
    all: Vec<[(f64, f64); 2]>,
    start: (f64, f64),
    pen: (f64, f64),
}

impl Lines {
    fn to(&mut self, point: (f64, f64)) {
        self.all.push([self.pen, point]);
        self.pen = point;
    }

    fn curve(&mut self, at: impl Fn(f64) -> (f64, f64)) {
        for step in 1..=8 {
            self.to(at(f64::from(step) / 8.0));
        }
    }
}

impl ttf_parser::OutlineBuilder for Lines {
    fn move_to(&mut self, x: f32, y: f32) {
        self.start = (x.into(), y.into());
        self.pen = self.start;
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.to((x.into(), y.into()));
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let (a, b, c) = (self.pen, (f64::from(x1), f64::from(y1)), (f64::from(x), f64::from(y)));
        self.curve(|t| {
            let mix = |a: f64, b: f64, c: f64| (1.0 - t).powi(2) * a + 2.0 * (1.0 - t) * t * b + t * t * c;
            (mix(a.0, b.0, c.0), mix(a.1, b.1, c.1))
        });
    }

    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let point = |x: f32, y: f32| (f64::from(x), f64::from(y));
        let (a, b, c, d) = (self.pen, point(x1, y1), point(x2, y2), point(x, y));
        self.curve(|t| {
            let u = 1.0 - t;
            let mix = |a: f64, b: f64, c: f64, d: f64| {
                u.powi(3) * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c + t.powi(3) * d
            };
            (mix(a.0, b.0, c.0, d.0), mix(a.1, b.1, c.1, d.1))
        });
    }

    fn close(&mut self) {
        self.to(self.start);
    }
}

/// The installed family viewers draw the built-in Helvetica with (Nimbus
/// Sans, usually): what to show it in on screen. `None` without fontconfig.
pub fn helvetica_stand_in() -> Option<String> {
    let answer = Command::new("fc-match").args(["--format=%{family[0]}", "Helvetica"]).output().ok()?;
    let family = String::from_utf8_lossy(&answer.stdout).trim().to_owned();
    (answer.status.success() && !family.is_empty()).then_some(family)
}

/// Reads and validates a font file; computes the embedding metadata. `weight`
/// is for variable fonts, see [`SystemFont::weight`]. `None` when the font
/// cannot be embedded safely.
pub(crate) fn load_file(
    path: &Path,
    postscript_name: &str,
    weight: Option<u16>,
) -> Option<SystemFont> {
    let bytes = std::fs::read(path).ok()?;
    let mut face = ttf_parser::Face::parse(&bytes, 0).ok()?;
    set_weight(&mut face, weight)?;

    let compact = face.tables().glyf.is_none();
    if compact && face.tables().cff.is_none() {
        return None;
    }
    if !may_be_embedded(face.raw_face().table(ttf_parser::Tag::from_bytes(b"OS/2")).unwrap_or_default()) {
        return None;
    }
    let units_per_em = face.units_per_em();
    if units_per_em == 0 {
        return None;
    }

    // Many fonts of TeX leave room above for any accent, and the words would be
    // selected with a part of the line before: these two are of the letters.
    let typographic = face.typographic_ascender().zip(face.typographic_descender()).filter(|_| compact);
    let (ascender, descender) = typographic.unwrap_or((face.ascender(), face.descender()));

    // Font units → PDF glyph space (thousandths of an em).
    let scale = |value: i64| value * PDF_GLYPH_UNITS / i64::from(units_per_em);
    let bbox = face.global_bounding_box();

    // Symbolic, not Nonsymbolic: the two are mutually exclusive (PDF 32000
    // table 123) and Nonsymbolic asserts a StandardEncoding-compatible
    // charset, which says nothing useful about an Identity-H CID font.
    let mut flags = FLAG_SYMBOLIC;
    if face.is_monospaced() {
        flags |= FLAG_FIXED_PITCH;
    }
    if face.is_italic() {
        flags |= FLAG_ITALIC;
    }

    Some(SystemFont {
        path: path.to_owned(),
        index: 0,
        weight,
        postscript_name: postscript_name.to_owned(),
        family: family_name(&face).unwrap_or_else(|| postscript_name.to_owned()),
        compact,
        bbox: (
            scale(i64::from(bbox.x_min)),
            scale(i64::from(bbox.y_min)),
            scale(i64::from(bbox.x_max)),
            scale(i64::from(bbox.y_max)),
        ),
        ascent: scale(i64::from(ascender)),
        descent: scale(i64::from(descender)),
        cap_height: scale(i64::from(face.capital_height().unwrap_or(face.ascender()))),
        italic_angle: face.italic_angle().round() as i64,
        stem_v: measure(PDF_GLYPH_UNITS as f64 / f64::from(units_per_em), |letter, builder| {
            face.outline_glyph(face.glyph_index(letter)?, builder).map(|_| ())
        })
        .0
        .map_or(80, |stem| stem.round() as i64),
        flags,
        bytes,
    })
}

/// Whether the maker of the font lets it be part of a document that can still be
/// edited, and only some of its glyphs, by its `OS/2` table. "Preview and print"
/// is not enough; without the table nobody has said yes.
fn may_be_embedded(table: &[u8]) -> bool {
    const EDITABLE: u16 = 0x0008;
    const ANY_LIMIT: u16 = 0x000F;
    const WHOLE_OR_BITMAPS_ONLY: u16 = 0x0300;
    let number = |at: usize| Some(u16::from_be_bytes([*table.get(at)?, *table.get(at + 1)?]));
    let (Some(version), Some(permissions)) = (number(0), number(8)) else { return false };
    // Several at once, as in Latin Modern: the most that is given counts.
    (permissions & ANY_LIMIT == 0 || permissions & EDITABLE != 0)
        && (version < 2 || permissions & WHOLE_OR_BITMAPS_ONLY == 0)
}

/// The same of the font in a file, reading no more than that table.
pub(crate) fn file_may_be_embedded(path: &Path) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let table = || {
        let mut file = std::fs::File::open(path).ok()?;
        let mut header = [0; 12];
        file.read_exact(&mut header).ok()?;
        for _ in 0..u16::from_be_bytes([header[4], header[5]]) {
            let mut entry = [0; 16];
            file.read_exact(&mut entry).ok()?;
            if entry.starts_with(b"OS/2") {
                let at = u32::from_be_bytes([entry[8], entry[9], entry[10], entry[11]]);
                file.seek(SeekFrom::Start(u64::from(at))).ok()?;
                let mut start = [0; 10];
                file.read_exact(&mut start).ok()?;
                return Some(start);
            }
        }
        None
    };
    table().is_some_and(|table| may_be_embedded(&table))
}

/// The name of the family, the one for people first.
fn family_name(face: &ttf_parser::Face<'_>) -> Option<String> {
    use ttf_parser::name_id::{FAMILY, TYPOGRAPHIC_FAMILY};
    [TYPOGRAPHIC_FAMILY, FAMILY].into_iter().find_map(|id| {
        face.names().into_iter().filter(|name| name.name_id == id).find_map(|name| {
            name.to_string().or_else(|| name.name.is_ascii().then(|| String::from_utf8_lossy(name.name).into_owned()))
        })
    })
}

/// Folds case, spaces and punctuation so name variants compare equal
/// ("Open Sans" + "Bold" == "OpenSans-Bold").
pub(crate) fn normalize(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{normalize, Installed};

    fn listed(name: &str, family: &str, style: &str) -> Installed {
        let line = format!("{name}\t{family}\t{style}\t0\tFalse\tFalse\t0\t80\t100\t\t/x.ttf");
        Installed::parse(&line).unwrap()
    }

    #[test]
    fn a_font_is_only_taken_for_what_it_is() {
        assert!(listed("OpenSans-Bold", "Open Sans", "Bold").is("OpenSans-Bold"));
        // By family and style when the PostScript name has another shape.
        assert!(listed("OpenSans", "Open Sans", "Bold").is("OpenSans-Bold"));
        assert!(listed("", "Open Sans", "Regular").is("OpenSans"));
        assert!(!listed("", "Open Sans", "Bold").is("OpenSans"));
        assert!(!listed("DroidSans", "Droid Sans", "Regular").is("DejaVuSans"));
        assert!(!listed("NimbusSans-Regular", "Nimbus Sans", "Regular").is("Helvetica"));
        // Several names for the same.
        assert!(listed("X", "Latin Modern Roman,LM Roman 17", "17 Regular,Regular").is("LMRoman17-Regular"));
    }

    #[test]
    fn a_font_is_only_embedded_as_far_as_its_maker_allows() {
        // The table directory says where OS/2 is; its fsType is 8 bytes in, and
        // the last two permissions exist from its version 2.
        let found = Installed::all().into_iter().filter(|font| font.file_size() < Some(1_000_000)).find_map(|font| {
            font.load()?;
            let bytes = std::fs::read(&font.path).ok()?;
            let entry = bytes.windows(4).position(|tag| tag == b"OS/2")?;
            let table = u32::from_be_bytes(bytes[entry + 8..entry + 12].try_into().ok()?) as usize;
            (bytes[table + 1] == 2).then_some((bytes, table))
        });
        let Some((bytes, table)) = found else {
            eprintln!("skipping: no font to try");
            return;
        };
        let path = std::env::temp_dir().join(format!("openpdfreader-permissions-{}.ttf", std::process::id()));
        for (permission, allowed) in [
            (0, true), (8, true), (12, true), // installable, editable, editable or preview
            (2, false), (4, false), (0x100, false), (0x200, false), // restricted, preview, whole only, bitmaps only
        ] {
            let mut changed = bytes.clone();
            changed[table + 8..table + 10].copy_from_slice(&u16::to_be_bytes(permission));
            std::fs::write(&path, changed).unwrap();
            assert_eq!(super::load_file(&path, "X", None).is_some(), allowed, "{permission:#x}");
            assert_eq!(super::file_may_be_embedded(&path), allowed, "{permission:#x}");
        }
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn name_variants_fold() {
        assert_eq!(normalize("Open Sans Bold"), normalize("OpenSans-Bold"));
    }
}
