//! Writing invisible OCR text layers (the OCRmyPDF pattern).
//!
//! The scanned appearance is never touched: recognized words are drawn as
//! *invisible* text (render mode 3) at their recognized positions, so
//! search, selection and copy work while the page still shows the scan.
//! The page's original content is wrapped in `q … Q` first — a scan
//! stream that ends inside an unbalanced `q`/`cm` would otherwise drag
//! our coordinates along with its transform.

use std::collections::{BTreeSet, HashMap};

use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream};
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

/// The fonts for the characters Helvetica has no code for. They draw nothing;
/// what a character is, for search and copy, is told by their `/ToUnicode`.
/// Type 3, so that the "font" is whole in the file with no font program: a
/// reader must not look for one that has all the alphabets.
#[derive(Default)]
struct BlankFonts {
    /// Every character used, in order of appearance: 256 to a font.
    characters: Vec<char>,
    codes: HashMap<char, usize>,
    fonts: Vec<ObjectId>,
}

const PER_FONT: usize = 256;

impl BlankFonts {
    fn code(&mut self, document: &mut Document, character: char) -> (usize, u8) {
        let next = self.characters.len();
        let index = *self.codes.entry(character).or_insert(next);
        if index == next {
            self.characters.push(character);
            if index / PER_FONT == self.fonts.len() {
                self.fonts.push(document.new_object_id());
            }
        }
        (index / PER_FONT, (index % PER_FONT) as u8)
    }

    fn resource(font: usize) -> String {
        format!("{FONT_RESOURCE}{font}")
    }

    /// Writes the fonts, now that all their characters are known.
    fn finish(self, document: &mut Document) {
        if self.fonts.is_empty() {
            return;
        }
        let advance = (APPROXIMATE_GLYPH_WIDTH * 1000.0) as i64;
        let glyph =
            document.add_object(Stream::new(Dictionary::new(), format!("{advance} 0 d0").into_bytes()));
        for (id, characters) in self.fonts.into_iter().zip(self.characters.chunks(PER_FONT)) {
            let mut cmap = Stream::new(Dictionary::new(), to_unicode(characters));
            let _ = cmap.compress();
            let cmap = document.add_object(cmap);
            let mut names = vec![Object::Integer(0)];
            names.extend((0..characters.len()).map(|code| Object::Name(format!("g{code}").into_bytes())));
            let glyphs: Dictionary =
                (0..characters.len()).map(|code| (format!("g{code}"), Object::Reference(glyph))).collect();
            let font = dictionary! {
                "Type" => "Font",
                "Subtype" => "Type3",
                "FontBBox" => vec![0.into(), 0.into(), advance.into(), 1000.into()],
                "FontMatrix" => vec![0.001.into(), 0.into(), 0.into(), 0.001.into(), 0.into(), 0.into()],
                "CharProcs" => glyphs,
                "Encoding" => dictionary! { "Type" => "Encoding", "Differences" => names },
                "FirstChar" => 0,
                "LastChar" => characters.len() as i64 - 1,
                "Widths" => vec![Object::Integer(advance); characters.len()],
                "Resources" => Dictionary::new(),
                "ToUnicode" => Object::Reference(cmap),
            };
            document.objects.insert(id, Object::Dictionary(font));
        }
    }
}

/// Which character each code stands for.
fn to_unicode(characters: &[char]) -> Vec<u8> {
    let mut cmap = String::from(
        "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n\
         /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
         /CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n\
         1 begincodespacerange\n<00> <FF>\nendcodespacerange\n",
    );
    // At most 100 in each block, or readers drop them in silence.
    let codes: Vec<(usize, &char)> = characters.iter().enumerate().collect();
    for block in codes.chunks(100) {
        cmap.push_str(&format!("{} beginbfchar\n", block.len()));
        for (code, character) in block {
            let units: String =
                character.encode_utf16(&mut [0; 2]).iter().map(|unit| format!("{unit:04X}")).collect();
            cmap.push_str(&format!("<{code:02X}> <{units}>\n"));
        }
        cmap.push_str("endbfchar\n");
    }
    cmap.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    cmap.into_bytes()
}

/// Whether a character is written from right to left. Glyphs lie on the page
/// as they are seen, so words of these go in backwards: readers turn them.
fn right_to_left(character: char) -> bool {
    matches!(u32::from(character), 0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF | 0x10800..=0x10FFF | 0x1E800..=0x1EFFF)
}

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

    // One shared font object: Helvetica with WinAnsi for Latin-1 text
    // (Spanish included); words with anything beyond go in `blank`.
    let mut blank = BlankFonts::default();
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

        let (content, used) = layer_content(document, page_id, layer, &mut blank)?;
        for font in used {
            add_font_resource(document, page_id, blank.fonts[font], &BlankFonts::resource(font))?;
        }
        let mut stream = Stream::new(Dictionary::new(), content);
        // A page of recognized words is mostly ASCII and Flates to ~20%.
        // Best-effort: an uncompressed layer is still valid.
        let _ = stream.compress();
        let stream_id = document.add_object(stream);
        wrap_and_append_content(document, page_id, stream_id)?;
    }
    blank.finish(document);
    Ok(())
}

/// Builds the invisible-text content stream for one page, and says which of
/// the blank fonts it uses.
fn layer_content(
    document: &mut Document,
    page_id: ObjectId,
    layer: &PageText,
    blank: &mut BlankFonts,
) -> Result<(Vec<u8>, BTreeSet<usize>), WriteError> {
    let mut used = BTreeSet::new();
    let (box_x0, box_y1) = page_box_top_left(document, page_id)?;

    // Raw bytes, not a Rust String: the literal text is WinAnsi (one
    // byte per glyph) and must not get re-encoded as UTF-8 on the way.
    // `Q` closes the wrapper opened before the original content (see
    // `wrap_and_append_content`); text state then starts from defaults.
    let mut content: Vec<u8> = b"Q\nBT\n3 Tr\n".to_vec();
    for word in &layer.words {
        let count = word.text.chars().count();
        if count == 0 || word.rect.height <= 0.0 || word.rect.width <= 0.0 {
            continue;
        }
        let size = word.rect.height;
        // Stretch the word horizontally onto its recognized box.
        let natural = APPROXIMATE_GLYPH_WIDTH * size * count as f64;
        let stretch = (word.rect.width / natural * 100.0).clamp(1.0, 1000.0);
        // Baseline at the box bottom (top-left rect → PDF space flip).
        let x = box_x0 + word.rect.x;
        let y = box_y1 - word.rect.y - word.rect.height;
        content.extend_from_slice(format!("{stretch:.1} Tz\n1 0 0 1 {x:.2} {y:.2} Tm\n").as_bytes());
        // What is drawn with each font, in the order it lies on the page.
        let mut pieces: Vec<(String, Vec<u8>)> = Vec::new();
        match encode_win_ansi_checked(&word.text) {
            Some(encoded) => pieces.push((FONT_RESOURCE.to_owned(), encoded)),
            None => {
                let mut characters: Vec<char> = word.text.chars().collect();
                if characters.iter().copied().any(right_to_left) {
                    characters.reverse();
                }
                for character in characters {
                    let (font, code) = blank.code(document, character);
                    used.insert(font);
                    let resource = BlankFonts::resource(font);
                    match pieces.last_mut() {
                        Some((last, codes)) if *last == resource => codes.push(code),
                        _ => pieces.push((resource, vec![code])),
                    }
                }
            }
        }
        for (resource, codes) in pieces {
            content.extend_from_slice(format!("/{resource} {size:.2} Tf\n(").as_bytes());
            content.extend_from_slice(&escape_literal(&codes));
            content.extend_from_slice(b") Tj\n");
        }
    }
    content.extend_from_slice(b"ET\n");
    Ok((content, used))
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
