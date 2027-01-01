//! Changing words of a line of text.
//!
//! What the user selected is found by its *decoded* text among what the
//! `Tj`/`TJ`/`'`/`"` operators of the page show, or those of a Form XObject the
//! page draws. Only the words that differ are taken away and drawn again; the
//! rest of the line keeps its codes, spacing, font and colour, and moves by the
//! exact difference in width. [`crate::text_lines`] does that part.
//!
//! **Folded matching.** Real PDFs split a visible line into several operators and
//! render spaces three incompatible ways: a space glyph, a move of the pen, or a
//! number inside a `TJ`. So the selection and the page's text are **folded**
//! ([`fold_char`]): whitespace, soft hyphens and zero-width spaces are dropped,
//! ligatures expand to their letters, typographic quotes and hyphens map to ASCII.
//! A match may span consecutive operators of one stream. When it starts or ends
//! inside a ligature, the letters of it that were not selected are drawn again.
//!
//! **Match spaces**: the page's `/Contents` (an array is one space) and every
//! Form XObject it draws via `Do` (recursively, bounded). **An XObject reachable
//! from more than one page is refused** ([`TextEditability::SharedAcrossPages`]),
//! and so is a content stream that two pages share.
//!
//! The new text is drawn in the font of the old one only if every character is in
//! that font, glyph included: see [`crate::font_facts`]. A space the font lacks is
//! a move of the pen. Anything else needs a substitute font, and the user's yes.
//!
//! **Nothing is changed when the result is not certain** ([`UnsafeEdit`]).

use std::collections::{HashMap, HashSet};
use std::path::Path;

use lopdf::content::Operation;
use lopdf::{Dictionary, Document, Object, ObjectId};
use pdf_core::{TextAlignment, TextEdit};

use crate::annotations::{shift_annotations, PageFrame};
use crate::content_stream::{ContentStream, MAX_STREAM_BYTES};
use crate::font_facts::FontFacts;
use crate::pages::materialize_inherited;
use crate::font_choice::{embedded_again, FontLook};
use crate::substitute_font::{SubstituteFonts, RESOURCE_PREFIX};
use crate::text_layer::add_font_resource;
use crate::text_lines::{Bounds, Crowding, EditedLine, Insertion, Layout, LineChange, LineShift, Part, Place};
use crate::{Change, WriteError};

/// How deep `Do` chains are followed (page → XObject → nested XObject …).
const MAX_XOBJECT_DEPTH: usize = 4;

/// Whether a requested replacement can be carried out (the app checks this
/// before accepting an edit, to give a precise message).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextEditability {
    /// The run was located and the replacement is fully representable.
    Ok,
    /// The run was located, but its font cannot represent the replacement —
    /// a substitute base-14 font can. Applying needs the user's confirmation
    /// ([`pdf_core::TextEdit::allow_fallback_font`]) since the edited text's
    /// typeface will visibly differ.
    OkWithFallbackFont,
    /// No text run on the page contains the selected text.
    NotFound,
    /// The run's font cannot represent some replacement character (e.g. a
    /// subset font missing that glyph); applying would drop it.
    UnsupportedChars,
    /// The match lies inside a Form XObject drawn by more than one page;
    /// editing it would silently change the other pages too.
    SharedAcrossPages,
    /// The text was not found *and* the page uses fonts whose text the
    /// editor cannot decode (symbolic/subset fonts without a usable
    /// encoding) — the selection likely lives in one of those.
    UndecodableFont,
    /// Justified, the spaces between its words would be too wide or too narrow.
    BadSpacing,
    /// Changing it could damage the rest of the page.
    Unsafe(UnsafeEdit),
}

/// Why a text cannot be changed without risk for what is around it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnsafeEdit {
    /// The words that change are on more than one line.
    SeveralLines,
    /// The text is not drawn: it lies over a picture, as after OCR.
    Invisible,
    /// The file does not say how wide the letters are, or sets them in a way
    /// that is not a line from left to right.
    UnknownPlace,
    /// Something else is drawn in the middle of the words that change.
    Interleaved,
    /// The page says what this text is in a way that cannot be changed in part.
    SpokenText,
    /// The page has something that could not be written back as it was.
    Unreadable,
}

/// What a change to a text would do.
#[derive(Debug, Clone)]
pub struct TextEditReview {
    pub verdict: TextEditability,
    /// What the reader should be warned of first.
    pub crowding: Crowding,
    /// How the rest of the line moves, if the change can be made.
    pub shift: Option<LineShift>,
    /// How the line seems to be aligned, or how it was the last time it was
    /// edited; whatever the edit asks for.
    pub alignment: TextAlignment,
    /// The font of the new words, when theirs lacks some letter.
    pub substitute: Option<SubstituteUsed>,
}

/// A font that takes the place of the one the text had.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubstituteUsed {
    /// The name people know it by.
    pub family: String,
    /// It is of the same family or was made to take its place, as Latin Modern of
    /// Computer Modern. If not, it only looks similar.
    pub equal: bool,
    /// The characters that the other one lacks, once each.
    pub missing: String,
}

/// Works around lopdf CMap-tokenizer quirks: compact serializers
/// (Elsevier's among them, so a large share of scientific papers) glue
/// tokens together — `/CIDSystemInfo<<...>>def` and
/// `currentdict/CMap defineresource` — which makes lopdf's ToUnicode parse
/// fail *silently*: the font falls back to StandardEncoding, its text
/// decodes to nothing, and no selection ever matches. Inserting the space
/// is token-equivalent PostScript, so every CMap-looking stream is
/// normalized in memory right after load. (If the pinning test in
/// `tests/text_edit.rs` ever reports the raw file works, lopdf fixed the
/// quirks and this pass can retire.)
pub fn normalize_tounicode_streams(document: &mut Document) {
    let ids: Vec<ObjectId> = document.objects.keys().copied().collect();
    for id in ids {
        let Ok(stream) = document.get_object(id).and_then(Object::as_stream) else {
            continue;
        };
        if matches!(stream.dict.get(b"Subtype"), Ok(Object::Name(kind)) if kind == b"Image") {
            continue;
        }
        let Ok(plain) = stream.get_plain_content_with_limit(MAX_STREAM_BYTES) else {
            continue;
        };
        if !plain.windows(9).any(|window| window == b"begincmap") {
            continue;
        }
        // Neither pattern can occur inside a CMap's hex strings, so the
        // blind byte replace is safe.
        let fixed = replace_bytes(&plain, b">>def", b">> def");
        let fixed = replace_bytes(&fixed, b"currentdict/CMap", b"currentdict /CMap");
        if fixed != plain {
            if let Ok(stream) = document.get_object_mut(id).and_then(Object::as_stream_mut) {
                stream.set_plain_content(fixed);
            }
        }
    }
}

/// Byte-level replace (content streams and CMaps are raw bytes — never
/// routed through a Rust `String`).
fn replace_bytes(haystack: &[u8], needle: &[u8], replacement: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(haystack.len());
    let mut index = 0;
    while index < haystack.len() {
        if haystack[index..].starts_with(needle) {
            out.extend_from_slice(replacement);
            index += needle.len();
        } else {
            out.push(haystack[index]);
            index += 1;
        }
    }
    out
}

/// Applies each edit to its (source-order) page, one after the other: each one
/// finds the page as the ones before left it. One that cannot be made fails (the
/// app asks first: [`review_text_edit`]).
pub(crate) fn apply_text_edits(
    document: &mut Document,
    edits: &[TextEdit],
) -> Result<(), WriteError> {
    if edits.is_empty() {
        return Ok(());
    }
    normalize_tounicode_streams(document);
    // One cache for the whole save: each substitute font is resolved once,
    // shared by every edit that needs it, and only *materialized* at the
    // end — so a font used by several edits is subset to the union of their
    // glyphs.
    let mut fonts = SubstituteFonts::default();
    let mut lines = EditedLines::default();
    for edit in edits {
        change_text(document, edit, &mut fonts, &mut lines, edit.allow_fallback_font)?;
    }
    // Must run here, not later in `save_with_edits`: `merge::append_documents`
    // renumbers objects and would trip over the placeholder dictionaries.
    fonts.finish(document)
}

/// Whether `edit` can be made on `source` as it is. See [`review_text_edit`].
pub fn check_text_edit(
    source: &Path,
    password: Option<&str>,
    edit: &TextEdit,
) -> TextEditability {
    review_text_edit(source, password, &[], edit).verdict
}

/// What `edit` would do to `source` (decrypted with `password` when needed)
/// once the `earlier` ones are made. The app asks before accepting an edit.
pub fn review_text_edit(
    source: &Path,
    password: Option<&str>,
    earlier: &[TextEdit],
    edit: &TextEdit,
) -> TextEditReview {
    let refused = |verdict| TextEditReview {
        verdict,
        crowding: Crowding::default(),
        shift: None,
        alignment: TextAlignment::default(),
        substitute: None,
    };
    let Ok(mut document) = crate::encrypt::load(source, password) else {
        return refused(TextEditability::NotFound);
    };
    normalize_tounicode_streams(&mut document);
    let mut fonts = SubstituteFonts::default();
    let mut lines = EditedLines::default();
    for earlier in earlier {
        if change_text(&mut document, earlier, &mut fonts, &mut lines, true).is_err() {
            return refused(TextEditability::NotFound);
        }
    }
    match find_and_change(&mut document, edit, &mut fonts, &mut lines, true) {
        Ok(Ok(review)) => review,
        Ok(Err(verdict)) => refused(verdict),
        Err(_) => refused(TextEditability::Unsafe(UnsafeEdit::Unreadable)),
    }
}

/// Whether `original` occurs in the text of `page` (folded matching,
/// possibly spanning consecutive operators). Read-only; used by tests.
pub fn can_replace_text(document: &Document, page: usize, original: &str) -> bool {
    let Some(&page_id) = document.get_pages().get(&(page as u32 + 1)) else {
        return false;
    };
    let Ok(streams) = collect_streams(document, page_id, &SubstituteFonts::default()) else {
        return false;
    };
    streams.iter().any(|stream| !locate_all(&stream.layout, original).is_empty())
}

/// The lines that the edits before changed, by page and by the XObject they are in.
type EditedLines = HashMap<(ObjectId, Option<ObjectId>), Vec<EditedLine>>;

/// Makes one edit, or fails naming it.
fn change_text(
    document: &mut Document,
    edit: &TextEdit,
    fonts: &mut SubstituteFonts,
    lines: &mut EditedLines,
    allow_substitute: bool,
) -> Result<(), WriteError> {
    match find_and_change(document, edit, fonts, lines, allow_substitute)? {
        Ok(_) => Ok(()),
        Err(_) => Err(WriteError::NotIncluded(Change::Text {
            original: edit.original.clone(),
            replacement: edit.replacement.clone(),
        })),
    }
}

/// Finds the words of `edit` and writes the new ones in their place. The inner
/// error says why it was not done, and then nothing has changed.
fn find_and_change(
    document: &mut Document,
    edit: &TextEdit,
    fonts: &mut SubstituteFonts,
    lines: &mut EditedLines,
    allow_substitute: bool,
) -> Result<Result<TextEditReview, TextEditability>, WriteError> {
    let Some(&page_id) = document.get_pages().get(&(edit.page as u32 + 1)) else {
        return Ok(Err(TextEditability::NotFound));
    };
    // The fonts borrow the document; what comes out owns everything.
    let prepared = {
        let streams = collect_streams(document, page_id, fonts)?;
        let anchor = match &edit.anchor {
            Some(rect) => Some(Bounds(PageFrame::of(document, page_id)?.bounds(*rect))),
            None => None,
        };
        prepare(document, streams, edit, anchor)
    };
    let prepared = match prepared {
        Ok(prepared) => prepared,
        Err(verdict) => return Ok(Err(verdict)),
    };
    if is_shared(document, page_id, prepared.target) {
        return Ok(Err(TextEditability::SharedAcrossPages));
    }
    let Prepared { target, content, layout, mut change, new, spoken } = prepared;
    let show = &layout.shows[change.first().0];
    let mut substitute_font = None;
    let (mut insertion, verdict) = match new {
        NewText::Native(insertion) => (insertion, TextEditability::Ok),
        NewText::Substitute(need) => {
            // The same font may be there again, with these letters.
            let again = need.base_font.as_deref().and_then(|name| embedded_again(document, name, &need.text));
            if let Some((font_id, glyphs)) = again {
                let resource = register_font(document, page_id, target, font_id, None)?;
                let gap = change.word_gap(show);
                (Insertion::embedded(show, resource, &glyphs, &need.text, gap), TextEditability::Ok)
            } else {
                let Some(substitute) = fonts.resolve(document, need.base_font.as_deref(), &need.look, &need.text) else {
                    return Ok(Err(TextEditability::UnsupportedChars));
                };
                // It visibly changes the typeface: only with the user's yes.
                if !allow_substitute {
                    return Ok(Err(TextEditability::OkWithFallbackFont));
                }
                let resource = register_font(document, page_id, target, substitute.font_id, Some(&substitute.resource))?;
                substitute_font = Some(SubstituteUsed { family: substitute.family.clone(), equal: substitute.equal, missing: need.missing });
                (Insertion::substitute(show, &substitute, resource, &need.text), TextEditability::OkWithFallbackFont)
            }
        }
    };

    let lines = lines
        .entry(match target {
            StreamTarget::PageContent => (page_id, None),
            StreamTarget::XObject(id) => (page_id, Some(id)),
        })
        .or_default();
    let known = change.known(lines).map(|line| (line.alignment, line.origin));
    let alignment = known.map_or(change.alignment(), |(alignment, _)| alignment);
    match change.align(&layout, &mut insertion, edit.alignment, known.map(|(_, origin)| origin)) {
        Ok(line) => lines.push(line),
        Err(_) => return Ok(Err(TextEditability::BadSpacing)),
    }
    let crowding = change.crowding(&layout, &insertion);
    let mut changed = change.write(&layout, &content.operations, &insertion);
    for (index, text) in spoken {
        let mut operation = content.operations[index].clone();
        say(&mut operation, text.as_deref());
        changed.insert(index, vec![operation]);
    }
    let encoded = content.encode(changed)?;
    let mut shift = None;
    match target {
        StreamTarget::PageContent => {
            document
                .change_page_content(page_id, encoded)
                .map_err(|error| WriteError::Save(error.to_string()))?;
            compress_page_content(document, page_id);
            let moved = change.shift(PageFrame::of(document, page_id)?);
            shift_annotations(document, page_id, &moved);
            shift = Some(moved);
        }
        StreamTarget::XObject(id) => {
            let stream = document
                .get_object_mut(id)
                .and_then(Object::as_stream_mut)
                .map_err(|error| WriteError::Save(error.to_string()))?;
            stream.set_plain_content(encoded);
            // Best-effort: valid uncompressed if compression fails.
            let _ = stream.compress();
        }
    }
    Ok(Ok(TextEditReview { verdict, crowding, shift, alignment, substitute: substitute_font }))
}

/// Changes what marked content says its text is, or takes it away.
fn say(operation: &mut Operation, text: Option<&str>) {
    if let Some(Object::Dictionary(properties)) = operation.operands.get_mut(1) {
        match text {
            Some(text) => properties.set("ActualText", crate::forms::encode_text(text)),
            None => {
                properties.remove(b"ActualText");
            }
        }
    }
}

/// Flate-compresses whatever `/Contents` now points at.
///
/// `change_page_content` compresses the stream it rewrites — except when the
/// page's `/Contents` was an array of several streams, where lopdf drops in
/// a fresh *uncompressed* one and gives us no hook. `Stream::compress`
/// no-ops on a stream that already carries a `/Filter`, so this only ever
/// touches what we just wrote.
fn compress_page_content(document: &mut Document, page_id: ObjectId) {
    let ids: Vec<ObjectId> = match document.get_dictionary(page_id).map(|page| page.get(b"Contents"))
    {
        Ok(Ok(Object::Reference(id))) => vec![*id],
        Ok(Ok(Object::Array(items))) => items
            .iter()
            .filter_map(|item| item.as_reference().ok())
            .collect(),
        _ => Vec::new(),
    };
    for id in ids {
        if let Ok(stream) = document.get_object_mut(id).and_then(Object::as_stream_mut) {
            let _ = stream.compress();
        }
    }
}

/// Makes the font `font_id` usable where `target` is, and says by what name: the
/// one it already has there, or `name` unless another font has it (the same one
/// embedded by an earlier save, with other glyphs).
pub(crate) fn register_font(
    document: &mut Document,
    page_id: ObjectId,
    target: StreamTarget,
    font_id: ObjectId,
    name: Option<&str>,
) -> Result<String, WriteError> {
    if let StreamTarget::PageContent = target {
        // Never mutate a shared ancestor's /Resources.
        materialize_inherited(document, page_id)?;
    }
    let resources = match target {
        StreamTarget::PageContent => page_resources(document, page_id),
        StreamTarget::XObject(id) => document
            .get_object(id)
            .and_then(Object::as_stream)
            .ok()
            .and_then(|stream| dict_entry(document, &stream.dict, b"Resources")),
    };
    let there = resources.and_then(|resources| dict_entry(document, resources, b"Font"));
    let known = there.into_iter().flat_map(|fonts| fonts.iter());
    for (name, font) in known {
        if font.as_reference().is_ok_and(|id| id == font_id) {
            if let Ok(name) = String::from_utf8(name.clone()) {
                return Ok(name);
            }
        }
    }
    let base = name.map_or_else(|| format!("{RESOURCE_PREFIX}Again"), str::to_owned);
    let taken = |name: &str| there.is_some_and(|fonts| fonts.has(name.as_bytes()));
    let mut name = base.clone();
    let mut number = 2;
    while taken(&name) {
        name = format!("{base}x{number}");
        number += 1;
    }
    match target {
        StreamTarget::PageContent => add_font_resource(document, page_id, font_id, &name)?,
        StreamTarget::XObject(id) => add_font_resource_to_xobject(document, id, font_id, &name)?,
    }
    Ok(name)
}

/// Registers a font under a Form XObject's own `/Resources /Font`.
fn add_font_resource_to_xobject(
    document: &mut Document,
    xobject_id: ObjectId,
    font_id: ObjectId,
    name: &str,
) -> Result<(), WriteError> {
    // /Resources may be a reference to a dictionary object; adding a
    // uniquely-named font to it is safe either way.
    let resources_ref = document
        .get_object(xobject_id)
        .ok()
        .and_then(|object| object.as_stream().ok())
        .and_then(|stream| stream.dict.get(b"Resources").ok())
        .and_then(|entry| entry.as_reference().ok());

    let resources = match resources_ref {
        Some(resources_id) => document
            .get_object_mut(resources_id)
            .ok()
            .and_then(|object| object.as_dict_mut().ok())
            .ok_or_else(|| WriteError::Malformed("XObject /Resources is not a dictionary".into()))?,
        None => {
            let stream = document
                .get_object_mut(xobject_id)
                .and_then(Object::as_stream_mut)
                .map_err(|error| WriteError::Malformed(error.to_string()))?;
            if stream.dict.get(b"Resources").is_err() {
                stream
                    .dict
                    .set("Resources", Object::Dictionary(Dictionary::new()));
            }
            match stream.dict.get_mut(b"Resources") {
                Ok(Object::Dictionary(resources)) => resources,
                _ => {
                    return Err(WriteError::Malformed(
                        "XObject /Resources is not a dictionary".into(),
                    ))
                }
            }
        }
    };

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
                "XObject /Resources /Font is neither a dictionary nor a reference".into(),
            ))
        }
    };
    // Referenced /Font dictionary: same policy as the page variant — a
    // uniquely-named entry in a possibly shared dict is harmless.
    let fonts = document
        .get_object_mut(font_dict_ref)
        .ok()
        .and_then(|object| object.as_dict_mut().ok())
        .ok_or_else(|| {
            WriteError::Malformed("XObject /Resources /Font reference is not a dictionary".into())
        })?;
    fonts.set(name, Object::Reference(font_id));
    Ok(())
}

/// Which stream a rebuilt operation list belongs to.
#[derive(Clone, Copy)]
pub(crate) enum StreamTarget {
    /// The page's own `/Contents` (an array is one concatenated space).
    PageContent,
    /// A `/Subtype /Form` XObject drawn by the page.
    XObject(ObjectId),
}

/// One decodable stream in the page's match space.
struct EditStream<'a> {
    target: StreamTarget,
    content: ContentStream,
    fonts: HashMap<Vec<u8>, FontFacts<'a>>,
    layout: Layout,
    /// The part of it that shows.
    area: Bounds,
}

impl<'a> EditStream<'a> {
    fn new(
        document: &Document,
        target: StreamTarget,
        content: ContentStream,
        fonts: HashMap<Vec<u8>, FontFacts<'a>>,
        resources: Option<&Dictionary>,
        area: Bounds,
    ) -> Self {
        let xobjects = resources.and_then(|resources| dict_entry(document, resources, b"XObject"));
        let layout = Layout::read(&content.operations, &fonts, |name| {
            outline(document, xobjects?.get(name).ok()?)
        });
        Self { target, content, fonts, layout, area }
    }
}

/// The corners of what an XObject draws: the unit square for a picture, its
/// `/BBox` turned by its `/Matrix` for a form.
fn outline(document: &Document, xobject: &Object) -> Option<Vec<(f64, f64)>> {
    let stream = document.dereference(xobject).ok()?.1.as_stream().ok()?;
    if !matches!(stream.dict.get(b"Subtype"), Ok(Object::Name(kind)) if kind == b"Form") {
        return Some(vec![(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)]);
    }
    let [x0, y0, x1, y1] = array(document, &stream.dict, b"BBox")?;
    let [a, b, c, d, e, f] = array(document, &stream.dict, b"Matrix").unwrap_or([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
    let corners = [(x0, y0), (x1, y0), (x1, y1), (x0, y1)];
    Some(corners.map(|(x, y)| (a * x + c * y + e, b * x + d * y + f)).to_vec())
}

/// The `N` numbers under `key`.
fn array<const N: usize>(document: &Document, dictionary: &Dictionary, key: &[u8]) -> Option<[f64; N]> {
    let items = document.dereference(dictionary.get(key).ok()?).ok()?.1.as_array().ok()?;
    let mut out = [0.0; N];
    if items.len() != N {
        return None;
    }
    for (value, item) in out.iter_mut().zip(items) {
        *value = f64::from(document.dereference(item).ok()?.1.as_float().ok()?);
    }
    Some(out)
}

/// The streams making up a page's match space: the page content first, then
/// every Form XObject it draws (recursively, bounded, deduplicated).
fn collect_streams<'a>(
    document: &'a Document,
    page_id: ObjectId,
    own: &SubstituteFonts,
) -> Result<Vec<EditStream<'a>>, WriteError> {
    let content = document
        .get_page_content_with_limit(page_id, MAX_STREAM_BYTES)
        .map_err(|error| WriteError::Malformed(error.to_string()))?;
    let content = ContentStream::decode(&content)?;
    let resources = page_resources(document, page_id);
    let font_chain: Vec<&Dictionary> = resources
        .and_then(|resources| dict_entry(document, resources, b"Font"))
        .into_iter()
        .collect();
    let fonts = font_map(document, &font_chain, own);

    let mut xobject_streams = Vec::new();
    let mut visited = HashSet::new();
    let mut walk = XObjectWalk {
        own,
        streams: &mut xobject_streams,
        visited: &mut visited,
        depth: 0,
    };
    collect_xobject_streams(document, &content, resources, &font_chain, &mut walk);

    let area = Bounds(PageFrame::of(document, page_id)?.edges());
    let page = EditStream::new(document, StreamTarget::PageContent, content, fonts, resources, area);
    let mut streams = vec![page];
    streams.append(&mut xobject_streams);
    Ok(streams)
}

/// Mutable state of the `Do` walk: what has been collected, what has been
/// seen (cycle guard) and how deep we are.
struct XObjectWalk<'a, 'w> {
    own: &'w SubstituteFonts,
    streams: &'w mut Vec<EditStream<'a>>,
    visited: &'w mut HashSet<ObjectId>,
    depth: usize,
}

/// Walks `content` for `Do` operators and appends an [`EditStream`] per
/// decodable Form XObject, recursing into nested ones. XObject-local fonts
/// shadow the inherited chain; an undecodable XObject is skipped (its text
/// is simply not in the match space).
fn collect_xobject_streams<'a>(
    document: &'a Document,
    content: &ContentStream,
    resources: Option<&'a Dictionary>,
    font_chain: &[&'a Dictionary],
    walk: &mut XObjectWalk<'a, '_>,
) {
    if walk.depth >= MAX_XOBJECT_DEPTH {
        return;
    }
    let Some(resources) = resources else { return };
    let Some(xobjects) = dict_entry(document, resources, b"XObject") else {
        return;
    };
    for operation in &content.operations {
        if operation.operator != "Do" {
            continue;
        }
        let Some(Object::Name(name)) = operation.operands.first() else {
            continue;
        };
        let Ok(Object::Reference(id)) = xobjects.get(name) else {
            continue;
        };
        let Ok(stream) = document
            .get_object(*id)
            .and_then(Object::as_stream)
        else {
            continue;
        };
        if !matches!(stream.dict.get(b"Subtype"), Ok(Object::Name(kind)) if kind == b"Form") {
            continue;
        }
        if !walk.visited.insert(*id) {
            continue; // drawn twice on this page: one stream is enough
        }
        let Ok(bytes) = stream.get_plain_content_with_limit(MAX_STREAM_BYTES) else {
            continue;
        };
        let Ok(xobject_content) = ContentStream::decode(&bytes) else {
            continue;
        };
        let xobject_resources = stream
            .dict
            .get(b"Resources")
            .ok()
            .and_then(|object| deref_dict(document, object));
        let mut chain = font_chain.to_vec();
        if let Some(fonts) =
            xobject_resources.and_then(|resources| dict_entry(document, resources, b"Font"))
        {
            chain.push(fonts);
        }
        let fonts = font_map(document, &chain, walk.own);
        walk.depth += 1;
        collect_xobject_streams(document, &xobject_content, xobject_resources, &chain, walk);
        walk.depth -= 1;
        let Some(area) = array(document, &stream.dict, b"BBox") else { continue };
        let stream = EditStream::new(
            document,
            StreamTarget::XObject(*id),
            xobject_content,
            fonts,
            xobject_resources,
            Bounds(area),
        );
        walk.streams.push(stream);
    }
}

/// Whether another page draws the same stream, and would change too.
fn is_shared(document: &Document, page_id: ObjectId, target: StreamTarget) -> bool {
    let pages = document.get_pages().into_values();
    match target {
        StreamTarget::PageContent => {
            let own = document.get_page_contents(page_id);
            pages
                .filter(|&other| other != page_id)
                .any(|other| document.get_page_contents(other).iter().any(|id| own.contains(id)))
        }
        StreamTarget::XObject(id) => {
            pages
                .filter(|&page| {
                    let mut reachable = HashSet::new();
                    gather_form_xobjects(document, page_resources(document, page), &mut reachable, 0);
                    reachable.contains(&id)
                })
                .count()
                > 1
        }
    }
}

/// Collects the Form XObject ids reachable from `resources` (nested ones
/// included, bounded like the stream walk).
fn gather_form_xobjects(
    document: &Document,
    resources: Option<&Dictionary>,
    out: &mut HashSet<ObjectId>,
    depth: usize,
) {
    if depth >= MAX_XOBJECT_DEPTH {
        return;
    }
    let Some(resources) = resources else { return };
    let Some(xobjects) = dict_entry(document, resources, b"XObject") else {
        return;
    };
    for (_, value) in xobjects.iter() {
        let Object::Reference(id) = value else { continue };
        let Ok(stream) = document.get_object(*id).and_then(Object::as_stream) else {
            continue;
        };
        if !matches!(stream.dict.get(b"Subtype"), Ok(Object::Name(kind)) if kind == b"Form") {
            continue;
        }
        if !out.insert(*id) {
            continue;
        }
        let nested = stream
            .dict
            .get(b"Resources")
            .ok()
            .and_then(|object| deref_dict(document, object));
        gather_form_xobjects(document, nested, out, depth + 1);
    }
}

/// A change that has been worked out, and owns all it needs.
struct Prepared {
    target: StreamTarget,
    content: ContentStream,
    layout: Layout,
    change: LineChange,
    new: NewText,
    /// Marked content that has to say something else: see [`LineChange::spoken`].
    spoken: Vec<(usize, Option<String>)>,
}

enum NewText {
    /// In the font of what it replaces.
    Native(Insertion),
    Substitute(SubstituteNeed),
}

/// What the font that is needed has to be like: see [`crate::font_choice`].
struct SubstituteNeed {
    text: String,
    base_font: Option<String>,
    look: FontLook,
    /// The characters that it lacks, once each.
    missing: String,
}

/// How one decoded character participates in matching.
enum Fold {
    /// Invisible for matching (whitespace, soft hyphen, zero-width space).
    Skip,
    /// Matches as itself (or a canonical ASCII stand-in).
    Keep(char),
    /// A ligature glyph matching as its letter sequence.
    Expand(&'static str),
}

/// Folds a character for matching only — replacements are encoded as typed.
/// Curated table, deliberately small: whitespace/soft-hyphen/ZWSP vanish
/// (spaces render as glyphs, `Td` moves or kerning — incomparable), Latin
/// ligatures expand, typographic quotes/hyphens map to ASCII. Em/en dashes
/// are NOT folded (visually distinct characters).
fn fold_char(ch: char) -> Fold {
    if ch.is_whitespace() || ch == '\u{00AD}' || ch == '\u{200B}' {
        return Fold::Skip;
    }
    match ch {
        '\u{FB00}' => Fold::Expand("ff"),
        '\u{FB01}' => Fold::Expand("fi"),
        '\u{FB02}' => Fold::Expand("fl"),
        '\u{FB03}' => Fold::Expand("ffi"),
        '\u{FB04}' => Fold::Expand("ffl"),
        '\u{FB05}' => Fold::Expand("ft"),
        '\u{FB06}' => Fold::Expand("st"),
        '\u{2018}' | '\u{2019}' => Fold::Keep('\''),
        '\u{201C}' | '\u{201D}' => Fold::Keep('"'),
        '\u{2010}' | '\u{2011}' => Fold::Keep('-'),
        _ => Fold::Keep(ch),
    }
}

/// Appends `ch`'s folded form to `out`.
fn push_folded(ch: char, out: &mut Vec<char>) {
    match fold_char(ch) {
        Fold::Skip => {}
        Fold::Keep(c) => out.push(c),
        Fold::Expand(s) => out.extend(s.chars()),
    }
}

/// A character of the folded text: the glyph it comes from, which of its letters
/// it is and how many it has.
struct Cell {
    character: char,
    place: Place,
    letter: usize,
    letters: usize,
}

fn fold(text: &str) -> Vec<char> {
    let mut out = Vec::new();
    for ch in text.chars() {
        push_folded(ch, &mut out);
    }
    out
}

/// The folded text of a stream, in the order it is drawn.
fn cells(layout: &Layout) -> Vec<Cell> {
    let mut cells = Vec::new();
    for (order, show) in layout.shows.iter().enumerate() {
        for (item, glyph) in show.glyphs() {
            let letters = fold(&glyph.text);
            let count = letters.len();
            cells.extend(letters.into_iter().enumerate().map(|(letter, character)| Cell {
                character,
                place: (order, item),
                letter,
                letters: count,
            }));
        }
    }
    cells
}

/// Where in `cells` the folded `needle` starts, each time it does.
fn occurrences(cells: &[Cell], needle: &[char]) -> Vec<usize> {
    let mut found = Vec::new();
    let mut start = 0;
    while !needle.is_empty() && start + needle.len() <= cells.len() {
        if cells[start..].iter().zip(needle).all(|(cell, &character)| cell.character == character) {
            found.push(start);
            start += needle.len(); // next non-overlapping occurrence
        } else {
            start += 1;
        }
    }
    found
}

fn locate_all(layout: &Layout, original: &str) -> Vec<usize> {
    occurrences(&cells(layout), &fold(original))
}

/// How bad it is that there are spaces in what was found and not in what was
/// asked for: “tres” is also in “entre sí”.
fn splits_words(layout: &Layout, found: &[Cell], original: &str) -> f64 {
    let mut starts = HashSet::new();
    let mut letters = 0;
    for word in original.split_whitespace() {
        starts.insert(letters);
        letters += fold(word).len();
    }
    let split = found.windows(2).enumerate().any(|(index, pair)| {
        pair[0].place != pair[1].place
            && !starts.contains(&(index + 1))
            && layout.is_gap(pair[0].place, pair[1].place)
    });
    if split { 1e3 } else { 0.0 }
}

/// Whether some text of the stream was skipped or cannot be trusted, which is
/// the [`TextEditability::UndecodableFont`] signal.
fn has_undecodable(stream: &EditStream) -> bool {
    stream.layout.shows.iter().any(|show| {
        !stream.fonts.get(&show.font).is_some_and(|font| font.reliable)
            || show.glyphs().any(|(_, glyph)| glyph.text.is_empty() || glyph.text.contains('\u{FFFD}'))
    })
}

/// The words that differ: how many folded characters stay before and after them,
/// and the new ones. Keeping the others keeps their font and their spacing.
fn changed_words(original: &str, replacement: &str) -> (usize, usize, String) {
    let old: Vec<&str> = original.split_whitespace().collect();
    let new: Vec<&str> = replacement.split_whitespace().collect();
    let most = old.len().min(new.len());
    let mut before = old.iter().zip(&new).take_while(|(old, new)| old == new).count();
    let mut after = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take_while(|(old, new)| old == new)
        .count()
        .min(most - before);
    // A space at an end that was not there is part of what was typed.
    let blank = |text: &str, end: bool| {
        let edge = if end { text.chars().next_back() } else { text.chars().next() };
        edge.is_some_and(char::is_whitespace)
    };
    let leading = blank(replacement, false) && !blank(original, false);
    let trailing = blank(replacement, true) && !blank(original, true);
    if leading {
        before = 0;
    }
    if trailing {
        after = 0;
    }
    // Words that are only added need one to be written next to.
    let letters = |words: &[&str]| words.iter().map(|word| fold(word).len()).sum::<usize>();
    while letters(&old[before..old.len() - after]) == 0 && before + after > 0 {
        if before > 0 {
            before -= 1;
        } else {
            after -= 1;
        }
    }
    let mut words = new[before..new.len() - after].join(" ");
    if leading && !words.is_empty() {
        words.insert(0, ' ');
    }
    if trailing && !words.is_empty() {
        words.push(' ');
    }
    (letters(&old[..before]), letters(&old[old.len() - after..]), words)
}

/// Finds the words of `edit` in the streams and works the change out. Without an
/// anchor the first occurrence wins; with one, the closest to it does, so that a
/// phrase that is there twice changes where the user selected it.
fn prepare(
    document: &Document,
    mut streams: Vec<EditStream>,
    edit: &TextEdit,
    anchor: Option<Bounds>,
) -> Result<Prepared, TextEditability> {
    let needle = fold(&edit.original);
    let mut best: Option<(f64, usize, usize)> = None;
    for (index, stream) in streams.iter().enumerate() {
        let cells = cells(&stream.layout);
        for start in occurrences(&cells, &needle) {
            let rank = splits_words(&stream.layout, &cells[start..start + needle.len()], &edit.original);
            let rank = rank + match (anchor, stream.target) {
                (None, _) => 0.0,
                // An XObject has coordinates of its own: only when the page does
                // not have the text at the selection.
                (Some(_), StreamTarget::XObject(_)) => 1e6,
                (Some(anchor), StreamTarget::PageContent) => {
                    let ends = [cells[start].place, cells[start + needle.len() - 1].place];
                    let place = Bounds::of(&ends.into_iter().filter_map(|end| stream.layout.place(end)).collect::<Vec<_>>());
                    let distance = anchor.distance(place);
                    if distance > 30.0 { 2e6 + distance } else { distance }
                }
            };
            if best.is_none_or(|(least, ..)| rank < least) {
                best = Some((rank, index, start));
            }
        }
    }
    let Some((_, index, start)) = best else {
        return Err(if streams.iter().any(has_undecodable) {
            TextEditability::UndecodableFont
        } else {
            TextEditability::NotFound
        });
    };
    let stream = streams.swap_remove(index);
    let refused = TextEditability::Unsafe;
    if !stream.content.whole {
        return Err(refused(UnsafeEdit::Unreadable));
    }
    let layout = &stream.layout;

    let (before, after, words) = changed_words(&edit.original, &edit.replacement);
    let cells = cells(layout);
    let changed = &cells[start + before..start + needle.len() - after];
    let (Some(first), Some(last)) = (changed.first(), changed.last()) else {
        return Err(TextEditability::NotFound);
    };
    // The letters of a ligature that were not selected.
    let letters = |place: Place, range: &dyn Fn(usize) -> bool| -> String {
        cells.iter().filter(|cell| cell.place == place && range(cell.letter)).map(|cell| cell.character).collect()
    };
    let mut text = letters(first.place, &|letter| letter < first.letter);
    text.push_str(&words);
    if last.letter + 1 < last.letters {
        text.push_str(&letters(last.place, &|letter| letter > last.letter));
    }

    // Written one glyph after another, these would come out garbled.
    if text.chars().any(crate::text_face::needs_shaping) {
        return Err(TextEditability::UnsupportedChars);
    }

    let mut end = last.place;
    if text.is_empty() {
        // One of the two spaces around words that go away goes too.
        let blanks = layout.shows[end.0]
            .glyphs()
            .skip_while(|(item, _)| *item <= last.place.1)
            .take_while(|(_, glyph)| !glyph.text.is_empty() && glyph.text.chars().all(char::is_whitespace));
        if let Some((item, _)) = blanks.last() {
            end.1 = item;
        }
    }
    let mut change = LineChange::plan(layout, first.place, end, stream.area).map_err(refused)?;
    if text.is_empty() {
        change.close_up(layout);
    }
    let spoken = change.spoken(layout, edit.original.trim(), edit.replacement.trim()).map_err(refused)?;

    let show = &layout.shows[first.place.0];
    let facts = stream.fonts.get(&show.font).ok_or(TextEditability::UndecodableFont)?;
    let new = match native_parts(&text, layout, &change, show, facts) {
        Some(parts) => NewText::Native(
            Insertion::native(show, facts, parts).ok_or(refused(UnsafeEdit::UnknownPlace))?,
        ),
        None => {
            let used = layout.codes_of(&show.font);
            let mut missing = String::new();
            for character in text.chars() {
                if !character.is_whitespace() && !missing.contains(character) && facts.encode(character, &used).is_none() {
                    missing.push(character);
                }
            }
            NewText::Substitute(SubstituteNeed {
                look: facts.look(document, &used),
                base_font: facts.base_font.clone(),
                text,
                missing,
            })
        }
    };
    Ok(Prepared { target: stream.target, change, new, spoken, content: stream.content, layout: stream.layout })
}

/// `text` in the font of what it replaces, if it has all of it. The spaces are as
/// wide as those of the line, whether the font has one or not.
fn native_parts(
    text: &str,
    layout: &Layout,
    change: &LineChange,
    show: &crate::text_lines::Show,
    facts: &FontFacts,
) -> Option<Vec<Part>> {
    let used = layout.codes_of(&show.font);
    let mut parts = Vec::new();
    for character in text.chars() {
        let code = facts.encode(character, &used);
        if character != ' ' {
            parts.push(Part::Code(code?));
            continue;
        }
        let gap = change.word_gap(show);
        match code {
            Some(code) => {
                let natural = show.advance(&code, facts.width(&code)?);
                let differs = change.knows_word_gap() && (gap - natural).abs() > 0.02 * show.size.abs();
                parts.push(Part::Space(code, natural, if differs { gap - natural } else { 0.0 }));
            }
            None => parts.push(Part::Gap(gap)),
        }
    }
    Some(parts)
}

/// Resolves every font of a `/Font` dictionary chain.
/// Later dictionaries shadow earlier ones (an XObject's fonts overlay the
/// page's). Borrows the document for the returned encodings' lifetime.
fn font_map<'a>(
    document: &'a Document,
    font_dicts: &[&'a Dictionary],
    own: &SubstituteFonts,
) -> HashMap<Vec<u8>, FontFacts<'a>> {
    let mut map = HashMap::new();
    for fonts in font_dicts {
        for (name, value) in fonts.iter() {
            // One this very save is putting together is not in the document yet.
            let facts = value.as_reference().ok().and_then(|id| own.facts_of(id)).or_else(|| {
                FontFacts::of(document, deref_dict(document, value)?)
            });
            if let Some(facts) = facts {
                map.insert(name.clone(), facts);
            }
        }
    }
    map
}

/// Dereferences an object expected to be a dictionary (directly or via a
/// reference).
fn deref_dict<'a>(document: &'a Document, object: &'a Object) -> Option<&'a Dictionary> {
    match object {
        Object::Reference(id) => document.get_dictionary(*id).ok(),
        Object::Dictionary(dict) => Some(dict),
        _ => None,
    }
}

/// A named entry of `dict` resolved to a dictionary (`/Resources /Font`,
/// `/Resources /XObject`, …).
fn dict_entry<'a>(
    document: &'a Document,
    dict: &'a Dictionary,
    key: &[u8],
) -> Option<&'a Dictionary> {
    deref_dict(document, dict.get(key).ok()?)
}

/// The page's `/Resources` dictionary, following `/Parent` for inherited
/// resources.
fn page_resources(document: &Document, page_id: ObjectId) -> Option<&Dictionary> {
    let mut node = page_id;
    for _ in 0..32 {
        let dict = document.get_dictionary(node).ok()?;
        if let Ok(resources) = dict.get(b"Resources") {
            return deref_dict(document, resources);
        }
        node = match dict.get(b"Parent") {
            Ok(Object::Reference(id)) => *id,
            _ => return None,
        };
    }
    None
}
