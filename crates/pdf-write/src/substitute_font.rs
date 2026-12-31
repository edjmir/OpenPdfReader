//! The substitute fonts a text edit draws its replacement with.
//!
//! When a replacement cannot be encoded in the run's own font, it is drawn
//! with a substitute: an **installed font** that [`crate::font_choice`] picks,
//! or, when there is none, a base-14 approximation.
//!
//! **The system substitute is a Type0 / Identity-H CID font.** It cannot be
//! a simple `/TrueType` + `/WinAnsiEncoding` font, because [`subsetter`]
//! *removes the `cmap` table* and renumbers every glyph id ("you must
//! provide your own cmap table in the PDF" — its own documentation), and a
//! simple font resolves character codes through exactly that table. So the
//! text is written as **2-byte glyph ids** and a `/ToUnicode` CMap carries
//! the meaning, keeping search, copy and extraction working. The base-14
//! substitute is unchanged: a simple Type1 font drawn with WinAnsi bytes.
//!
//! **Why subset at all**: the whole font file used to be embedded, once per
//! edit. A 39.5 kB document editing 7 words across 4 fonts became 1.9 MB
//! (Adwaita Mono alone is 1.4 MB, 84% of it glyph outlines). Subsetting to
//! the glyphs actually drawn, embedding each font once, and Flate-
//! compressing the program brings that back to tens of kB.
//!
//! **Ordering.** Stream rewriting has to stay eager — a second edit on the
//! same page must see the first one's rewritten content — but the font
//! *program* can wait. [`GlyphRemapper::remap`] is idempotent and monotone,
//! so a glyph keeps its new id no matter how many glyphs join later. Hence:
//! reserve the object ids on first use, hand out ids as edits arrive, and
//! [`SubstituteFonts::finish`] subsets once, at the end, with the final
//! glyph set.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream, StringFormat};
use subsetter::GlyphRemapper;

use crate::font_choice::{self, plain_name, FontLook, Wanted};
use crate::font_facts::{standard_advance, FontFacts};
use crate::free_text::win_ansi;
use crate::system_font::{self, FontIdentity, Installed, SystemFont};
use crate::WriteError;

/// Prefix of every substitute resource name. Unusual on purpose so it
/// cannot collide with a page's own resources.
pub(crate) const RESOURCE_PREFIX: &str = "OpenPdfReaderEdit";

/// Adobe's CMap format allows at most 100 entries per `beginbfchar` block.
/// Exceeding it is the classic way a hand-rolled `/ToUnicode` fails — in
/// silence, taking search and copy with it.
const BFCHAR_CHUNK: usize = 100;

/// Default glyph width for a CID font, in thousandths of an em.
const DEFAULT_WIDTH: i64 = 1000;

/// The substitute chosen for one edit, and the exact operand to draw it.
pub(crate) struct Substitute {
    /// Resource name to select with `Tf`.
    pub(crate) resource: String,
    /// The font object, to register under the stream's `/Resources /Font`.
    pub(crate) font_id: ObjectId,
    /// The `Tj` operand: a **hex** string of 2-byte glyph ids for an
    /// embedded CID font, a **literal** WinAnsi string for base-14.
    pub(crate) text: Object,
    /// How far each character moves the pen, in thousandths of an em.
    pub(crate) advances: Vec<f64>,
    /// The name people know the font by.
    pub(crate) family: String,
    /// It is the same font, or one made to take its place: not just similar.
    pub(crate) equal: bool,
}

/// An embedded, subsetted system font: Type0/Identity-H, text written as
/// 2-byte remapped glyph ids.
struct SystemEntry {
    font: Arc<SystemFont>,
    /// Grown by every edit that uses this font; `remap` is idempotent, so
    /// ids handed to an earlier edit never move.
    remapper: GlyphRemapper,
    /// Old glyph id → the character it was first reached through. The
    /// `/ToUnicode` CMap is built from this at `finish`.
    unicode: BTreeMap<u16, char>,
    /// Reserved on first use, filled in by `finish`.
    type0_id: ObjectId,
    cid_font_id: ObjectId,
    descriptor_id: ObjectId,
    font_file_id: ObjectId,
    to_unicode_id: ObjectId,
    resource: String,
}

enum Entry {
    /// Boxed: a `SystemEntry` carries the whole font file, dwarfing the
    /// two ids of a base-14 entry.
    System(Box<SystemEntry>),
    /// A base-14 approximation, complete from the start.
    Base14 { font_id: ObjectId, resource: String },
}

/// Every substitute font one `save_with_edits` embeds.
///
/// A font is resolved once (one `fc-match` spawn, one file read), shared by
/// every edit that needs it, and *materialized* — subset, widths,
/// `/ToUnicode` — only once all edits are known, so a font used by several
/// edits is subset to the union of their glyphs.
#[derive(Default)]
pub(crate) struct SubstituteFonts {
    list: Option<Vec<Installed>>,
    /// The fonts looked for in it, misses included.
    resolved: HashMap<Wanted, Option<Arc<SystemFont>>>,
    /// The fonts chosen for how they look.
    alike: Vec<(FontLook, Arc<SystemFont>)>,
    /// One entry per distinct font *file*: "Arial" and "ArialMT" share it.
    by_file: HashMap<FontIdentity, usize>,
    /// One entry per distinct base-14 name.
    by_base14: HashMap<&'static str, usize>,
    entries: Vec<Entry>,
}

impl SubstituteFonts {
    /// Draws `text` with the best installed font there is for it, or with one of
    /// the standard ones that every viewer has. `None` when no font has it all.
    pub(crate) fn resolve(
        &mut self,
        document: &mut Document,
        base_font: Option<&str>,
        look: &FontLook,
        text: &str,
    ) -> Option<Substitute> {
        let base14 = fallback_base14(base_font);
        let writable = text.chars().all(|character| win_ansi(character).is_some());
        // It is that very font, only with more letters at hand.
        if writable && base_font.is_some_and(|name| plain_name(name) == base14) {
            return Some(Substitute { equal: true, ..self.resolve_base14(document, base14, text) });
        }
        if let Some(base_font) = base_font {
            for wanted in font_choice::same(base_font, look) {
                let font = self.installed(wanted);
                if let Some(substitute) = font.and_then(|font| self.draw(document, &font, text)) {
                    return Some(Substitute { equal: true, ..substitute });
                }
            }
            let equals: Vec<Arc<SystemFont>> =
                font_choice::equivalents(base_font, look).into_iter().filter_map(|wanted| self.installed(wanted)).collect();
            if let Some(substitute) =
                font_choice::best_equal(base_font, look, text, &equals).and_then(|font| self.draw(document, &font, text))
            {
                return Some(Substitute { equal: true, ..substitute });
            }
        }
        let equal = |family: &str| base_font.is_some_and(|name| font_choice::is_equal(name, family));
        // Any that was already found for a text like this will do for the next.
        let alike = self.alike.iter().find(|(known, font)| known == look && system_font::glyph_ids(font, text).is_some());
        let font = match alike {
            Some((_, font)) => Some(font.clone()),
            None => {
                let font = font_choice::most_alike(self.list(), look, text).map(Arc::new);
                self.alike.extend(font.iter().map(|font| (look.clone(), font.clone())));
                font
            }
        };
        let substitute = match font.and_then(|font| self.draw(document, &font, text)) {
            Some(substitute) => substitute,
            None if writable => self.resolve_base14(document, base14, text),
            None => return None,
        };
        Some(Substitute { equal: equal(&substitute.family), ..substitute })
    }

    /// What is installed.
    fn list(&mut self) -> &[Installed] {
        self.list.get_or_insert_with(Installed::all)
    }

    /// The font that is `wanted`, if it is installed. Asked and read only once.
    fn installed(&mut self, wanted: Wanted) -> Option<Arc<SystemFont>> {
        if let Some(known) = self.resolved.get(&wanted) {
            return known.clone();
        }
        let font = system_font::find(self.list(), &wanted).map(Arc::new);
        self.resolved.insert(wanted, font.clone());
        font
    }

    /// `text` drawn in an already loaded font — the typeface a text box was
    /// given. `None` when it lacks a glyph for some character.
    pub(crate) fn draw(
        &mut self,
        document: &mut Document,
        font: &Arc<SystemFont>,
        text: &str,
    ) -> Option<Substitute> {
        let index = self.entry_of(document, font.clone());
        self.encode(index, text)
    }

    /// Writes `text` as glyph ids of the system font at `index`, which will
    /// be embedded with (at least) those glyphs.
    fn encode(&mut self, index: usize, text: &str) -> Option<Substitute> {
        let Entry::System(entry) = &mut self.entries[index] else {
            return None;
        };

        // Every character must have a real glyph, or we would draw .notdef
        // boxes — base-14 is the better answer then.
        let glyphs = system_font::glyph_ids(&entry.font, text)?;
        let advances = glyphs
            .iter()
            .map(|&(_, glyph)| system_font::advance(&entry.font, glyph) as f64)
            .collect();
        let mut text = Vec::with_capacity(glyphs.len() * 2);
        for (ch, old_gid) in glyphs {
            let new_gid = entry.remapper.remap(old_gid);
            entry.unicode.entry(old_gid).or_insert(ch);
            text.extend_from_slice(&new_gid.to_be_bytes());
        }
        Some(Substitute {
            resource: entry.resource.clone(),
            font_id: entry.type0_id,
            // Hex: binary glyph ids need no literal-string escaping, and it
            // is what every Identity-H producer writes.
            text: Object::String(text, StringFormat::Hexadecimal),
            advances,
            family: entry.font.family.clone(),
            equal: false,
        })
    }

    /// Index of the entry for `font`, reserving its objects on first sight.
    /// The same file is shared however it was asked for.
    fn entry_of(&mut self, document: &mut Document, font: Arc<SystemFont>) -> usize {
        let identity = font.identity();
        if let Some(&existing) = self.by_file.get(&identity) {
            return existing;
        }
        let ids = self.reserve(document, 5);
        let mut key = format!("{}\0{}", identity.0.display(), identity.1);
        if let Some(weight) = identity.2 {
            key.push_str(&format!("\0{weight}"));
        }
        let resource = resource_name(&key);
        let index = self.entries.len();
        self.entries.push(Entry::System(Box::new(SystemEntry {
            font,
            remapper: GlyphRemapper::new(),
            unicode: BTreeMap::new(),
            type0_id: ids[0],
            cid_font_id: ids[1],
            descriptor_id: ids[2],
            font_file_id: ids[3],
            to_unicode_id: ids[4],
            resource,
        })));
        self.by_file.insert(identity, index);
        index
    }

    /// The base-14 path: byte-for-byte what this code produced before.
    fn resolve_base14(
        &mut self,
        document: &mut Document,
        base14: &'static str,
        replacement: &str,
    ) -> Substitute {
        let index = *self.by_base14.entry(base14).or_insert_with(|| {
            let font = dictionary! {
                "Type" => Object::Name(b"Font".to_vec()),
                "Subtype" => Object::Name(b"Type1".to_vec()),
                "BaseFont" => Object::Name(base14.as_bytes().to_vec()),
                "Encoding" => Object::Name(b"WinAnsiEncoding".to_vec()),
            };
            let font_id = document.add_object(font);
            self.entries.push(Entry::Base14 {
                font_id,
                resource: resource_name(base14),
            });
            self.entries.len() - 1
        });
        let (font_id, resource) = match &self.entries[index] {
            Entry::Base14 { font_id, resource } => (*font_id, resource.clone()),
            // Unreachable: `by_base14` only ever indexes Base14 entries.
            Entry::System(entry) => (entry.type0_id, entry.resource.clone()),
        };
        Substitute {
            resource,
            font_id,
            // The caller already proved this encodes (it is the gate that
            // decides a substitute is offered at all); an empty string is a
            // harmless no-op if that ever changes.
            text: Object::String(
                replacement.chars().filter_map(win_ansi).collect(),
                StringFormat::Literal,
            ),
            advances: replacement
                .chars()
                .map(|character| standard_advance(base14, character).unwrap_or(0.0))
                .collect(),
            family: base14.split('-').next().unwrap_or(base14).to_owned(),
            equal: false,
        }
    }

    /// Reserves `count` object ids as empty dictionaries.
    ///
    /// `add_object`, not `new_object_id`: an id that is merely reserved but
    /// never inserted would be a dangling reference if anything returned
    /// early before `finish`.
    fn reserve(&self, document: &mut Document, count: usize) -> Vec<ObjectId> {
        (0..count)
            .map(|_| document.add_object(Dictionary::new()))
            .collect()
    }

    /// What there is to know of the font `id` when it is one that this save
    /// is putting together: its dictionary is empty until [`Self::finish`],
    /// and a later edit of the same line has to read it.
    pub(crate) fn facts_of(&self, id: ObjectId) -> Option<FontFacts<'static>> {
        self.entries.iter().find_map(|entry| match entry {
            Entry::System(entry) if entry.type0_id == id => {
                let mut unicode = HashMap::new();
                let mut widths = HashMap::new();
                for (new, old) in entry.remapper.remapped_gids().enumerate() {
                    if let Some(&character) = entry.unicode.get(&old) {
                        unicode.insert(new as u16, character);
                    }
                    widths.insert(new as u32, system_font::advance(&entry.font, old) as f64);
                }
                Some(FontFacts::own(entry.font.postscript_name.clone(), unicode, widths))
            }
            _ => None,
        })
    }

    /// Subsets each system font to the glyphs the whole save collected,
    /// Flate-compresses the program, emits `/W` and a `/ToUnicode` CMap,
    /// and writes everything into the reserved object ids.
    ///
    /// Must run inside `apply_text_edits`, not later in `save_with_edits`:
    /// `merge::append_documents` renumbers objects and would trip over the
    /// placeholder dictionaries.
    pub(crate) fn finish(self, document: &mut Document) -> Result<(), WriteError> {
        for entry in self.entries {
            if let Entry::System(entry) = entry {
                materialize(document, *entry)?;
            }
        }
        Ok(())
    }
}

/// Writes one system font's object graph into its reserved ids.
fn materialize(document: &mut Document, entry: SystemEntry) -> Result<(), WriteError> {
    let SystemEntry {
        font,
        remapper,
        unicode,
        type0_id,
        cid_font_id,
        descriptor_id,
        font_file_id,
        to_unicode_id,
        ..
    } = entry;

    // Subsetting is the whole point, but a font that resists it must not
    // fail the save: embed the program whole and express the remapping as a
    // /CIDToGIDMap stream instead. Big, always correct, never the normal
    // path — and the map itself compresses to almost nothing.
    let subset = match font.weight {
        None => subsetter::subset(&font.bytes, font.index, &remapper),
        Some(weight) => {
            let coordinates = [(subsetter::Tag::new(b"wght"), f32::from(weight))];
            subsetter::subset_with_variations(&font.bytes, font.index, &coordinates, &remapper)
        }
    };
    let (program, cid_to_gid, subsetted) =
        match subset {
            Ok(subset) => (subset, Object::Name(b"Identity".to_vec()), true),
            // The whole file would draw its default weight, not the bold; and one
            // with CFF outlines has no such map.
            Err(error) if font.weight.is_some() || font.compact => {
                return Err(WriteError::Malformed(format!(
                    "the font {} cannot be embedded: {error}",
                    font.postscript_name
                )));
            }
            Err(_) => {
                let map_id = document.add_object(compressed_stream(cid_to_gid_map(&remapper)));
                (font.bytes.clone(), Object::Reference(map_id), false)
            }
        };

    // PDF 32000 §9.6.4: a subset's /BaseFont starts with six uppercase
    // letters and '+'. Only a real subset may claim the tag.
    let base_name = if subsetted {
        format!("{}+{}", subset_tag(&font.postscript_name), font.postscript_name)
    } else {
        font.postscript_name.clone()
    };
    let base_name = Object::Name(base_name.into_bytes());

    // Of a font with CFF outlines, only the table that has them. The subset has
    // numbered its glyphs as the codes are.
    let mut font_file = if font.compact {
        let table = ttf_parser::RawFace::parse(&program, 0)
            .ok()
            .and_then(|face| face.table(ttf_parser::Tag::from_bytes(b"CFF ")))
            .ok_or_else(|| WriteError::Malformed(format!("the font {} cannot be embedded", font.postscript_name)))?;
        Stream::new(dictionary! { "Subtype" => Object::Name(b"CIDFontType0C".to_vec()) }, table.to_vec())
    } else {
        Stream::new(dictionary! { "Length1" => Object::Integer(program.len() as i64) }, program)
    };
    // /Length1 is the *uncompressed* length per spec; compress() only
    // touches /Length. Best-effort: an uncompressed program is still valid.
    let _ = font_file.compress();
    document.set_object(font_file_id, font_file);

    let mut descriptor =
        dictionary! {
            "Type" => Object::Name(b"FontDescriptor".to_vec()),
            "FontName" => base_name.clone(),
            "Flags" => Object::Integer(font.flags),
            "FontBBox" => Object::Array(vec![
                Object::Integer(font.bbox.0),
                Object::Integer(font.bbox.1),
                Object::Integer(font.bbox.2),
                Object::Integer(font.bbox.3),
            ]),
            "ItalicAngle" => Object::Integer(font.italic_angle),
            "Ascent" => Object::Integer(font.ascent),
            "Descent" => Object::Integer(font.descent),
            "CapHeight" => Object::Integer(font.cap_height),
            "StemV" => Object::Integer(font.stem_v),
        };
    descriptor.set(if font.compact { "FontFile3" } else { "FontFile2" }, Object::Reference(font_file_id));
    document.set_object(descriptor_id, descriptor);

    let kind: &[u8] = if font.compact { b"CIDFontType0" } else { b"CIDFontType2" };
    let mut cid_font =
        dictionary! {
            "Type" => Object::Name(b"Font".to_vec()),
            "Subtype" => Object::Name(kind.to_vec()),
            "BaseFont" => base_name.clone(),
            "CIDSystemInfo" => dictionary! {
                "Registry" => Object::string_literal("Adobe"),
                "Ordering" => Object::string_literal("Identity"),
                "Supplement" => Object::Integer(0),
            },
            "FontDescriptor" => Object::Reference(descriptor_id),
            "DW" => Object::Integer(DEFAULT_WIDTH),
            "W" => widths(&font, &remapper),
        };
    if !font.compact {
        cid_font.set("CIDToGIDMap", cid_to_gid);
    }
    document.set_object(cid_font_id, cid_font);

    document.set_object(
        to_unicode_id,
        compressed_stream(to_unicode_cmap(&remapper, &unicode)),
    );

    document.set_object(
        type0_id,
        dictionary! {
            "Type" => Object::Name(b"Font".to_vec()),
            "Subtype" => Object::Name(b"Type0".to_vec()),
            "BaseFont" => base_name,
            "Encoding" => Object::Name(b"Identity-H".to_vec()),
            "DescendantFonts" => Object::Array(vec![Object::Reference(cid_font_id)]),
            "ToUnicode" => Object::Reference(to_unicode_id),
        },
    );
    Ok(())
}

/// A Flate-compressed stream (best-effort: `compress` declines when the
/// result would not be smaller).
fn compressed_stream(content: Vec<u8>) -> Stream {
    let mut stream = Stream::new(Dictionary::new(), content);
    let _ = stream.compress();
    stream
}

/// The `/W` array: advances in **new** glyph-id order, which
/// `remapped_gids` yields directly. `GlyphRemapper` assigns 0,1,2,… so a
/// single `0 [w0 w1 …]` run covers everything.
fn widths(font: &SystemFont, remapper: &GlyphRemapper) -> Object {
    let advances: Vec<Object> = remapper
        .remapped_gids()
        .map(|old| Object::Integer(system_font::advance(font, old)))
        .collect();
    Object::Array(vec![Object::Integer(0), Object::Array(advances)])
}

/// The `/ToUnicode` CMap: the 2-byte code we write (the new glyph id) → the
/// character it stands for, so search, copy and extraction keep working.
///
/// Written with a space around every token. Our own loader normalizes
/// `>>def` and `currentdict/CMap` (see
/// [`crate::text_edit::normalize_tounicode_streams`]) because lopdf's CMap
/// tokenizer chokes on them — this file must survive a *second* edit pass
/// through that loader.
///
/// Known limitation: two characters can share one glyph (U+0020/U+00A0,
/// U+00B5/U+03BC). The first one seen wins, deterministically.
fn to_unicode_cmap(remapper: &GlyphRemapper, unicode: &BTreeMap<u16, char>) -> Vec<u8> {
    // New glyph id → character, in new-id order.
    let entries: Vec<(u16, char)> = remapper
        .remapped_gids()
        .enumerate()
        .filter_map(|(new_gid, old_gid)| {
            let ch = *unicode.get(&old_gid)?;
            u16::try_from(new_gid).ok().map(|new_gid| (new_gid, ch))
        })
        .collect();

    let mut cmap = String::from(
        "/CIDInit /ProcSet findresource begin\n\
         12 dict begin\n\
         begincmap\n\
         /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
         /CMapName /Adobe-Identity-UCS def\n\
         /CMapType 2 def\n\
         1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n",
    );
    for chunk in entries.chunks(BFCHAR_CHUNK) {
        cmap.push_str(&format!("{} beginbfchar\n", chunk.len()));
        for (new_gid, ch) in chunk {
            let mut utf16 = [0u16; 2];
            let destination: String = ch
                .encode_utf16(&mut utf16)
                .iter()
                .map(|unit| format!("{unit:04X}"))
                .collect();
            cmap.push_str(&format!("<{new_gid:04X}> <{destination}>\n"));
        }
        cmap.push_str("endbfchar\n");
    }
    cmap.push_str(
        "endcmap\n\
         CMapName currentdict /CMap defineresource pop\n\
         end\nend\n",
    );
    cmap.into_bytes()
}

/// Picks the base-14 font that best approximates `base_font` for the
/// substitute run: family by name substrings, weight/slant by the usual
/// style markers. Subset prefixes (`ABCDEF+`) are ignored by virtue of
/// substring matching.
fn fallback_base14(base_font: Option<&str>) -> &'static str {
    let name = base_font.unwrap_or("").to_lowercase();
    let bold = name.contains("bold") || name.contains("black") || name.contains("heavy");
    let tex = |styles: &[&str]| styles.iter().any(|style| name.rsplit('+').next().unwrap_or("").starts_with(style));
    let bold = bold || tex(&["cmb", "sfb"]);
    let italic = name.contains("italic") || name.contains("oblique") || tex(&["cmti", "cmbxti", "sfti", "sfbi"]);
    if name.contains("courier") || name.contains("mono") {
        match (bold, italic) {
            (true, true) => "Courier-BoldOblique",
            (true, false) => "Courier-Bold",
            (false, true) => "Courier-Oblique",
            (false, false) => "Courier",
        }
    } else if name.contains("times")
        || name.contains("roman")
        || name.contains("serif")
        || name.contains("georgia")
        || name.contains("garamond")
        // The fonts of TeX, which do not say it.
        || ["cmr", "cmb", "cmti", "cmsl", "sfrm", "sfbx", "sfti", "sfbi", "sfsl"]
            .iter()
            .any(|family| name.rsplit('+').next().unwrap_or("").starts_with(family))
    {
        match (bold, italic) {
            (true, true) => "Times-BoldItalic",
            (true, false) => "Times-Bold",
            (false, true) => "Times-Italic",
            (false, false) => "Times-Roman",
        }
    } else {
        match (bold, italic) {
            (true, true) => "Helvetica-BoldOblique",
            (true, false) => "Helvetica-Bold",
            (false, true) => "Helvetica-Oblique",
            (false, false) => "Helvetica",
        }
    }
}

/// A `/CIDToGIDMap` stream: two big-endian bytes per CID giving the glyph in
/// the (unsubsetted) program. Only used when subsetting failed.
fn cid_to_gid_map(remapper: &GlyphRemapper) -> Vec<u8> {
    remapper
        .remapped_gids()
        .flat_map(|old| old.to_be_bytes())
        .collect()
}

/// Resource name of a substitute font, from its *identity*: two different fonts
/// never get the same one. The same font embedded by an earlier save may have it
/// already: [`crate::text_edit::register_font`] looks before using it.
fn resource_name(identity: &str) -> String {
    format!("{RESOURCE_PREFIX}{:016X}", fnv1a64(identity.as_bytes()))
}

/// Six uppercase letters identifying a subset, per PDF 32000 §9.6.4.
fn subset_tag(identity: &str) -> String {
    let mut hash = fnv1a64(identity.as_bytes());
    (0..6)
        .map(|_| {
            let letter = char::from(b'A' + (hash % 26) as u8);
            hash /= 26;
            letter
        })
        .collect()
}

/// FNV-1a, 64-bit: a stable, dependency-free hash. Deterministic across
/// runs, so output stays byte-reproducible.
fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::fallback_base14;
    use super::*;

    #[test]
    fn the_to_unicode_cmap_chunks_at_a_hundred_glyphs() {
        // 250 glyphs must land in 3 blocks of 100/100/50 — Adobe's CMap
        // format caps a beginbfchar block at 100 entries.
        let glyphs: Vec<u16> = (1..=250).collect();
        let remapper = GlyphRemapper::new_from_glyphs(&glyphs);
        let unicode: BTreeMap<u16, char> = glyphs
            .iter()
            .map(|&gid| (gid, char::from_u32(u32::from(gid) + 0x40).unwrap_or('x')))
            .collect();

        let cmap = String::from_utf8(to_unicode_cmap(&remapper, &unicode)).unwrap();
        let counts: Vec<&str> = cmap
            .lines()
            .filter_map(|line| line.strip_suffix(" beginbfchar"))
            .collect();
        assert_eq!(counts, ["100", "100", "50"]);
        assert_eq!(cmap.matches("endbfchar").count(), 3);

        // Must survive our own loader: lopdf's tokenizer needs the spaces.
        assert!(cmap.contains(">> def"));
        assert!(cmap.contains("currentdict /CMap"));
        assert!(!cmap.contains(">>def"));
        assert!(!cmap.contains("currentdict/CMap"));
    }

    #[test]
    fn the_cmap_maps_new_glyph_ids_not_old_ones() {
        // Remapping 7 then 3 assigns new ids 1 and 2 (0 is .notdef), so the
        // CMap must key on 0001/0002, never on the original 7/3.
        let mut remapper = GlyphRemapper::new();
        remapper.remap(7);
        remapper.remap(3);
        let unicode = BTreeMap::from([(7, 'A'), (3, 'B')]);

        let cmap = String::from_utf8(to_unicode_cmap(&remapper, &unicode)).unwrap();
        assert!(cmap.contains("<0001> <0041>"), "{cmap}");
        assert!(cmap.contains("<0002> <0042>"), "{cmap}");
        assert!(!cmap.contains("<0007>"));
    }

    #[test]
    fn subset_tags_are_six_uppercase_letters_and_stable() {
        let tag = subset_tag("OpenSans-Bold");
        assert_eq!(tag.len(), 6);
        assert!(tag.chars().all(|c| c.is_ascii_uppercase()), "{tag}");
        assert_eq!(tag, subset_tag("OpenSans-Bold"));
        assert_ne!(tag, subset_tag("OpenSans-Italic"));
    }

    #[test]
    fn resource_names_are_per_font_identity() {
        let a = resource_name("/usr/share/fonts/a.ttf\u{0}0");
        let b = resource_name("/usr/share/fonts/b.ttf\u{0}0");
        assert_ne!(a, b, "distinct fonts must not share a resource name");
        assert_eq!(a, resource_name("/usr/share/fonts/a.ttf\u{0}0"));
        assert!(a.starts_with(RESOURCE_PREFIX));
    }

    #[test]
    fn the_cid_to_gid_map_is_big_endian_pairs_in_new_id_order() {
        let mut remapper = GlyphRemapper::new();
        remapper.remap(0x0102);
        let map = cid_to_gid_map(&remapper);
        // .notdef (0) first, then the remapped glyph.
        assert_eq!(map, vec![0x00, 0x00, 0x01, 0x02]);
    }

    #[test]
    fn fallback_font_matches_family_and_style() {
        assert_eq!(fallback_base14(None), "Helvetica");
        assert_eq!(fallback_base14(Some("ABCDEF+Arial")), "Helvetica");
        assert_eq!(fallback_base14(Some("Arial-BoldMT")), "Helvetica-Bold");
        assert_eq!(fallback_base14(Some("Calibri-Italic")), "Helvetica-Oblique");
        assert_eq!(
            fallback_base14(Some("ABCDEF+TimesNewRomanPSMT")),
            "Times-Roman"
        );
        assert_eq!(
            fallback_base14(Some("TimesNewRoman-BoldItalic")),
            "Times-BoldItalic"
        );
        assert_eq!(fallback_base14(Some("Georgia-Bold")), "Times-Bold");
        assert_eq!(fallback_base14(Some("ABCDEF+SFRM1200")), "Times-Roman");
        assert_eq!(fallback_base14(Some("ABCDEF+CMBX12")), "Times-Bold");
        assert_eq!(fallback_base14(Some("CourierNewPSMT")), "Courier");
        assert_eq!(
            fallback_base14(Some("JetBrainsMono-BoldItalic")),
            "Courier-BoldOblique"
        );
    }
}
