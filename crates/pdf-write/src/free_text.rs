//! Writing free-text boxes (`/FreeText` annotations) with lopdf.
//!
//! Each box carries a real appearance stream: the text laid out by
//! [`TextLayout`], so every viewer shows the same lines — a `/FreeText` without
//! one is re-typeset by each viewer in its own way, or not drawn at all.
//!
//! Two kinds of font: the base-14 Helvetica, never embedded and drawn with
//! WinAnsi bytes (Latin-1 plus the usual typographic extras), or an installed
//! family, embedded as a subset and drawn with glyph ids like the substitute
//! fonts of text edits.

use std::collections::HashMap;

use lopdf::{Dictionary, Document, Object, ObjectId, Stream, StringFormat};
use pdf_core::{runs_fit, FontStyle, FreeText, TextLook};

use crate::annotations::{attach_to_page, PageFrame, FLAG_PRINT};
use crate::forms::encode_text;
use crate::substitute_font::SubstituteFonts;
use crate::text_face::{installed_fonts, InstalledFont, TextFace};
use crate::rich_text::{rich_text, style_of};
use crate::text_layer::escape_literal;
use crate::text_layout::TextLayout;
use crate::{Change, WriteError};

/// Space between the box's edge and its text, on every side, in points.
pub const FREE_TEXT_PADDING: f64 = 2.0;

/// Where an underline is centred below the baseline and how thick it is, in
/// ems (Helvetica's own metrics). The same for every font, so that a line
/// under words in different fonts is one line.
pub const UNDERLINE_OFFSET: f64 = 0.1;
pub const UNDERLINE_THICKNESS: f64 = 0.05;

/// Resource name (Acrobat's) and base-14 name of a Helvetica face.
fn helvetica_names(style: FontStyle) -> (&'static str, &'static str) {
    match (style.bold, style.italic) {
        (false, false) => ("Helv", "Helvetica"),
        (true, false) => ("HeBo", "Helvetica-Bold"),
        (false, true) => ("HeOb", "Helvetica-Oblique"),
        (true, true) => ("HeBO", "Helvetica-BoldOblique"),
    }
}

/// Helvetica advance widths (1/1000 em) for WinAnsi codes 32..=255, from
/// Adobe's AFM; 0 marks the codes WinAnsi leaves undefined.
#[rustfmt::skip]
const HELVETICA_WIDTHS: [u16; 224] = [
    278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278,
    556, 556, 556, 556, 556, 556, 556, 556, 556, 556, 278, 278, 584, 584, 584, 556,
    1015, 667, 667, 722, 722, 667, 611, 778, 722, 278, 500, 667, 556, 833, 722, 778,
    667, 778, 722, 667, 611, 722, 667, 944, 667, 667, 611, 278, 278, 278, 469, 556,
    333, 556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500, 222, 833, 556, 556,
    556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500, 334, 260, 334, 584, 0,
    556, 0, 222, 556, 333, 1000, 556, 556, 333, 1000, 667, 333, 1000, 0, 611, 0,
    0, 222, 222, 333, 333, 350, 556, 1000, 333, 1000, 500, 333, 944, 0, 500, 667,
    278, 333, 556, 556, 556, 556, 260, 556, 333, 737, 370, 556, 584, 333, 737, 333,
    400, 584, 333, 333, 333, 556, 537, 278, 333, 333, 365, 556, 834, 834, 834, 611,
    667, 667, 667, 667, 667, 667, 1000, 722, 667, 667, 667, 667, 278, 278, 278, 278,
    722, 722, 778, 778, 778, 778, 778, 584, 778, 722, 722, 722, 722, 667, 667, 611,
    556, 556, 556, 556, 556, 556, 889, 500, 556, 556, 556, 556, 278, 278, 278, 278,
    556, 556, 556, 556, 556, 556, 556, 584, 611, 556, 556, 556, 556, 500, 556, 500,
];

/// The same for Helvetica-Bold.
#[rustfmt::skip]
const HELVETICA_BOLD_WIDTHS: [u16; 224] = [
    278, 333, 474, 556, 556, 889, 722, 238, 333, 333, 389, 584, 278, 333, 278, 278,
    556, 556, 556, 556, 556, 556, 556, 556, 556, 556, 333, 333, 584, 584, 584, 611,
    975, 722, 722, 722, 722, 667, 611, 778, 722, 278, 556, 722, 611, 833, 722, 778,
    667, 778, 722, 667, 611, 722, 667, 944, 667, 667, 611, 333, 278, 333, 584, 556,
    333, 556, 611, 556, 611, 556, 333, 611, 611, 278, 278, 556, 278, 889, 611, 611,
    611, 611, 389, 556, 333, 611, 556, 778, 556, 556, 500, 389, 280, 389, 584, 0,
    556, 0, 278, 556, 500, 1000, 556, 556, 333, 1000, 667, 333, 1000, 0, 611, 0,
    0, 278, 278, 500, 500, 350, 556, 1000, 333, 1000, 556, 333, 944, 0, 500, 667,
    278, 333, 556, 556, 556, 556, 280, 556, 333, 737, 370, 556, 584, 333, 737, 333,
    400, 584, 333, 333, 333, 611, 556, 278, 333, 333, 365, 556, 834, 834, 834, 611,
    722, 722, 722, 722, 722, 722, 1000, 722, 667, 667, 667, 667, 278, 278, 278, 278,
    722, 722, 778, 778, 778, 778, 778, 584, 778, 722, 722, 722, 722, 667, 667, 611,
    556, 556, 556, 556, 556, 556, 889, 556, 556, 556, 556, 556, 278, 278, 278, 278,
    611, 611, 611, 611, 611, 611, 611, 584, 611, 611, 611, 611, 611, 556, 611, 556,
];

/// The WinAnsi (CP1252) code of `character`, if it has one.
pub(crate) fn win_ansi(character: char) -> Option<u8> {
    let code = u32::from(character);
    if (0x20..=0x7E).contains(&code) || (0xA0..=0xFF).contains(&code) {
        return u8::try_from(code).ok();
    }
    // The 0x80..=0x9F block, where CP1252 departs from Latin-1.
    Some(match character {
        '€' => 0x80, '‚' => 0x82, 'ƒ' => 0x83, '„' => 0x84, '…' => 0x85,
        '†' => 0x86, '‡' => 0x87, 'ˆ' => 0x88, '‰' => 0x89, 'Š' => 0x8A,
        '‹' => 0x8B, 'Œ' => 0x8C, 'Ž' => 0x8E, '‘' => 0x91, '’' => 0x92,
        '“' => 0x93, '”' => 0x94, '•' => 0x95, '–' => 0x96, '—' => 0x97,
        '˜' => 0x98, '™' => 0x99, 'š' => 0x9A, '›' => 0x9B, 'œ' => 0x9C,
        'ž' => 0x9E, 'Ÿ' => 0x9F,
        _ => return None,
    })
}

/// Helvetica's advance for `character` in thousandths of an em; `None` when
/// WinAnsi cannot encode it. (The oblique faces share the upright widths.)
pub(crate) fn helvetica_advance(character: char, bold: bool) -> Option<f64> {
    let widths = if bold { &HELVETICA_BOLD_WIDTHS } else { &HELVETICA_WIDTHS };
    win_ansi(character).map(|code| f64::from(widths[usize::from(code) - 32]))
}

/// Adds `boxes` to `document` as `/FreeText` annotations (in memory —
/// saving and verification live in the crate root). Page indices refer to
/// the source order.
pub(crate) fn add_free_texts(document: &mut Document, boxes: &[FreeText]) -> Result<(), WriteError> {
    if boxes.is_empty() {
        return Ok(());
    }

    let mut faces = BoxFonts::default();
    let pages: Vec<ObjectId> = document.get_pages().into_values().collect();
    for free_text in boxes {
        let &page_id = pages
            .get(free_text.page)
            .ok_or(WriteError::PageOutOfBounds(free_text.page))?;
        let annotation = build_annotation(document, page_id, &mut faces, free_text)
            .map_err(|error| not_included(error, free_text))?;
        let annotation_id = document.add_object(annotation);
        attach_to_page(document, page_id, annotation_id)?;
    }
    faces.finish(document)
}

/// A box that cannot be drawn as it was typed is one the user can do something
/// about.
fn not_included(error: WriteError, free_text: &FreeText) -> WriteError {
    match error {
        WriteError::Malformed(reason) => {
            eprintln!("{reason}");
            WriteError::NotIncluded(Change::TextBox(free_text.text.clone()))
        }
        other => other,
    }
}

/// The fonts one save writes its text boxes in: each resolved once, shared
/// by every box that uses it and embedded with just the glyphs they draw.
#[derive(Default)]
pub(crate) struct BoxFonts {
    /// `fc-list`'s answer, asked for by the first box that names a family.
    installed: Option<Vec<InstalledFont>>,
    faces: HashMap<(String, FontStyle), TextFace>,
    helvetica: HashMap<FontStyle, ObjectId>,
    embedded: SubstituteFonts,
}

impl BoxFonts {
    pub(crate) fn installed(&mut self) -> &[InstalledFont] {
        self.installed.get_or_insert_with(installed_fonts)
    }

    /// Writes the embedded fonts, once everything is drawn.
    pub(crate) fn finish(self, document: &mut Document) -> Result<(), WriteError> {
        self.embedded.finish(document)
    }

    fn face(&mut self, family: Option<&str>, style: FontStyle) -> Result<TextFace, WriteError> {
        let Some(family) = family else {
            return Ok(TextFace::built_in(style));
        };
        let key = (family.to_owned(), style);
        if let Some(face) = self.faces.get(&key) {
            return Ok(face.clone());
        }
        let face = self
            .installed()
            .iter()
            .find(|font| font.family == family)
            .and_then(|font| TextFace::load(font, style))
            .ok_or_else(|| {
                WriteError::Malformed(format!("the font “{family}” of a text box cannot be used"))
            })?;
        self.faces.insert(key, face.clone());
        Ok(face)
    }

    /// The resource name and font object to draw `face` with, and `text` as
    /// a `Tj` operand.
    pub(crate) fn encode(
        &mut self,
        document: &mut Document,
        face: &TextFace,
        text: &str,
    ) -> Result<(String, ObjectId, Vec<u8>), WriteError> {
        let Some(font) = face.system_font() else {
            let (resource, base_font) = helvetica_names(face.style());
            let font_id = *self.helvetica.entry(face.style()).or_insert_with(|| {
                let mut font = Dictionary::new();
                font.set("Type", Object::Name(b"Font".to_vec()));
                font.set("Subtype", Object::Name(b"Type1".to_vec()));
                font.set("BaseFont", Object::Name(base_font.into()));
                font.set("Encoding", Object::Name(b"WinAnsiEncoding".to_vec()));
                document.add_object(font)
            });
            // Raw WinAnsi bytes: never routed through a `String`, which
            // would re-encode them as UTF-8 and corrupt the text.
            let bytes: Vec<u8> = text.chars().filter_map(win_ansi).collect();
            let operand = [b"(", escape_literal(&bytes).as_slice(), b")"].concat();
            return Ok((resource.to_owned(), font_id, operand));
        };
        let drawn = self.embedded.draw(document, font, text).ok_or_else(|| {
            WriteError::Malformed("a text box uses a character its font lacks".into())
        })?;
        let glyphs = match &drawn.text {
            Object::String(bytes, _) => bytes.as_slice(),
            _ => &[],
        };
        let hex: String = glyphs.iter().map(|byte| format!("{byte:02X}")).collect();
        Ok((drawn.resource, drawn.font_id, format!("<{hex}>").into_bytes()))
    }
}

/// Builds the annotation dictionary (and its appearance stream) for one box.
fn build_annotation(
    document: &mut Document,
    page_id: ObjectId,
    fonts: &mut BoxFonts,
    free_text: &FreeText,
) -> Result<Dictionary, WriteError> {
    let Some(first) = free_text.runs.first().filter(|_| runs_fit(&free_text.runs, &free_text.text))
    else {
        return Err(WriteError::Malformed("a text box's looks do not match its text".into()));
    };
    let mut faces = HashMap::new();
    let mut start = 0;
    for run in &free_text.runs {
        let face = fonts.face(run.look.font.as_deref(), run.look.style)?;
        if let Some(bad) = face.unsupported(&free_text.text[start..start + run.len]).first() {
            return Err(WriteError::Malformed(format!(
                "a text box cannot draw the character {bad:?}"
            )));
        }
        faces.insert((run.look.font.clone(), run.look.style), face);
        start += run.len;
    }
    // Every look has its face by now; Helvetica only satisfies the types.
    let face_of = |look: &TextLook| {
        faces
            .get(&(look.font.clone(), look.style))
            .cloned()
            .unwrap_or_else(|| TextFace::built_in(look.style))
    };
    let frame = PageFrame::of(document, page_id)?;

    // The appearance is laid out in the box's own reading frame — width
    // along the lines — and turned onto the page by its /Matrix. Viewers
    // fit the transformed /BBox onto /Rect, so no translation is needed.
    let (width, height) = free_text.rotation.apply_to_size((free_text.rect.width, free_text.rect.height));

    let layout =
        TextLayout::new(&free_text.text, &free_text.runs, free_text.font_size, width, face_of);
    // The first look's font goes in even if nothing is drawn: /DA names it.
    let (resource, font_id, _) = fonts.encode(document, &face_of(&first.look), "")?;
    let mut font_resources = Dictionary::new();
    font_resources.set(resource.as_str(), Object::Reference(font_id));
    let mut pieces = Vec::new();
    for (index, line) in layout.lines.iter().enumerate() {
        for piece in &line.pieces {
            let look = &free_text.runs[piece.run].look;
            let text = free_text.text[piece.range.clone()].replace('\t', " ").replace('\r', "");
            let (resource, font_id, operand) = fonts.encode(document, &face_of(look), &text)?;
            font_resources.set(resource.as_str(), Object::Reference(font_id));
            pieces.push(DrawnPiece {
                x: FREE_TEXT_PADDING + piece.x,
                baseline: height - FREE_TEXT_PADDING - layout.baseline(index),
                width: piece.width,
                look,
                resource,
                operand,
            });
        }
    }
    let mut resources = Dictionary::new();
    resources.set("Font", Object::Dictionary(font_resources));
    let mut form = Dictionary::new();
    form.set("Type", Object::Name(b"XObject".to_vec()));
    form.set("Subtype", Object::Name(b"Form".to_vec()));
    form.set("BBox", Object::Array(vec![0.into(), 0.into(), real(width), real(height)]));
    form.set("Matrix", frame.upright_matrix(free_text.rotation));
    form.set("Resources", Object::Dictionary(resources));
    let mut stream =
        Stream::new(form, appearance_content(free_text.font_size, &pieces, (width, height)));
    // Best effort: an uncompressed stream is still a valid one.
    let _ = stream.compress();
    let appearance_id = document.add_object(stream);

    let [red, green, blue] = first.look.color.components();
    let default_appearance = format!(
        "/{resource} {} Tf {red:.3} {green:.3} {blue:.3} rg",
        number(free_text.font_size)
    );
    let mut appearance = Dictionary::new();
    appearance.set("N", Object::Reference(appearance_id));

    let mut annotation = Dictionary::new();
    annotation.set("Type", Object::Name(b"Annot".to_vec()));
    annotation.set("Subtype", Object::Name(b"FreeText".to_vec()));
    annotation.set("Rect", Object::Array(frame.bounds(free_text.rect).map(real).to_vec()));
    annotation.set("Contents", encode_text(&free_text.text));
    annotation.set(
        "DA",
        Object::String(default_appearance.into_bytes(), StringFormat::Literal),
    );
    // The look by name, in the standard style string: a subset's resource
    // name says nothing about which font to edit the box in.
    let plain = TextLook { color: first.look.color, ..TextLook::default() };
    if first.look != plain || free_text.runs.len() > 1 {
        let size = number(free_text.font_size);
        annotation.set("DS", encode_text(&style_of(&first.look, &size)));
        if free_text.runs.len() > 1 {
            annotation
                .set("RC", encode_text(&rich_text(&free_text.text, &free_text.runs, &size)));
        }
    }
    // No border and no /C (which would be a *background* colour here): the
    // text sits on the page like the page's own.
    annotation.set("Border", Object::Array(vec![0.into(), 0.into(), 0.into()]));
    annotation.set("F", Object::Integer(FLAG_PRINT));
    annotation.set("AP", Object::Dictionary(appearance));
    Ok(annotation)
}

/// A stretch of a line, ready to be drawn in the box's reading frame.
struct DrawnPiece<'a> {
    x: f64,
    baseline: f64,
    width: f64,
    look: &'a TextLook,
    resource: String,
    operand: Vec<u8>,
}

/// The appearance stream: the laid-out text, clipped to the box.
fn appearance_content(
    font_size: f64,
    pieces: &[DrawnPiece],
    (width, height): (f64, f64),
) -> Vec<u8> {
    let mut content = format!("q\n0 0 {} {} re W n\n", number(width), number(height)).into_bytes();
    for piece in pieces {
        let [red, green, blue] = piece.look.color.components();
        let (x, baseline) = (number(piece.x), number(piece.baseline));
        content.extend_from_slice(format!("{red:.3} {green:.3} {blue:.3} rg\n").as_bytes());
        content.extend_from_slice(
            format!("BT\n/{} {} Tf\n{x} {baseline} Td\n", piece.resource, number(font_size))
                .as_bytes(),
        );
        content.extend_from_slice(&piece.operand);
        content.extend_from_slice(b" Tj\nET\n");
        if piece.look.underline {
            let thickness = UNDERLINE_THICKNESS * font_size;
            let bottom = piece.baseline - UNDERLINE_OFFSET * font_size - thickness / 2.0;
            content.extend_from_slice(
                format!("{x} {} {} {} re f\n", number(bottom), number(piece.width), number(thickness))
                    .as_bytes(),
            );
        }
    }
    content.extend_from_slice(b"Q\n");
    content
}

pub(crate) fn real(value: f64) -> Object {
    Object::Real(value as f32)
}

/// A number as written in a content stream: fixed-point, no exponent.
pub(crate) fn number(value: f64) -> String {
    let text = format!("{value:.3}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_width_table_matches_known_helvetica_advances() {
        // Spot checks against the AFM, across the table's three regions.
        for (character, advance) in
            [(' ', 278.0), ('W', 944.0), ('i', 222.0), ('ñ', 556.0), ('—', 1000.0), ('€', 556.0)]
        {
            assert_eq!(helvetica_advance(character, false), Some(advance), "{character}");
        }
        for (character, advance) in
            [(' ', 278.0), ('W', 944.0), ('i', 278.0), ('ñ', 611.0), ('—', 1000.0), ('€', 556.0)]
        {
            assert_eq!(helvetica_advance(character, true), Some(advance), "{character}");
        }
        assert_eq!(helvetica_advance('日', false), None);
    }

    #[test]
    fn win_ansi_covers_latin_1_and_the_typographic_extras_only() {
        assert_eq!(win_ansi('A'), Some(0x41));
        assert_eq!(win_ansi('ñ'), Some(0xF1));
        assert_eq!(win_ansi('’'), Some(0x92));
        assert_eq!(win_ansi('€'), Some(0x80));
        // C1 controls are not characters WinAnsi has, though they are < 256.
        assert_eq!(win_ansi('\u{85}'), None);
        assert_eq!(win_ansi('Ω'), None);
            }
}
