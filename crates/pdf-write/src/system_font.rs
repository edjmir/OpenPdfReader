//! Locating and reading a *system* font for text-edit replacements.
//!
//! When a replacement cannot be drawn in the run's own (subset) font, the
//! best substitute is the very typeface the document names — most PDFs use
//! fonts the user also has installed (Open Sans, Times New Roman, …). This
//! module resolves a PDF `/BaseFont` name to an installed font file via the
//! `fc-match` CLI (fontconfig; a subprocess like qpdf, no FFI), validates
//! it, and exposes the face's metrics, glyph ids and advances.
//!
//! **No PDF objects live here** — subsetting and the font's object graph are
//! [`crate::substitute_font`]'s job.
//!
//! **Verification is mandatory**: `fc-match` always answers with the
//! *nearest* font, even for names that do not exist — asking for
//! `DejaVuSans` on a system without it happily returns Droid Sans. A result
//! is accepted only when its PostScript name (or family+style) genuinely
//! matches the request; otherwise the caller falls back to base-14.
//!
//! **Validation before use**: fonts are rejected when they are not
//! TrueType-outline (`glyf`, required by `/FontFile2` — CFF/OTF is not),
//! when their OS/2 fsType forbids embedding, or when they are secondary
//! faces of a collection.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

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

/// Resolves `base_font` (a PDF `/BaseFont` value, subset prefix included) to
/// an installed font that genuinely matches it, or `None` — never a
/// nearest-match surprise. Missing `fc-match` simply yields `None`.
pub(crate) fn find_system_font(base_font: &str) -> Option<SystemFont> {
    let name = strip_subset_prefix(base_font);
    if name.is_empty() {
        return None;
    }

    // First by PostScript name (exact concept match), then by family+style
    // split at the usual hyphen ("OpenSans-Bold" → family "OpenSans",
    // style "Bold"; fontconfig ignores blanks/case in family names).
    let mut patterns = vec![format!(":postscriptname={name}")];
    match name.split_once('-') {
        Some((family, style)) => patterns.push(format!("{family}:style={style}")),
        None => patterns.push(name.to_owned()),
    }

    for pattern in patterns {
        let Some(candidate) = fc_match(&pattern) else {
            continue;
        };
        if !candidate.matches(name) {
            continue; // fc-match's nearest guess, not the requested font
        }
        if let Some(font) = load_and_validate(&candidate) {
            return Some(font);
        }
    }
    None
}

/// The installed family viewers draw the built-in Helvetica with (Nimbus
/// Sans, usually): what to show it in on screen. `None` without fontconfig.
pub fn helvetica_stand_in() -> Option<String> {
    fc_match("Helvetica").map(|font| font.family).filter(|family| !family.is_empty())
}

/// One `fc-match` answer.
struct FcCandidate {
    file: PathBuf,
    postscript_name: String,
    family: String,
    style: String,
    index: String,
}

impl FcCandidate {
    /// Whether this candidate genuinely is the requested font: PostScript
    /// names must match, or family(+style) must — all compared with case,
    /// spaces and punctuation folded away.
    fn matches(&self, requested: &str) -> bool {
        let want = normalize(requested);
        if want.is_empty() {
            return false;
        }
        if normalize(&self.postscript_name) == want {
            return true;
        }
        let family = normalize(&self.family);
        let family_style = format!("{family}{}", normalize(&self.style));
        family_style == want || family == want
    }
}

/// Runs `fc-match` for `pattern`. `None` when the binary is missing, fails,
/// or answers without a file.
fn fc_match(pattern: &str) -> Option<FcCandidate> {
    let output = Command::new("fc-match")
        .arg("--format=%{file}\t%{postscriptname}\t%{family}\t%{style}\t%{index}")
        .arg(pattern)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let mut fields = text.split('\t');
    let file = fields.next().unwrap_or_default().trim();
    if file.is_empty() {
        return None;
    }
    // family/style may be comma-separated lists; the first entry is the
    // matched one.
    let first = |value: &str| value.split(',').next().unwrap_or_default().trim().to_owned();
    Some(FcCandidate {
        file: PathBuf::from(file),
        postscript_name: first(fields.next().unwrap_or_default()),
        family: first(fields.next().unwrap_or_default()),
        style: first(fields.next().unwrap_or_default()),
        index: fields.next().unwrap_or_default().trim().to_owned(),
    })
}

/// Loads the candidate, unless it is a secondary face of a .ttc —
/// `/FontFile2` wants one font.
fn load_and_validate(candidate: &FcCandidate) -> Option<SystemFont> {
    if candidate.index != "0" {
        return None;
    }
    if candidate.postscript_name.is_empty() {
        let name = format!("{}{}", normalize(&candidate.family), normalize(&candidate.style));
        return load_file(&candidate.file, &name, None);
    }
    load_file(&candidate.file, &candidate.postscript_name, None)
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

    // CFF outlines (.otf) are rejected: /FontFile2 requires TrueType.
    face.tables().glyf?;
    if matches!(face.permissions(), Some(ttf_parser::Permissions::Restricted)) {
        return None; // the font's license forbids embedding
    }
    let units_per_em = face.units_per_em();
    if units_per_em == 0 {
        return None;
    }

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
        bbox: (
            scale(i64::from(bbox.x_min)),
            scale(i64::from(bbox.y_min)),
            scale(i64::from(bbox.x_max)),
            scale(i64::from(bbox.y_max)),
        ),
        ascent: scale(i64::from(face.ascender())),
        descent: scale(i64::from(face.descender())),
        cap_height: scale(i64::from(face.capital_height().unwrap_or(face.ascender()))),
        italic_angle: face.italic_angle().round() as i64,
        // The usual approximation: ~13% of the bbox width (there is no
        // StemV in a TrueType file).
        stem_v: (f64::from(bbox.width()) * 0.13).round() as i64 * PDF_GLYPH_UNITS
            / i64::from(units_per_em),
        flags,
        bytes,
    })
}

/// Drops a `ABCDEF+` subset prefix.
fn strip_subset_prefix(base_font: &str) -> &str {
    match base_font.split_once('+') {
        Some((prefix, rest)) if prefix.len() == 6 && prefix.bytes().all(|b| b.is_ascii_uppercase()) => rest,
        _ => base_font,
    }
}

/// Folds case, spaces and punctuation so name variants compare equal
/// ("Open Sans" + "Bold" == "OpenSans-Bold").
fn normalize(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{normalize, strip_subset_prefix, FcCandidate};
    use std::path::PathBuf;

    fn candidate(ps: &str, family: &str, style: &str) -> FcCandidate {
        FcCandidate {
            file: PathBuf::from("/x.ttf"),
            postscript_name: ps.to_owned(),
            family: family.to_owned(),
            style: style.to_owned(),
            index: "0".to_owned(),
        }
    }

    #[test]
    fn candidate_matching_is_strict_about_identity() {
        // PostScript-name match, subset prefix stripped by the caller.
        assert!(candidate("OpenSans-Bold", "Open Sans", "Bold").matches("OpenSans-Bold"));
        // Family+style match when the PS name differs in shape.
        assert!(candidate("OpenSans", "Open Sans", "Bold").matches("OpenSans-Bold"));
        // fc-match's nearest-font guess is rejected (the DejaVu→Droid case).
        assert!(!candidate("DroidSans", "Droid Sans", "Regular").matches("DejaVuSans"));
        assert!(!candidate("NimbusSans-Regular", "Nimbus Sans", "Regular").matches("Helvetica"));
    }

    #[test]
    fn subset_prefixes_and_name_variants_fold() {
        assert_eq!(strip_subset_prefix("ABCDEF+OpenSans-Bold"), "OpenSans-Bold");
        assert_eq!(strip_subset_prefix("OpenSans-Bold"), "OpenSans-Bold");
        assert_eq!(strip_subset_prefix("abc+X"), "abc+X"); // not a subset tag
        assert_eq!(normalize("Open Sans Bold"), normalize("OpenSans-Bold"));
    }
}
