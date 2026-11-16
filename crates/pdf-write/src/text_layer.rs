//! Writing invisible OCR text layers (the OCRmyPDF pattern).
//!
//! The scanned appearance is never touched: recognized words are drawn as
//! *invisible* text (render mode 3) at their recognized positions, so
//! search, selection and copy work while the page still shows the scan.
//! The page's original content is wrapped in `q … Q` first — a scan
//! stream that ends inside an unbalanced `q`/`cm` would otherwise drag
//! our coordinates along with its transform.

use lopdf::{Dictionary, Document, Object, ObjectId, Stream};
use pdf_core::PageText;

use crate::annotations::page_box_top_left;
use crate::pages::materialize_inherited;
use crate::WriteError;

/// Font resource name for the layer; unusual on purpose so it cannot
/// collide with the page's own resources.
const FONT_RESOURCE: &str = "OpenPdfReaderOcr";

/// Rough Helvetica advance per glyph in em units; the layer stretches
/// each word to its recognized box via horizontal scaling (`Tz`), so this
/// only seeds the estimate. Known simplification: no real font metrics.
const APPROXIMATE_GLYPH_WIDTH: f64 = 0.5;

/// Adds an invisible text layer to every page listed in `layers` (in
/// memory — saving lives in the crate root). Page indices refer to the
/// source order, like highlights.
pub(crate) fn add_text_layers(
    document: &mut Document,
    layers: &[PageText],
) -> Result<(), WriteError> {
    if layers.iter().all(|layer| layer.words.is_empty()) {
        return Ok(());
    }

    // One shared font object: Helvetica with WinAnsi so Latin-1 text
    // (Spanish included) encodes; anything beyond is dropped per glyph.
    let mut font = Dictionary::new();
    font.set("Type", Object::Name(b"Font".to_vec()));
    font.set("Subtype", Object::Name(b"Type1".to_vec()));
    font.set("BaseFont", Object::Name(b"Helvetica".to_vec()));
    font.set("Encoding", Object::Name(b"WinAnsiEncoding".to_vec()));
    let font_id = document.add_object(font);

    let pages: Vec<ObjectId> = document.get_pages().into_values().collect();
    for layer in layers {
        if layer.words.is_empty() {
            continue;
        }
        let &page_id = pages
            .get(layer.page)
            .ok_or(WriteError::PageOutOfBounds(layer.page))?;
        // The font goes onto the page's own /Resources; materialize
        // inherited attributes first so we never mutate a shared ancestor.
        materialize_inherited(document, page_id)?;
        add_font_resource(document, page_id, font_id, FONT_RESOURCE)?;

        let content = layer_content(document, page_id, layer)?;
        let mut stream = Stream::new(Dictionary::new(), content);
        // A page of recognized words is mostly ASCII and Flates to ~20%.
        // Best-effort: an uncompressed layer is still valid.
        let _ = stream.compress();
        let stream_id = document.add_object(stream);
        wrap_and_append_content(document, page_id, stream_id)?;
    }
    Ok(())
}

/// Builds the invisible-text content stream for one page.
fn layer_content(
    document: &Document,
    page_id: ObjectId,
    layer: &PageText,
) -> Result<Vec<u8>, WriteError> {
    let (box_x0, box_y1) = page_box_top_left(document, page_id)?;

    // Raw bytes, not a Rust String: the literal text is WinAnsi (one
    // byte per glyph) and must not get re-encoded as UTF-8 on the way.
    // `Q` closes the wrapper opened before the original content (see
    // `wrap_and_append_content`); text state then starts from defaults.
    let mut content: Vec<u8> = b"Q\nBT\n3 Tr\n".to_vec();
    for word in &layer.words {
        let encoded = encode_win_ansi(&word.text);
        if encoded.is_empty() || word.rect.height <= 0.0 || word.rect.width <= 0.0 {
            continue;
        }
        let size = word.rect.height;
        // Stretch the word horizontally onto its recognized box.
        let natural = APPROXIMATE_GLYPH_WIDTH * size * encoded.len() as f64;
        let stretch = (word.rect.width / natural * 100.0).clamp(1.0, 1000.0);
        // Baseline at the box bottom (top-left rect → PDF space flip).
        let x = box_x0 + word.rect.x;
        let y = box_y1 - word.rect.y - word.rect.height;
        content.extend_from_slice(
            format!("/{FONT_RESOURCE} {size:.2} Tf\n{stretch:.1} Tz\n1 0 0 1 {x:.2} {y:.2} Tm\n")
                .as_bytes(),
        );
        content.push(b'(');
        content.extend_from_slice(&escape_literal(&encoded));
        content.extend_from_slice(b") Tj\n");
    }
    content.extend_from_slice(b"ET\n");
    Ok(content)
}

/// WinAnsi (≈ Latin-1) encoding: one byte per glyph, unmappable glyphs
/// dropped rather than mangled.
fn encode_win_ansi(text: &str) -> Vec<u8> {
    text.chars()
        .filter_map(|c| u8::try_from(u32::from(c)).ok())
        .collect()
}

/// WinAnsi encoding that *fails* on an unmappable glyph instead of dropping
/// it — the gate for drawing replacement text with a substitute base-14
/// font (text editing's fallback path).
pub(crate) fn encode_win_ansi_checked(text: &str) -> Option<Vec<u8>> {
    text.chars()
        .map(|c| u8::try_from(u32::from(c)).ok())
        .collect()
}

/// Escapes a literal PDF string's specials, byte-for-byte.
pub(crate) fn escape_literal(bytes: &[u8]) -> Vec<u8> {
    let mut escaped = Vec::with_capacity(bytes.len());
    for &byte in bytes {
        match byte {
            b'(' | b')' | b'\\' => {
                escaped.push(b'\\');
                escaped.push(byte);
            }
            b'\n' => escaped.extend_from_slice(b"\\n"),
            b'\r' => escaped.extend_from_slice(b"\\r"),
            _ => escaped.push(byte),
        }
    }
    escaped
}

/// Registers a font under the page's /Resources /Font as `name` (used for
/// the OCR layer's font and text editing's fallback font — both uniquely
/// named so they cannot collide with the page's own resources).
pub(crate) fn add_font_resource(
    document: &mut Document,
    page_id: ObjectId,
    font_id: ObjectId,
    name: &str,
) -> Result<(), WriteError> {
    // /Resources may be a reference to a (possibly shared) dictionary;
    // adding our uniquely-named font to it is safe either way.
    let resources_ref = document
        .get_dictionary(page_id)
        .ok()
        .and_then(|page| page.get(b"Resources").ok())
        .and_then(|entry| entry.as_reference().ok());

    let resources = match resources_ref {
        Some(resources_id) => document
            .get_object_mut(resources_id)
            .ok()
            .and_then(|object| object.as_dict_mut().ok())
            .ok_or_else(|| WriteError::Malformed("/Resources is not a dictionary".into()))?,
        None => {
            let page = document
                .get_dictionary_mut(page_id)
                .map_err(|error| WriteError::Malformed(error.to_string()))?;
            if page.get(b"Resources").is_err() {
                page.set("Resources", Object::Dictionary(Dictionary::new()));
            }
            match page.get_mut(b"Resources") {
                Ok(Object::Dictionary(resources)) => resources,
                _ => {
                    return Err(WriteError::Malformed(
                        "/Resources is not a dictionary".into(),
                    ))
                }
            }
        }
    };

    // /Font may be absent, an inline dictionary, or a reference to a
    // dictionary object (Elsevier-style PDFs do the latter on every page).
    if resources.get(b"Font").is_err() {
        resources.set("Font", Object::Dictionary(Dictionary::new()));
    }
    let font_dict_ref = match resources.get_mut(b"Font") {
        Ok(Object::Dictionary(fonts)) => {
            fonts.set(name, Object::Reference(font_id));
            return Ok(());
        }
        Ok(Object::Reference(id)) => *id,
        _ => {
            return Err(WriteError::Malformed(
                "page /Resources /Font is neither a dictionary nor a reference".into(),
            ))
        }
    };
    // Referenced (possibly shared) /Font dictionary: our unique name cannot
    // collide, and other users of the dict just gain an unused entry.
    let fonts = document
        .get_object_mut(font_dict_ref)
        .ok()
        .and_then(|object| object.as_dict_mut().ok())
        .ok_or_else(|| {
            WriteError::Malformed("page /Resources /Font reference is not a dictionary".into())
        })?;
    fonts.set(name, Object::Reference(font_id));
    Ok(())
}

/// Turns the page's /Contents into `[ "q", …original…, layer ]`: the
/// prefix stream opens the graphics-state wrapper the layer's leading
/// `Q` closes, so the original content cannot leak its transform.
fn wrap_and_append_content(
    document: &mut Document,
    page_id: ObjectId,
    layer_id: ObjectId,
) -> Result<(), WriteError> {
    let prefix_id = document.add_object(Stream::new(Dictionary::new(), b"q\n".to_vec()));

    let page = document
        .get_dictionary(page_id)
        .map_err(|error| WriteError::Malformed(error.to_string()))?;
    let mut contents: Vec<Object> = match page.get(b"Contents") {
        Ok(Object::Reference(id)) => vec![Object::Reference(*id)],
        Ok(Object::Array(array)) => array.clone(),
        Ok(_) => return Err(WriteError::Malformed("/Contents is malformed".into())),
        Err(_) => Vec::new(), // a blank page can still gain a layer
    };
    contents.insert(0, Object::Reference(prefix_id));
    contents.push(Object::Reference(layer_id));

    let page = document
        .get_dictionary_mut(page_id)
        .map_err(|error| WriteError::Malformed(error.to_string()))?;
    page.set("Contents", Object::Array(contents));
    Ok(())
}
