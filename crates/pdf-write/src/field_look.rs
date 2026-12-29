//! What a filled text or choice field looks like.
//!
//! The value alone is not enough: a program may draw a field from its value,
//! but the system's printing filters only draw appearances, and a field
//! without one comes out of the printer empty. So the value is drawn here, in
//! Helvetica or, if that lacks a character, in an installed font that has it.

use lopdf::{Dictionary, Document, Object, ObjectId, Stream};
use pdf_core::{FontStyle, TextLook, TextRun};

use crate::annotations::declared_size_and_color;
use crate::forms::{deref, deref_array, inherited, string_of};
use crate::free_text::{number, real, BoxFonts, FREE_TEXT_PADDING};
use crate::text_face::TextFace;
use crate::text_layout::TextLayout;
use crate::WriteError;

/// Field-flag bits (PDF 32000 table 228).
const FF_MULTILINE: i64 = 1 << 12;
const FF_PASSWORD: i64 = 1 << 13;
const FF_COMB: i64 = 1 << 24;

/// Size of the letters when the field leaves it to the program ("auto").
const AUTO_SIZE: f64 = 12.0;
const SMALLEST_AUTO_SIZE: f64 = 4.0;

/// Helvetica's capitals, in ems: a single line is centred by them.
const CAPITAL_HEIGHT: f64 = 0.718;

/// Gives `widget`, of the field `field`, an appearance showing `value`.
/// Returns false, leaving it without one, if it has no usable rectangle or no
/// font at hand draws the text.
pub(crate) fn draw_value(
    document: &mut Document,
    fonts: &mut BoxFonts,
    field: ObjectId,
    widget: ObjectId,
    value: &str,
) -> Result<bool, WriteError> {
    let Some(shape) = Shape::of(document, widget) else {
        return Ok(false);
    };
    let flags = integer(document, field, b"Ff");
    let comb = (flags & FF_COMB != 0)
        .then(|| integer(document, field, b"MaxLen"))
        .and_then(|cells| usize::try_from(cells).ok())
        .filter(|&cells| cells > 0);
    let multiline = flags & FF_MULTILINE != 0;
    // Neither of these can be drawn as they are.
    let mut text = value.replace("\r\n", "\n").replace('\r', "\n").replace('\t', " ");
    if !multiline {
        text = text.replace('\n', " ");
    }
    if flags & FF_PASSWORD != 0 {
        text = "*".repeat(text.chars().count());
    }
    let Some(face) = fonts.face_for(&text) else {
        return Ok(false);
    };

    let declared = appearance_string(document, field, widget);
    let (declared_size, color) = declared_size_and_color(&declared);
    let runs = [TextRun { len: text.len(), look: TextLook { color, ..TextLook::default() } }];
    let layout = |size: f64| {
        // Only a field of several lines breaks them.
        let width = if multiline { shape.width } else { f64::from(u16::MAX) };
        TextLayout::new(&text, &runs, size, width, |_| face.clone())
    };
    let size = declared_size.unwrap_or_else(|| {
        let mut size = if multiline { AUTO_SIZE } else { (shape.height * 0.7).min(AUTO_SIZE) };
        while size > SMALLEST_AUTO_SIZE {
            let laid_out = layout(size);
            let width = laid_out.lines.iter().map(line_width).fold(0.0, f64::max);
            let fits = width + 2.0 * FREE_TEXT_PADDING <= shape.width
                && (!multiline || laid_out.height() <= shape.height);
            if fits {
                break;
            }
            size -= 0.5;
        }
        size.max(SMALLEST_AUTO_SIZE)
    });
    let layout = layout(size);

    // Each piece: where it starts, its baseline, and its text.
    let mut pieces: Vec<(f64, f64, String)> = Vec::new();
    let middle = (shape.height - CAPITAL_HEIGHT * size) / 2.0;
    if let Some(cells) = comb.filter(|_| !multiline) {
        let cell = shape.width / cells as f64;
        for (index, character) in text.chars().take(cells).enumerate() {
            let advance = face
                .advances(&character.to_string())
                .get(&character)
                .map_or(0.0, |advance| advance * size / 1000.0);
            let x = (index as f64 + 0.5) * cell - advance / 2.0;
            pieces.push((x, middle, character.to_string()));
        }
    } else {
        let align = integer(document, field, b"Q");
        for (index, line) in layout.lines.iter().enumerate() {
            let free = shape.width - 2.0 * FREE_TEXT_PADDING - line_width(line);
            let left = match align {
                1 => free / 2.0,
                2 => free,
                _ => 0.0,
            }
            .max(0.0);
            let baseline = if multiline {
                shape.height - FREE_TEXT_PADDING - layout.baseline(index)
            } else {
                middle
            };
            for piece in &line.pieces {
                let x = FREE_TEXT_PADDING + left + piece.x;
                pieces.push((x, baseline, text[piece.range.clone()].to_owned()));
            }
        }
    }

    let mut content = shape.background(document, widget);
    let [red, green, blue] = color.components();
    content.extend_from_slice(
        format!(
            "/Tx BMC\nq\n0 0 {} {} re W n\n{red:.3} {green:.3} {blue:.3} rg\n",
            number(shape.width),
            number(shape.height)
        )
        .as_bytes(),
    );
    let mut font_resources = Dictionary::new();
    for (x, baseline, piece) in pieces {
        let (resource, font_id, operand) = fonts.encode(document, &face, &piece)?;
        font_resources.set(resource.as_str(), Object::Reference(font_id));
        content.extend_from_slice(
            format!("BT\n/{resource} {} Tf\n{} {} Td\n", number(size), number(x), number(baseline))
                .as_bytes(),
        );
        content.extend_from_slice(&operand);
        content.extend_from_slice(b" Tj\nET\n");
    }
    content.extend_from_slice(b"Q\nEMC\n");

    let mut resources = Dictionary::new();
    resources.set("Font", Object::Dictionary(font_resources));
    let mut form = Dictionary::new();
    form.set("Type", Object::Name(b"XObject".to_vec()));
    form.set("Subtype", Object::Name(b"Form".to_vec()));
    form.set(
        "BBox",
        Object::Array(vec![0.into(), 0.into(), real(shape.width), real(shape.height)]),
    );
    form.set("Matrix", Object::Array(shape.matrix.map(Object::Integer).to_vec()));
    form.set("Resources", Object::Dictionary(resources));
    let mut stream = Stream::new(form, content);
    // Best effort: an uncompressed stream is still a valid one.
    let _ = stream.compress();
    let stream_id = document.add_object(stream);
    let mut appearance = Dictionary::new();
    appearance.set("N", Object::Reference(stream_id));
    document
        .get_dictionary_mut(widget)
        .map_err(|error| WriteError::Malformed(error.to_string()))?
        .set("AP", Object::Dictionary(appearance));
    Ok(true)
}

/// Sets the default appearance the field must have, for the programs that
/// draw it anew, if it has none that names a font.
pub(crate) fn ensure_appearance_string(document: &mut Document, field: ObjectId, widget: ObjectId) {
    let declared = appearance_string(document, field, widget);
    if String::from_utf8_lossy(&declared).split_ascii_whitespace().any(|token| token == "Tf") {
        return;
    }
    if let Ok(dictionary) = document.get_dictionary_mut(field) {
        dictionary.set("DA", encode_text_plain("/Helv 0 Tf 0 g"));
    }
}

fn encode_text_plain(text: &str) -> Object {
    Object::String(text.as_bytes().to_vec(), lopdf::StringFormat::Literal)
}

/// The text of a choice as it is shown, given the value the file keeps.
pub(crate) fn shown_choice(document: &Document, field: ObjectId, value: &str) -> String {
    inherited(document, field, b"Opt")
        .and_then(|options| deref_array(document, options))
        .into_iter()
        .flatten()
        .find_map(|option| match deref(document, option)? {
            Object::Array(pair) => {
                let kept = string_of(document, pair.first()?)?;
                (kept == value).then(|| string_of(document, pair.get(1)?)).flatten()
            }
            _ => None,
        })
        .unwrap_or_else(|| value.to_owned())
}

fn line_width(line: &crate::text_layout::TextLine) -> f64 {
    line.pieces.last().map_or(0.0, |piece| piece.x + piece.width)
}

fn integer(document: &Document, field: ObjectId, key: &[u8]) -> i64 {
    match inherited(document, field, key).and_then(|object| deref(document, object)) {
        Some(Object::Integer(value)) => *value,
        _ => 0,
    }
}

/// The `/DA` string that applies: the widget's, the field's or an ancestor's,
/// or the one of the whole form.
fn appearance_string(document: &Document, field: ObjectId, widget: ObjectId) -> Vec<u8> {
    let own = document.get_dictionary(widget).ok().and_then(|widget| widget.get(b"DA").ok());
    match own.or_else(|| inherited(document, field, b"DA")).and_then(|found| deref(document, found)) {
        Some(Object::String(bytes, _)) => bytes.clone(),
        _ => Vec::new(),
    }
}

/// The room of a widget, with its text upright.
struct Shape {
    width: f64,
    height: f64,
    /// Turns it onto the page; readers fit the turned box on `/Rect`.
    matrix: [i64; 6],
}

impl Shape {
    fn of(document: &Document, widget: ObjectId) -> Option<Self> {
        let dictionary = document.get_dictionary(widget).ok()?;
        let [ax, ay, bx, by] = numbers(document, dictionary.get(b"Rect").ok()?)[..] else {
            return None;
        };
        let (width, height) = ((ax - bx).abs(), (ay - by).abs());
        if width < 1.0 || height < 1.0 {
            return None;
        }
        let turn = characteristics(document, widget)
            .and_then(|look| look.get(b"R").ok())
            .and_then(|turn| deref(document, turn))
            .and_then(|turn| turn.as_i64().ok())
            .unwrap_or(0);
        Some(match turn.rem_euclid(360) {
            90 => Self { width: height, height: width, matrix: [0, 1, -1, 0, 0, 0] },
            180 => Self { width, height, matrix: [-1, 0, 0, -1, 0, 0] },
            270 => Self { width: height, height: width, matrix: [0, -1, 1, 0, 0, 0] },
            _ => Self { width, height, matrix: [1, 0, 0, 1, 0, 0] },
        })
    }

    /// The background and the border the field asks for.
    fn background(&self, document: &Document, widget: ObjectId) -> Vec<u8> {
        let color = |key: &[u8], fill: bool| -> Option<String> {
            let values = numbers(document, characteristics(document, widget)?.get(key).ok()?);
            let operator = match (values.len(), fill) {
                (1, true) => "g",
                (1, false) => "G",
                (3, true) => "rg",
                (3, false) => "RG",
                (4, true) => "k",
                (4, false) => "K",
                _ => return None,
            };
            let values: Vec<String> = values.iter().map(|&value| number(value)).collect();
            Some(format!("{} {operator}", values.join(" ")))
        };
        let mut content = String::new();
        if let Some(color) = color(b"BG", true) {
            content += &format!("q {color} 0 0 {} {} re f Q\n", number(self.width), number(self.height));
        }
        let border = document
            .get_dictionary(widget)
            .ok()
            .and_then(|widget| deref(document, widget.get(b"BS").ok()?)?.as_dict().ok())
            .and_then(|style| deref(document, style.get(b"W").ok()?)?.as_float().ok())
            .map_or(1.0, f64::from);
        if let Some(color) = color(b"BC", false).filter(|_| border > 0.0) {
            content += &format!(
                "q {color} {} w {} {} {} {} re S Q\n",
                number(border),
                number(border / 2.0),
                number(border / 2.0),
                number(self.width - border),
                number(self.height - border)
            );
        }
        content.into_bytes()
    }
}

/// `/MK`: colours and turn of a widget.
fn characteristics(document: &Document, widget: ObjectId) -> Option<&Dictionary> {
    deref(document, document.get_dictionary(widget).ok()?.get(b"MK").ok()?)?.as_dict().ok()
}

fn numbers(document: &Document, object: &Object) -> Vec<f64> {
    deref_array(document, object)
        .into_iter()
        .flatten()
        .filter_map(|value| deref(document, value)?.as_float().ok())
        .map(f64::from)
        .collect()
}

impl BoxFonts {
    /// A plain face with every character of `text`.
    fn face_for(&mut self, text: &str) -> Option<TextFace> {
        let built_in = TextFace::built_in(FontStyle::default());
        if built_in.supports(&text.replace('\n', " ")) {
            return Some(built_in);
        }
        let text = text.replace('\n', " ");
        self.installed()
            .iter()
            .filter_map(|font| TextFace::load(font, FontStyle::default()))
            .find(|face| face.supports(&text))
    }
}
