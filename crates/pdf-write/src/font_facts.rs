//! What a font of a page says about its characters: how each code reads, how
//! far it moves the pen, and whether its glyph is really in the file (a subset
//! font keeps its encoding but not the glyphs nobody used).

use std::collections::{HashMap, HashSet};

use lopdf::{Dictionary, Document, Encoding, Object, Stream};

use crate::free_text::{helvetica_advance, win_ansi};

/// How the codes of a font read.
pub(crate) enum Reading<'a> {
    Declared(Encoding<'a>),
    /// Of a substitute font this same save is still putting together.
    Own(HashMap<u16, char>),
}

/// How far each code moves the pen, in thousandths of an em.
enum Widths {
    Simple { first: usize, list: Vec<f64>, missing: f64, scale: f64 },
    Cid { default: f64, map: HashMap<u32, f64> },
    Standard(&'static str),
}

pub(crate) struct FontFacts<'a> {
    pub(crate) reading: Reading<'a>,
    /// Whether what it reads can be trusted: see [`is_reliable`].
    pub(crate) reliable: bool,
    /// The `/BaseFont` name, for picking a matching substitute font.
    pub(crate) base_font: Option<String>,
    /// Bytes of a code, or `None` when that cannot be told.
    code_length: Option<usize>,
    widths: Option<Widths>,
    glyphs: Glyphs,
}

/// Which glyphs the file has.
enum Glyphs {
    /// All it can name: not embedded, or a CID font, which only names its own.
    All,
    /// By the names each code has in `/Differences`.
    Named { program: Program, names: HashMap<u8, String>, win_ansi: bool },
    TrueType(Vec<u8>),
    Unknown,
}

enum Program {
    /// The decrypted part of a Type 1 font, and its own encoding.
    Type1 { private: Vec<u8>, builtin: HashMap<u8, String> },
    Compact(Vec<u8>),
}

impl<'a> FontFacts<'a> {
    /// `None` when `font` is not one.
    pub(crate) fn of(document: &'a Document, font: &'a Dictionary) -> Option<Self> {
        let encoding = font.get_font_encoding(document).ok()?;
        let base_font = name_of(font, b"BaseFont");
        let composite = name_of(font, b"Subtype").as_deref() == Some("Type0");
        let (code_length, widths, glyphs) = if composite {
            // Only with these is a code the number its width is listed under.
            let direct = name_of(font, b"Encoding").as_deref() == Some("Identity-H");
            let widths = if direct { cid_widths(document, font) } else { None };
            (direct.then_some(2), widths, Glyphs::All)
        } else {
            (Some(1), simple_widths(document, font, base_font.as_deref()), glyphs_of(document, font))
        };
        Some(Self {
            reading: Reading::Declared(encoding),
            reliable: is_reliable(font),
            base_font,
            code_length,
            widths,
            glyphs,
        })
    }

    /// A substitute font that is still being put together.
    pub(crate) fn own(name: String, unicode: HashMap<u16, char>, widths: HashMap<u32, f64>) -> Self {
        Self {
            reading: Reading::Own(unicode),
            reliable: true,
            base_font: Some(name),
            code_length: Some(2),
            widths: Some(Widths::Cid { default: 0.0, map: widths }),
            glyphs: Glyphs::All,
        }
    }

    /// Splits a shown string into its codes. The whole of it is one code when
    /// it cannot be told where they end.
    pub(crate) fn codes<'b>(&self, bytes: &'b [u8]) -> impl Iterator<Item = &'b [u8]> {
        bytes.chunks(self.code_length.unwrap_or(bytes.len()).max(1))
    }

    /// The text `bytes` stand for.
    pub(crate) fn decode(&self, bytes: &[u8]) -> Option<String> {
        match &self.reading {
            Reading::Declared(encoding) => Document::decode_text(encoding, bytes).ok(),
            Reading::Own(unicode) => Some(
                bytes
                    .chunks(2)
                    .filter_map(|code| unicode.get(&u16::from_be_bytes(code.try_into().ok()?)))
                    .collect(),
            ),
        }
    }

    /// The code of `character`, only if the font can really draw it. `used`
    /// are the codes the page draws with this font.
    pub(crate) fn encode(&self, character: char, used: &HashSet<Vec<u8>>) -> Option<Vec<u8>> {
        let text = character.to_string();
        // One that is already drawn is proof enough, whatever the font says.
        let mut drawn: Vec<&Vec<u8>> =
            used.iter().filter(|code| self.decode(code).as_deref() == Some(&text)).collect();
        drawn.sort();
        if let Some(code) = drawn.first() {
            return Some((*code).clone());
        }
        let Reading::Declared(encoding) = &self.reading else { return None };
        let code = Document::encode_text(encoding, &text);
        (!code.is_empty()
            && Some(code.len()) == self.code_length
            && self.decode(&code).as_deref() == Some(&text)
            && self.has_glyph(&code, character))
        .then_some(code)
    }

    /// How far `code` moves the pen, in thousandths of an em.
    pub(crate) fn width(&self, code: &[u8]) -> Option<f64> {
        let number = code.iter().fold(0_u32, |number, &byte| number << 8 | u32::from(byte));
        match self.widths.as_ref()? {
            Widths::Simple { first, list, missing, scale } => {
                let listed = (number as usize).checked_sub(*first).and_then(|index| list.get(index));
                Some(listed.unwrap_or(missing) * scale)
            }
            Widths::Cid { default, map } => Some(*map.get(&number).unwrap_or(default)),
            Widths::Standard(face) => {
                let character = self.decode(code)?.chars().next()?;
                // A `/ToUnicode` may say anything of a code; the letter it
                // draws is the one of the encoding.
                standard_advance(face, character).or_else(|| {
                    let letter = char::from(*code.first()?);
                    letter.is_ascii_graphic().then(|| standard_advance(face, letter))?
                })
            }
        }
    }

    fn has_glyph(&self, code: &[u8], character: char) -> bool {
        match &self.glyphs {
            Glyphs::All => true,
            Glyphs::Named { program, names, win_ansi } => {
                let Some(&code) = code.first() else { return false };
                let name = names.get(&code).cloned().or_else(|| match program {
                    Program::Type1 { builtin, .. } if !win_ansi => builtin.get(&code).cloned(),
                    _ => None,
                });
                // The letters are their own names.
                let name = name.or_else(|| character.is_ascii_alphabetic().then(|| character.to_string()));
                name.is_some_and(|name| program.has(&name))
            }
            Glyphs::TrueType(program) => true_type_has(program, code, character),
            Glyphs::Unknown => self.width(code).is_some_and(|width| width > 0.0),
        }
    }
}

impl Program {
    fn has(&self, name: &str) -> bool {
        match self {
            Program::Type1 { private, .. } => {
                // `/name 123 RD …` in its list of glyphs.
                let entry = format!("/{name} ");
                private
                    .windows(entry.len() + 1)
                    .any(|window| window.starts_with(entry.as_bytes()) && window[entry.len()].is_ascii_digit())
            }
            Program::Compact(data) => ttf_parser::cff::Table::parse(data)
                .is_some_and(|table| table.glyph_index_by_name(name).is_some()),
        }
    }
}

/// Whether a TrueType program draws something for `code`.
fn true_type_has(program: &[u8], code: &[u8], character: char) -> bool {
    let (Ok(face), Some(&code)) = (ttf_parser::Face::parse(program, 0), code.first()) else {
        return false;
    };
    let Some(cmap) = face.tables().cmap else { return false };
    let code = u32::from(code);
    let glyph = cmap.subtables.into_iter().find_map(|table| {
        let wanted: &[u32] = if table.is_unicode() { &[u32::from(character)] } else { &[code, 0xF000 + code] };
        wanted.iter().find_map(|&point| table.glyph_index(point)).filter(|glyph| glyph.0 != 0)
    });
    glyph.is_some_and(|glyph| character == ' ' || face.glyph_bounding_box(glyph).is_some())
}

/// Whether lopdf's decoding of this font can be trusted. lopdf never
/// reports its own fallback, so this mirrors its logic: a `/ToUnicode` is
/// always usable; `Identity-H/V` *without* one decodes 2-byte CIDs as
/// garbage; no `/Encoding` at all makes lopdf guess StandardEncoding, which
/// is wrong for symbolic TrueType/Type0 and for subset fonts.
fn is_reliable(font: &Dictionary) -> bool {
    if font.get(b"ToUnicode").is_ok() {
        return true;
    }
    match font.get(b"Encoding") {
        Ok(Object::Name(name)) if name == b"Identity-H" || name == b"Identity-V" => false,
        Ok(_) => true, // an explicit encoding name/dict lopdf understands
        Err(_) => {
            let subtype = name_of(font, b"Subtype").unwrap_or_default();
            let base_font = name_of(font, b"BaseFont").unwrap_or_default();
            !(subtype == "TrueType" || subtype == "Type0" || has_subset_tag(&base_font))
        }
    }
}

fn has_subset_tag(base_font: &str) -> bool {
    let name = base_font.as_bytes();
    name.len() > 7 && name[6] == b'+' && name[..6].iter().all(u8::is_ascii_uppercase)
}

fn name_of(dictionary: &Dictionary, key: &[u8]) -> Option<String> {
    match dictionary.get(key) {
        Ok(Object::Name(name)) => Some(String::from_utf8_lossy(name).into_owned()),
        _ => None,
    }
}

fn number(object: &Object) -> Option<f64> {
    match object {
        Object::Integer(value) => Some(*value as f64),
        Object::Real(value) => Some(f64::from(*value)),
        _ => None,
    }
}

/// The entry `key`, wherever it is kept.
fn entry<'a>(document: &'a Document, dictionary: &'a Dictionary, key: &[u8]) -> Option<&'a Object> {
    document.dereference(dictionary.get(key).ok()?).ok().map(|(_, object)| object)
}

fn simple_widths(document: &Document, font: &Dictionary, base_font: Option<&str>) -> Option<Widths> {
    let Some(Object::Array(list)) = entry(document, font, b"Widths") else {
        // Only the standard fonts may leave them out.
        return base_font.and_then(standard_face).map(Widths::Standard);
    };
    let list = list
        .iter()
        .map(|width| document.dereference(width).ok().and_then(|(_, width)| number(width)))
        .collect::<Option<Vec<f64>>>()?;
    let first = entry(document, font, b"FirstChar").and_then(number).unwrap_or(0.0) as usize;
    let missing = entry(document, font, b"FontDescriptor")
        .and_then(|descriptor| descriptor.as_dict().ok())
        .and_then(|descriptor| entry(document, descriptor, b"MissingWidth"))
        .and_then(number)
        .unwrap_or(0.0);
    let scale = if name_of(font, b"Subtype").as_deref() == Some("Type3") {
        let matrix = entry(document, font, b"FontMatrix")?.as_array().ok()?;
        number(matrix.first()?)? * 1000.0
    } else {
        1.0
    };
    Some(Widths::Simple { first, list, missing, scale })
}

fn cid_widths(document: &Document, font: &Dictionary) -> Option<Widths> {
    let descendants = entry(document, font, b"DescendantFonts")?.as_array().ok()?;
    let descendant = document.dereference(descendants.first()?).ok()?.1.as_dict().ok()?;
    let default = entry(document, descendant, b"DW").and_then(number).unwrap_or(1000.0);
    let mut map = HashMap::new();
    let Some(Object::Array(list)) = entry(document, descendant, b"W") else {
        return Some(Widths::Cid { default, map });
    };
    // `first [w w …]` or `first last w`.
    let list: Vec<&Object> =
        list.iter().filter_map(|item| document.dereference(item).ok().map(|(_, item)| item)).collect();
    let mut rest = list.as_slice();
    while let [first, second, tail @ ..] = rest {
        let first = number(first)? as u32;
        if let Object::Array(widths) = second {
            for (offset, width) in widths.iter().enumerate() {
                map.insert(first + offset as u32, number(document.dereference(width).ok()?.1)?);
            }
            rest = tail;
        } else {
            let [width, tail @ ..] = tail else { return None };
            // Codes have two bytes, so a longer range is a broken one.
            for code in first..=(number(second)? as u32).min(0xFFFF) {
                map.insert(code, number(width)?);
            }
            rest = tail;
        }
    }
    Some(Widths::Cid { default, map })
}

fn glyphs_of(document: &Document, font: &Dictionary) -> Glyphs {
    let Some(descriptor) = entry(document, font, b"FontDescriptor").and_then(|entry| entry.as_dict().ok())
    else {
        return if name_of(font, b"Subtype").as_deref() == Some("Type3") { Glyphs::Unknown } else { Glyphs::All };
    };
    let program = |key: &[u8]| -> Option<(&Stream, Vec<u8>)> {
        let stream = entry(document, descriptor, key)?.as_stream().ok()?;
        Some((stream, stream.get_plain_content().ok()?))
    };
    if let Some((_, program)) = program(b"FontFile2") {
        return Glyphs::TrueType(program);
    }
    let program = if let Some((stream, data)) = program(b"FontFile") {
        let clear = entry(document, &stream.dict, b"Length1").and_then(number).unwrap_or(0.0) as usize;
        type1(&data, clear)
    } else if let Some((_, data)) = program(b"FontFile3") {
        // An OpenType file holds the same table inside.
        match ttf_parser::RawFace::parse(&data, 0) {
            Ok(face) => face.table(ttf_parser::Tag::from_bytes(b"CFF ")).map(|table| Program::Compact(table.to_vec())),
            Err(_) => Some(Program::Compact(data)),
        }
    } else {
        // Nothing embedded: whatever stands for it has the usual characters.
        return Glyphs::All;
    };
    let Some(program) = program else { return Glyphs::Unknown };
    let encoding = entry(document, font, b"Encoding");
    let mut names = HashMap::new();
    let mut base = encoding.and_then(|encoding| encoding.as_name().ok()).map(<[u8]>::to_vec);
    if let Some(encoding) = encoding.and_then(|encoding| encoding.as_dict().ok()) {
        base = entry(document, encoding, b"BaseEncoding").and_then(|base| base.as_name().ok()).map(<[u8]>::to_vec);
        let mut code = 0_u8;
        for item in entry(document, encoding, b"Differences").and_then(|list| list.as_array().ok()).into_iter().flatten() {
            match item {
                Object::Integer(start) => code = *start as u8,
                Object::Name(name) => {
                    names.insert(code, String::from_utf8_lossy(name).into_owned());
                    code = code.wrapping_add(1);
                }
                _ => {}
            }
        }
    }
    Glyphs::Named { program, names, win_ansi: base.is_some() }
}

/// Undoes the (well-known) encryption of the second part of a Type 1 font.
fn type1(data: &[u8], clear: usize) -> Option<Program> {
    let start = data.windows(5).position(|window| window == b"eexec")? + 5;
    let start = if clear > start && clear < data.len() {
        clear
    } else {
        start + data[start..].iter().take_while(|byte| byte.is_ascii_whitespace()).count()
    };
    let mut hidden = data.get(start..)?.to_vec();
    if hidden.iter().take(4).all(u8::is_ascii_hexdigit) {
        let digits: Vec<u8> =
            hidden.iter().filter_map(|&byte| char::from(byte).to_digit(16)).map(|digit| digit as u8).collect();
        hidden = digits.chunks_exact(2).map(|pair| pair[0] << 4 | pair[1]).collect();
    }
    let mut key = 55665_u16;
    let private = hidden
        .iter()
        .map(|&byte| {
            let plain = byte ^ (key >> 8) as u8;
            key = (u16::from(byte).wrapping_add(key)).wrapping_mul(52845).wrapping_add(22719);
            plain
        })
        .collect();
    // `dup 65 /A put`
    let head = String::from_utf8_lossy(&data[..start]);
    let words: Vec<&str> = head.split_ascii_whitespace().collect();
    let builtin = words
        .windows(4)
        .filter(|words| words[0] == "dup" && words[3] == "put")
        .filter_map(|words| Some((words[1].parse().ok()?, words[2].strip_prefix('/')?.to_owned())))
        .collect();
    Some(Program::Type1 { private, builtin })
}

/// The standard font `base_font` names.
fn standard_face(base_font: &str) -> Option<&'static str> {
    [
        "Helvetica", "Helvetica-Bold", "Helvetica-Oblique", "Helvetica-BoldOblique",
        "Times-Roman", "Times-Bold", "Times-Italic", "Times-BoldItalic",
        "Courier", "Courier-Bold", "Courier-Oblique", "Courier-BoldOblique",
    ]
    .into_iter()
    .find(|&face| face == base_font)
}

/// How far `character` moves the pen in one of the standard text fonts.
pub(crate) fn standard_advance(face: &str, character: char) -> Option<f64> {
    // The ligatures are not in WinAnsi, but the fonts have them.
    if matches!(character, '\u{FB01}' | '\u{FB02}') {
        return Some(match face {
            "Times-Roman" | "Times-Bold" | "Times-BoldItalic" => 556.0,
            "Times-Italic" => 500.0,
            "Helvetica" | "Helvetica-Oblique" => 500.0,
            "Helvetica-Bold" | "Helvetica-BoldOblique" => 611.0,
            _ => 600.0,
        });
    }
    if face.starts_with("Helvetica") {
        return helvetica_advance(character, face.contains("Bold"));
    }
    let code = win_ansi(character)?;
    let widths = match face {
        "Times-Roman" => &TIMES,
        "Times-Bold" => &TIMES_BOLD,
        "Times-Italic" => &TIMES_ITALIC,
        "Times-BoldItalic" => &TIMES_BOLD_ITALIC,
        _ => return Some(600.0), // Courier
    };
    widths.get(usize::from(code).checked_sub(32)?).map(|&width| f64::from(width))
}

// The widths of Times by WinAnsi code, from Adobe's metrics.
const TIMES: [u16; 224] = [
    250, 333, 408, 500, 500, 833, 778, 180, 333, 333, 500, 564, 250, 333, 250, 278,
    500, 500, 500, 500, 500, 500, 500, 500, 500, 500, 278, 278, 564, 564, 564, 444,
    921, 722, 667, 667, 722, 611, 556, 722, 722, 333, 389, 722, 611, 889, 722, 722,
    556, 722, 667, 556, 611, 722, 722, 944, 722, 722, 611, 333, 278, 333, 469, 500,
    333, 444, 500, 444, 500, 444, 333, 500, 500, 278, 278, 500, 278, 778, 500, 500,
    500, 500, 333, 389, 278, 500, 500, 722, 500, 500, 444, 480, 200, 480, 541, 0,
    500, 0, 333, 500, 444, 1000, 500, 500, 333, 1000, 556, 333, 889, 0, 611, 0,
    0, 333, 333, 444, 444, 350, 500, 1000, 333, 980, 389, 333, 722, 0, 444, 722,
    250, 333, 500, 500, 500, 500, 200, 500, 333, 760, 276, 500, 564, 333, 760, 333,
    400, 564, 300, 300, 333, 500, 453, 250, 333, 300, 310, 500, 750, 750, 750, 444,
    722, 722, 722, 722, 722, 722, 889, 667, 611, 611, 611, 611, 333, 333, 333, 333,
    722, 722, 722, 722, 722, 722, 722, 564, 722, 722, 722, 722, 722, 722, 556, 500,
    444, 444, 444, 444, 444, 444, 667, 444, 444, 444, 444, 444, 278, 278, 278, 278,
    500, 500, 500, 500, 500, 500, 500, 564, 500, 500, 500, 500, 500, 500, 500, 500,
];
const TIMES_BOLD: [u16; 224] = [
    250, 333, 555, 500, 500, 1000, 833, 278, 333, 333, 500, 570, 250, 333, 250, 278,
    500, 500, 500, 500, 500, 500, 500, 500, 500, 500, 333, 333, 570, 570, 570, 500,
    930, 722, 667, 722, 722, 667, 611, 778, 778, 389, 500, 778, 667, 944, 722, 778,
    611, 778, 722, 556, 667, 722, 722, 1000, 722, 722, 667, 333, 278, 333, 581, 500,
    333, 500, 556, 444, 556, 444, 333, 500, 556, 278, 333, 556, 278, 833, 556, 500,
    556, 556, 444, 389, 333, 556, 500, 722, 500, 500, 444, 394, 220, 394, 520, 0,
    500, 0, 333, 500, 500, 1000, 500, 500, 333, 1000, 556, 333, 1000, 0, 667, 0,
    0, 333, 333, 500, 500, 350, 500, 1000, 333, 1000, 389, 333, 722, 0, 444, 722,
    250, 333, 500, 500, 500, 500, 220, 500, 333, 747, 300, 500, 570, 333, 747, 333,
    400, 570, 300, 300, 333, 556, 540, 250, 333, 300, 330, 500, 750, 750, 750, 500,
    722, 722, 722, 722, 722, 722, 1000, 722, 667, 667, 667, 667, 389, 389, 389, 389,
    722, 722, 778, 778, 778, 778, 778, 570, 778, 722, 722, 722, 722, 722, 611, 556,
    500, 500, 500, 500, 500, 500, 722, 444, 444, 444, 444, 444, 278, 278, 278, 278,
    500, 556, 500, 500, 500, 500, 500, 570, 500, 556, 556, 556, 556, 500, 556, 500,
];
const TIMES_ITALIC: [u16; 224] = [
    250, 333, 420, 500, 500, 833, 778, 214, 333, 333, 500, 675, 250, 333, 250, 278,
    500, 500, 500, 500, 500, 500, 500, 500, 500, 500, 333, 333, 675, 675, 675, 500,
    920, 611, 611, 667, 722, 611, 611, 722, 722, 333, 444, 667, 556, 833, 667, 722,
    611, 722, 611, 500, 556, 722, 611, 833, 611, 556, 556, 389, 278, 389, 422, 500,
    333, 500, 500, 444, 500, 444, 278, 500, 500, 278, 278, 444, 278, 722, 500, 500,
    500, 500, 389, 389, 278, 500, 444, 667, 444, 444, 389, 400, 275, 400, 541, 0,
    500, 0, 333, 500, 556, 889, 500, 500, 333, 1000, 500, 333, 944, 0, 556, 0,
    0, 333, 333, 556, 556, 350, 500, 889, 333, 980, 389, 333, 667, 0, 389, 556,
    250, 389, 500, 500, 500, 500, 275, 500, 333, 760, 276, 500, 675, 333, 760, 333,
    400, 675, 300, 300, 333, 500, 523, 250, 333, 300, 310, 500, 750, 750, 750, 500,
    611, 611, 611, 611, 611, 611, 889, 667, 611, 611, 611, 611, 333, 333, 333, 333,
    722, 667, 722, 722, 722, 722, 722, 675, 722, 722, 722, 722, 722, 556, 611, 500,
    500, 500, 500, 500, 500, 500, 667, 444, 444, 444, 444, 444, 278, 278, 278, 278,
    500, 500, 500, 500, 500, 500, 500, 675, 500, 500, 500, 500, 500, 444, 500, 444,
];
const TIMES_BOLD_ITALIC: [u16; 224] = [
    250, 389, 555, 500, 500, 833, 778, 278, 333, 333, 500, 570, 250, 333, 250, 278,
    500, 500, 500, 500, 500, 500, 500, 500, 500, 500, 333, 333, 570, 570, 570, 500,
    832, 667, 667, 667, 722, 667, 667, 722, 778, 389, 500, 667, 611, 889, 722, 722,
    611, 722, 667, 556, 611, 722, 667, 889, 667, 611, 611, 333, 278, 333, 570, 500,
    333, 500, 500, 444, 500, 444, 333, 500, 556, 278, 278, 500, 278, 778, 556, 500,
    500, 500, 389, 389, 278, 556, 444, 667, 500, 444, 389, 348, 220, 348, 570, 0,
    500, 0, 333, 500, 500, 1000, 500, 500, 333, 1000, 556, 333, 944, 0, 611, 0,
    0, 333, 333, 500, 500, 350, 500, 1000, 333, 1000, 389, 333, 722, 0, 389, 611,
    250, 389, 500, 500, 500, 500, 220, 500, 333, 747, 266, 500, 606, 333, 747, 333,
    400, 570, 300, 300, 333, 576, 500, 250, 333, 300, 300, 500, 750, 750, 750, 500,
    667, 667, 667, 667, 667, 667, 944, 667, 667, 667, 667, 667, 389, 389, 389, 389,
    722, 722, 722, 722, 722, 722, 722, 570, 722, 722, 722, 722, 722, 611, 611, 500,
    500, 500, 500, 500, 500, 500, 722, 444, 444, 444, 444, 444, 278, 278, 278, 278,
    500, 556, 500, 500, 500, 500, 500, 570, 500, 556, 556, 556, 556, 444, 500, 444,
];
