//! Writing free-text boxes (`/FreeText` annotations) with lopdf.
//!
//! Each box carries a real appearance stream: the text laid out here, in
//! Helvetica, so every viewer shows the same lines — a `/FreeText` without
//! one is re-typeset by each viewer in its own way, or not drawn at all.
//! The layout (wrapping, line positions) is public so the app previews a
//! pending box exactly as it will be written.
//!
//! v1 limit: the text must be WinAnsi (Latin-1 plus the usual typographic
//! extras — curly quotes, dashes, €), the encoding the base-14 Helvetica is
//! used with. [`free_text_supported`] is the gate.

use lopdf::{Dictionary, Document, Object, ObjectId, Stream, StringFormat};
use pdf_core::{FreeText, Rotation};

use crate::annotations::{attach_to_page, PageFrame};
use crate::forms::encode_text;
use crate::text_layer::escape_literal;
use crate::WriteError;

/// Space between the box's edge and its text, on every side, in points.
pub const FREE_TEXT_PADDING: f64 = 2.0;

/// Line pitch as a multiple of the font size.
const LEADING: f64 = 1.2;

/// Helvetica's ascender and descender, in em.
const ASCENT: f64 = 0.718;
const DESCENT: f64 = 0.207;

/// Font resource name inside the appearance stream.
const FONT_RESOURCE: &str = "Helv";

/// Annotation flag bit 3: print the annotation along with the page.
const FLAG_PRINT: i64 = 4;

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

/// The WinAnsi (CP1252) code of `character`, if it has one.
fn win_ansi(character: char) -> Option<u8> {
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

/// Whether a free-text box can draw `character` (line breaks and tabs
/// count: they are layout, not glyphs).
pub fn free_text_supported(character: char) -> bool {
    matches!(character, '\n' | '\r' | '\t') || win_ansi(character).is_some()
}

/// Width of `text` in points at `font_size`. Characters the box cannot
/// draw count as nothing — they never reach the page.
fn text_width(text: &str, font_size: f64) -> f64 {
    let units: u32 = text
        .chars()
        .filter_map(win_ansi)
        .map(|code| u32::from(HELVETICA_WIDTHS[usize::from(code) - 32]))
        .sum();
    f64::from(units) * font_size / 1000.0
}

/// Distance between consecutive baselines, in points.
pub fn free_text_leading(font_size: f64) -> f64 {
    font_size * LEADING
}

/// Height a box needs to show `line_count` lines, padding included.
pub fn free_text_height(line_count: usize, font_size: f64) -> f64 {
    line_count.max(1) as f64 * free_text_leading(font_size) + 2.0 * FREE_TEXT_PADDING
}

/// Breaks `text` into the lines a box `box_width` points wide shows at
/// `font_size`: explicit line breaks are kept, words wrap at spaces, and a
/// word wider than the box is split rather than left to overflow.
pub fn wrap_free_text(text: &str, font_size: f64, box_width: f64) -> Vec<String> {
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
            if text_width(&candidate, font_size) <= available {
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
                if !line.is_empty() && text_width(&grown, font_size) > available {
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

/// Adds `boxes` to `document` as `/FreeText` annotations (in memory —
/// saving and verification live in the crate root). Page indices refer to
/// the source order.
pub(crate) fn add_free_texts(document: &mut Document, boxes: &[FreeText]) -> Result<(), WriteError> {
    if boxes.is_empty() {
        return Ok(());
    }

    // One Helvetica shared by every appearance stream.
    let mut font = Dictionary::new();
    font.set("Type", Object::Name(b"Font".to_vec()));
    font.set("Subtype", Object::Name(b"Type1".to_vec()));
    font.set("BaseFont", Object::Name(b"Helvetica".to_vec()));
    font.set("Encoding", Object::Name(b"WinAnsiEncoding".to_vec()));
    let font_id = document.add_object(font);

    let pages: Vec<ObjectId> = document.get_pages().into_values().collect();
    for free_text in boxes {
        let &page_id = pages
            .get(free_text.page)
            .ok_or(WriteError::PageOutOfBounds(free_text.page))?;
        let annotation = build_annotation(document, page_id, font_id, free_text)?;
        let annotation_id = document.add_object(annotation);
        attach_to_page(document, page_id, annotation_id)?;
    }
    Ok(())
}

/// Builds the annotation dictionary (and its appearance stream) for one box.
fn build_annotation(
    document: &mut Document,
    page_id: ObjectId,
    font_id: ObjectId,
    free_text: &FreeText,
) -> Result<Dictionary, WriteError> {
    if let Some(bad) = free_text.text.chars().find(|&character| !free_text_supported(character)) {
        return Err(WriteError::Malformed(format!(
            "a text box cannot draw the character {bad:?}"
        )));
    }
    let frame = PageFrame::of(document, page_id)?;

    // /Rect: the box's bounds in PDF space, whatever way the page is turned.
    let rect = free_text.rect;
    let corners = [
        (rect.x, rect.y),
        (rect.x + rect.width, rect.y),
        (rect.x, rect.y + rect.height),
        (rect.x + rect.width, rect.y + rect.height),
    ]
    .map(|corner| frame.to_pdf(corner));
    let x0 = corners.iter().map(|corner| corner.0).fold(f64::INFINITY, f64::min);
    let x1 = corners.iter().map(|corner| corner.0).fold(f64::NEG_INFINITY, f64::max);
    let y0 = corners.iter().map(|corner| corner.1).fold(f64::INFINITY, f64::min);
    let y1 = corners.iter().map(|corner| corner.1).fold(f64::NEG_INFINITY, f64::max);

    // The appearance is laid out in the box's own reading frame — width
    // along the lines — and turned onto the page by its /Matrix. Viewers
    // fit the transformed /BBox onto /Rect, so no translation is needed.
    let (width, height) = free_text.rotation.apply_to_size((rect.width, rect.height));
    let turn = quarter_turns(frame.rotation()) + quarter_turns(free_text.rotation);
    let matrix: [i64; 6] = match turn % 4 {
        // Counter-clockwise in PDF space, undoing the clockwise turn the
        // page is displayed with, so the text reads upright on screen.
        1 => [0, 1, -1, 0, 0, 0],
        2 => [-1, 0, 0, -1, 0, 0],
        3 => [0, -1, 1, 0, 0, 0],
        _ => [1, 0, 0, 1, 0, 0],
    };

    let mut fonts = Dictionary::new();
    fonts.set(FONT_RESOURCE, Object::Reference(font_id));
    let mut resources = Dictionary::new();
    resources.set("Font", Object::Dictionary(fonts));
    let mut form = Dictionary::new();
    form.set("Type", Object::Name(b"XObject".to_vec()));
    form.set("Subtype", Object::Name(b"Form".to_vec()));
    form.set("BBox", Object::Array(vec![0.into(), 0.into(), real(width), real(height)]));
    form.set("Matrix", Object::Array(matrix.iter().map(|&value| Object::Integer(value)).collect()));
    form.set("Resources", Object::Dictionary(resources));
    let mut stream = Stream::new(form, appearance_content(free_text, width, height));
    // Best effort: an uncompressed stream is still a valid one.
    let _ = stream.compress();
    let appearance_id = document.add_object(stream);

    let [red, green, blue] = free_text.color.components();
    let default_appearance = format!(
        "/{FONT_RESOURCE} {} Tf {red:.3} {green:.3} {blue:.3} rg",
        number(free_text.font_size)
    );
    let mut appearance = Dictionary::new();
    appearance.set("N", Object::Reference(appearance_id));

    let mut annotation = Dictionary::new();
    annotation.set("Type", Object::Name(b"Annot".to_vec()));
    annotation.set("Subtype", Object::Name(b"FreeText".to_vec()));
    annotation.set("Rect", Object::Array(vec![real(x0), real(y0), real(x1), real(y1)]));
    annotation.set("Contents", encode_text(&free_text.text));
    annotation.set(
        "DA",
        Object::String(default_appearance.into_bytes(), StringFormat::Literal),
    );
    // No border and no /C (which would be a *background* colour here): the
    // text sits on the page like the page's own.
    annotation.set("Border", Object::Array(vec![0.into(), 0.into(), 0.into()]));
    annotation.set("F", Object::Integer(FLAG_PRINT));
    annotation.set("AP", Object::Dictionary(appearance));
    Ok(annotation)
}

/// The appearance stream: the wrapped lines, clipped to the box.
fn appearance_content(free_text: &FreeText, width: f64, height: f64) -> Vec<u8> {
    let size = free_text.font_size;
    let leading = free_text_leading(size);
    // Each line is centred in its pitch, so the first baseline sits half
    // the spare leading plus the ascent below the padded top.
    let first_baseline =
        height - FREE_TEXT_PADDING - (leading - (ASCENT + DESCENT) * size) / 2.0 - ASCENT * size;
    let [red, green, blue] = free_text.color.components();

    let mut content = Vec::new();
    content.extend_from_slice(
        format!(
            "q\n0 0 {} {} re W n\nBT\n/{FONT_RESOURCE} {} Tf\n{red:.3} {green:.3} {blue:.3} rg\n{} TL\n{} {} Td\n",
            number(width),
            number(height),
            number(size),
            number(leading),
            number(FREE_TEXT_PADDING),
            number(first_baseline),
        )
        .as_bytes(),
    );
    for (index, line) in wrap_free_text(&free_text.text, size, width).iter().enumerate() {
        if index > 0 {
            content.extend_from_slice(b"T*\n");
        }
        // Raw WinAnsi bytes: never routed through a `String`, which would
        // re-encode them as UTF-8 and corrupt the text.
        let bytes: Vec<u8> = line.chars().filter_map(win_ansi).collect();
        content.push(b'(');
        content.extend_from_slice(&escape_literal(&bytes));
        content.extend_from_slice(b") Tj\n");
    }
    content.extend_from_slice(b"ET\nQ\n");
    content
}

fn quarter_turns(rotation: Rotation) -> i64 {
    rotation.degrees() / 90
}

fn real(value: f64) -> Object {
    Object::Real(value as f32)
}

/// A number as written in a content stream: fixed-point, no exponent.
fn number(value: f64) -> String {
    let text = format!("{value:.3}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_width_table_matches_known_helvetica_advances() {
        // Spot checks against the AFM, across the table's three regions.
        assert_eq!(text_width(" ", 1000.0), 278.0);
        assert_eq!(text_width("W", 1000.0), 944.0);
        assert_eq!(text_width("i", 1000.0), 222.0);
        assert_eq!(text_width("ñ", 1000.0), 556.0);
        assert_eq!(text_width("—", 1000.0), 1000.0);
        assert_eq!(text_width("€", 1000.0), 556.0);
        assert_eq!(text_width("Hello", 10.0), 22.78);
        // Undrawable characters take no room.
        assert_eq!(text_width("日本", 12.0), 0.0);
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
        assert!(free_text_supported('\n') && free_text_supported('é'));
        assert!(!free_text_supported('Ω'));
    }

    #[test]
    fn wrapping_breaks_at_spaces_keeps_line_breaks_and_splits_long_words() {
        // "Hello" is 22.78pt at 10pt, a space 2.78pt: two words need 48.34.
        let wide = 48.34 + 2.0 * FREE_TEXT_PADDING + 0.01;
        assert_eq!(wrap_free_text("Hello Hello", 10.0, wide), ["Hello Hello"]);
        assert_eq!(wrap_free_text("Hello Hello", 10.0, wide - 0.5), ["Hello", "Hello"]);

        // Explicit breaks survive, blank lines included; runs of spaces fold.
        assert_eq!(
            wrap_free_text("one\n\ntwo   three\r\nfour", 10.0, 400.0),
            ["one", "", "two three", "four"]
        );
        assert_eq!(wrap_free_text("", 10.0, 100.0), [""]);

        // A word wider than the box is split, never left to overflow.
        let lines = wrap_free_text("WWWWWWWW", 10.0, 30.0 + 2.0 * FREE_TEXT_PADDING);
        assert_eq!(lines, ["WWW", "WWW", "WW"]);
        // Even an absurdly narrow box makes progress (one glyph per line).
        assert_eq!(wrap_free_text("ab", 10.0, 0.0), ["a", "b"]);
    }

    #[test]
    fn height_grows_by_one_leading_per_line() {
        assert_eq!(free_text_height(1, 10.0), 12.0 + 2.0 * FREE_TEXT_PADDING);
        assert_eq!(free_text_height(3, 10.0), 36.0 + 2.0 * FREE_TEXT_PADDING);
        assert_eq!(free_text_height(0, 10.0), free_text_height(1, 10.0));
    }
}
