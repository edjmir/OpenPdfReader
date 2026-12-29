//! Text replacement without reflow.
//!
//! Swaps text shown by `Tj`/`TJ`/`'`/`"` operators in a page's content
//! stream — or inside a Form XObject the page draws — keeping position and
//! font. lopdf resolves each font's encoding (WinAnsi, Standard,
//! `/Differences`, or a `/ToUnicode` CMap), so the run is located by its
//! *decoded* text — no render-to-content position mapping.
//!
//! **Folded, multi-operator matching.** Real PDFs split a visible line into
//! several show operators (one per word, sometimes per glyph) and render
//! spaces three incompatible ways — a space glyph, a `Td` move, or kerning
//! inside a `TJ` array. To match a selection reliably, both the selection
//! and the page's text are **folded** ([`fold_char`]): whitespace, soft
//! hyphens and zero-width spaces are dropped; Latin ligature glyphs expand
//! to their letter sequences (ﬁ → "fi"); typographic quotes and hyphens map
//! to their ASCII forms. The folded characters of the show operators are
//! concatenated in order and the folded `original` is found there as a
//! contiguous stretch, which may **span consecutive operators** within one
//! stream. A match boundary landing inside a ligature's expansion consumes
//! the whole source glyph (its folded chars all point at the same source
//! cell). On replace, the run's prefix before the match is kept and the
//! whole replacement is written into the *first* matched operator;
//! fully-covered later operators are emptied and the last keeps only its
//! suffix — positions come from the untouched positioning operators, so
//! nothing reflows (the replacement draws from the first operator's origin;
//! width is approximate). First match wins.
//!
//! **Match spaces**: the page's `/Contents` (an array is concatenated by
//! lopdf, so it is a single space — stream splits fall between tokens per
//! PDF 32000), plus every `/Subtype /Form` XObject the page draws via `Do`
//! (recursively, bounded), each with its own `/Resources /Font` overlaid on
//! the page's. Each stream is matched independently; a span never crosses
//! stream boundaries. **An XObject reachable from more than one page is
//! refused** ([`TextEditability::SharedAcrossPages`]) — editing a shared
//! header would silently change other pages.
//!
//! A replacement is applied only if it **round-trips** through the run
//! font's encoding — otherwise the font cannot represent some character (a
//! subset font missing that glyph) and applying would silently drop it, so
//! the edit is rejected up front instead
//! ([`TextEditability::UnsupportedChars`]). Fonts lopdf cannot decode
//! (symbolic TrueType, CID without a usable `/ToUnicode`) are flagged so a
//! failed match can be reported as [`TextEditability::UndecodableFont`]
//! rather than a generic not-found.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use lopdf::content::{Content, Operation};
use lopdf::{Dictionary, Document, Encoding, Object, ObjectId, StringFormat};
use pdf_core::TextEdit;

use crate::annotations::page_box_top_left;
use crate::pages::materialize_inherited;
use crate::substitute_font::SubstituteFonts;
use crate::text_layer::{add_font_resource, encode_win_ansi_checked};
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
        let Ok(plain) = stream.get_plain_content() else {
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

/// Applies each edit to its (source-order) page. A run that cannot be found —
/// or a replacement the font cannot represent, or a match in a shared
/// XObject — is skipped, not an error (the app validates up front via
/// [`check_text_edit`]).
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
    // glyphs. Before this, every edit embedded its own full copy.
    let mut fonts = SubstituteFonts::default();
    let pages = document.get_pages(); // 1-based page number → object id
    for edit in edits {
        if let Some(&page_id) = pages.get(&(edit.page as u32 + 1)) {
            if replace_on_page(document, page_id, edit, &mut fonts)? {
                continue;
            }
        }
        return Err(WriteError::NotIncluded(Change::Text {
            original: edit.original.clone(),
            replacement: edit.replacement.clone(),
        }));
    }
    // Must run here, not later in `save_with_edits`: `merge::append_documents`
    // renumbers objects and would trip over the placeholder dictionaries.
    fonts.finish(document)
}

/// Path-based validation: loads `source` (decrypting with `password` when
/// needed) and reports whether the edit can be carried out on its page. The
/// app calls this before accepting an edit.
pub fn check_text_edit(
    source: &Path,
    password: Option<&str>,
    edit: &TextEdit,
) -> TextEditability {
    let Ok(source_file) = crate::encrypt::resolve_source(source, password, source) else {
        return TextEditability::NotFound;
    };
    let Ok(mut document) = Document::load(source_file.path()) else {
        return TextEditability::NotFound;
    };
    normalize_tounicode_streams(&mut document);
    let document = document; // read-only from here on
    let Some(&page_id) = document.get_pages().get(&(edit.page as u32 + 1)) else {
        return TextEditability::NotFound;
    };
    let Ok(streams) = collect_streams(&document, page_id, &HashSet::new()) else {
        return TextEditability::NotFound;
    };
    let anchor = anchor_point(&document, page_id, edit);
    match prepare_replacement(&streams, &edit.original, &edit.replacement, anchor) {
        Prepared::Ready { edits } => {
            if edits_touch_shared_xobject(&document, &edits) {
                TextEditability::SharedAcrossPages
            } else if edits.iter().any(|edit| edit.fallback.is_some()) {
                TextEditability::OkWithFallbackFont
            } else {
                TextEditability::Ok
            }
        }
        Prepared::Unsupported => TextEditability::UnsupportedChars,
        Prepared::NotFound { saw_undecodable } => {
            if saw_undecodable {
                TextEditability::UndecodableFont
            } else {
                TextEditability::NotFound
            }
        }
    }
}

/// Whether `original` occurs in the text of `page` (folded matching,
/// possibly spanning consecutive operators). Read-only; used by tests.
pub fn can_replace_text(document: &Document, page: usize, original: &str) -> bool {
    let Some(&page_id) = document.get_pages().get(&(page as u32 + 1)) else {
        return false;
    };
    let Ok(streams) = collect_streams(document, page_id, &HashSet::new()) else {
        return false;
    };
    streams
        .iter()
        .any(|stream| locate(&show_ops(stream).0, original).is_some())
}

/// Rewrites the matched run(s) on `page_id`; returns whether a match was
/// replaced. The content stream is re-encoded (and re-compressed by lopdf).
fn replace_on_page(
    document: &mut Document,
    page_id: ObjectId,
    edit: &TextEdit,
    fonts: &mut SubstituteFonts,
) -> Result<bool, WriteError> {
    // Encodings borrow the document immutably; find + rebuild while the
    // borrow is live (StreamEdit owns everything), then release it.
    let prepared = {
        let streams = collect_streams(document, page_id, fonts.own_font_ids())?;
        let anchor = anchor_point(document, page_id, edit);
        prepare_replacement(&streams, &edit.original, &edit.replacement, anchor)
    };
    let Prepared::Ready { mut edits } = prepared else {
        return Ok(false); // not found or unrepresentable
    };
    if edits_touch_shared_xobject(document, &edits) {
        return Ok(false); // the app rejected this up front; never write it
    }
    // The substitute font visibly changes the edited text's typeface, so it
    // is only drawn with the user's explicit confirmation.
    if edits.iter().any(|edit| edit.fallback.is_some()) && !edit.allow_fallback_font {
        return Ok(false);
    }

    for stream_edit in &mut edits {
        attach_substitute_font(document, page_id, stream_edit, fonts)?;
    }
    for stream_edit in edits {
        let encoded = Content {
            operations: stream_edit.operations,
        }
        .encode()
        .map_err(|error| WriteError::Save(error.to_string()))?;
        match stream_edit.target {
            StreamTarget::PageContent => {
                document
                    .change_page_content(page_id, encoded)
                    .map_err(|error| WriteError::Save(error.to_string()))?;
                compress_page_content(document, page_id);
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
    }
    Ok(true)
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

/// Resolves the substitute for one rebuilt stream, registers it under the
/// edited stream's resources (the page's, or the XObject's own) and patches
/// the operation list's placeholders with the resource name and the bytes
/// that font wants.
///
/// Preference order: **the installed system font genuinely matching the
/// run's own `/BaseFont`** (the document keeps its real typeface), else the
/// base-14 approximation. The two need *different* bytes — 2-byte glyph ids
/// versus WinAnsi — which is why the encoding is decided here, with the
/// document at hand, rather than when the operators were built.
fn attach_substitute_font(
    document: &mut Document,
    page_id: ObjectId,
    stream_edit: &mut StreamEdit,
    fonts: &mut SubstituteFonts,
) -> Result<(), WriteError> {
    let Some(need) = &stream_edit.fallback else {
        return Ok(());
    };
    let substitute = fonts.resolve(
        document,
        need.base_font.as_deref(),
        need.base14,
        &need.text,
    );

    match stream_edit.target {
        StreamTarget::PageContent => {
            // Never mutate a shared ancestor's /Resources.
            materialize_inherited(document, page_id)?;
            add_font_resource(document, page_id, substitute.font_id, &substitute.resource)?;
        }
        StreamTarget::XObject(id) => {
            add_font_resource_to_xobject(document, id, substitute.font_id, &substitute.resource)?;
        }
    }

    // Fill the holes `build_stream_edit` left: which font, and the text in
    // that font's own encoding.
    if let Some(Object::Name(name)) = stream_edit
        .operations
        .get_mut(need.tf_index)
        .and_then(|operation| operation.operands.first_mut())
    {
        *name = substitute.resource.into_bytes();
    }
    if let Some(operand) = stream_edit
        .operations
        .get_mut(need.tj_index)
        .and_then(|operation| operation.operands.first_mut())
    {
        *operand = substitute.text;
    }
    Ok(())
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
enum StreamTarget {
    /// The page's own `/Contents` (an array is one concatenated space).
    PageContent,
    /// A `/Subtype /Form` XObject drawn by the page.
    XObject(ObjectId),
}

/// One decodable stream in the page's match space.
struct EditStream<'a> {
    target: StreamTarget,
    content: Content,
    fonts: HashMap<Vec<u8>, FontInfo<'a>>,
}

/// A font resource resolved to its encoding.
struct FontInfo<'a> {
    encoding: Encoding<'a>,
    /// Whether lopdf's decoding of this font can be trusted. `false` for
    /// fonts lopdf maps to a guessed StandardEncoding (symbolic TrueType or
    /// CID fonts without `/Encoding`/`/ToUnicode`, subset fonts without a
    /// `/ToUnicode`) — their decoded text is likely garbage.
    reliable: bool,
    /// The `/BaseFont` name, for picking a matching substitute font.
    base_font: Option<String>,
}

/// The streams making up a page's match space: the page content first, then
/// every Form XObject it draws (recursively, bounded, deduplicated).
fn collect_streams<'a>(
    document: &'a Document,
    page_id: ObjectId,
    skip_fonts: &HashSet<ObjectId>,
) -> Result<Vec<EditStream<'a>>, WriteError> {
    let content = Content::decode(&document.get_page_content(page_id))
        .map_err(|error| WriteError::Malformed(error.to_string()))?;
    let resources = page_resources(document, page_id);
    let font_chain: Vec<&Dictionary> = resources
        .and_then(|resources| dict_entry(document, resources, b"Font"))
        .into_iter()
        .collect();
    let fonts = font_map(document, &font_chain, skip_fonts);

    let mut xobject_streams = Vec::new();
    let mut visited = HashSet::new();
    let mut walk = XObjectWalk {
        skip_fonts,
        streams: &mut xobject_streams,
        visited: &mut visited,
        depth: 0,
    };
    collect_xobject_streams(document, &content, resources, &font_chain, &mut walk);

    let mut streams = vec![EditStream {
        target: StreamTarget::PageContent,
        content,
        fonts,
    }];
    streams.append(&mut xobject_streams);
    Ok(streams)
}

/// Mutable state of the `Do` walk: what has been collected, what has been
/// seen (cycle guard) and how deep we are.
struct XObjectWalk<'a, 'w> {
    skip_fonts: &'w HashSet<ObjectId>,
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
    content: &Content,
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
        let Ok(bytes) = stream.get_plain_content() else {
            continue;
        };
        let Ok(xobject_content) = Content::decode(&bytes) else {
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
        let fonts = font_map(document, &chain, walk.skip_fonts);
        walk.depth += 1;
        collect_xobject_streams(document, &xobject_content, xobject_resources, &chain, walk);
        walk.depth -= 1;
        walk.streams.push(EditStream {
            target: StreamTarget::XObject(*id),
            content: xobject_content,
            fonts,
        });
    }
}

/// Whether any of the rebuilt streams is a Form XObject reachable from more
/// than one page (computed lazily — only a Ready edit needs it).
fn edits_touch_shared_xobject(document: &Document, edits: &[StreamEdit]) -> bool {
    let touched: Vec<ObjectId> = edits
        .iter()
        .filter_map(|edit| match edit.target {
            StreamTarget::XObject(id) => Some(id),
            StreamTarget::PageContent => None,
        })
        .collect();
    if touched.is_empty() {
        return false;
    }
    let mut counts: HashMap<ObjectId, usize> = HashMap::new();
    for (_, page_id) in document.get_pages() {
        let mut reachable = HashSet::new();
        gather_form_xobjects(document, page_resources(document, page_id), &mut reachable, 0);
        for id in reachable {
            *counts.entry(id).or_default() += 1;
        }
    }
    touched
        .iter()
        .any(|id| counts.get(id).copied().unwrap_or(0) > 1)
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

/// The outcome of locating and encoding a replacement.
enum Prepared {
    /// Rebuilt operation lists, one per modified stream.
    Ready { edits: Vec<StreamEdit> },
    /// No stream contains the selection. `saw_undecodable` reports whether
    /// text the editor cannot decode was skipped along the way (the
    /// selection likely lives there).
    NotFound { saw_undecodable: bool },
    /// A run matched but the new text does not round-trip through its font.
    Unsupported,
}

/// A fully rebuilt operation list for one stream.
struct StreamEdit {
    target: StreamTarget,
    operations: Vec<Operation>,
    /// `Some` when the replacement is drawn with the substitute font
    /// (which must then be registered on the resources).
    fallback: Option<FallbackNeed>,
}

/// What the substitute font should be: the system font matching the run's
/// own `/BaseFont` when one is genuinely installed, else this base-14.
struct FallbackNeed {
    /// Index in `operations` of the `Tf` selecting the substitute — its
    /// name operand is a placeholder until `attach_substitute_font` runs.
    tf_index: usize,
    /// Index in `operations` of the `Tj` drawing the replacement. Its
    /// operand holds the WinAnsi bytes, which is exactly what the base-14
    /// substitute needs, so that path is patched with an identical value.
    tj_index: usize,
    /// The replacement, still to be encoded for whichever substitute wins.
    text: String,
    /// Base-14 approximation used when no system font genuinely matches.
    base14: &'static str,
    /// The run's own `/BaseFont`, for resolving the system substitute.
    base_font: Option<String>,
}

/// A text-showing operation resolved to its decoded characters and font.
#[derive(Clone)]
struct ShowOp {
    /// Index into the stream's `content.operations`.
    index: usize,
    text: Vec<char>,
    font: Vec<u8>,
    /// Index of the `Tf` operation in force (to clone for a state restore).
    tf_index: usize,
    /// Approximate text-line origin when this operation draws, in the
    /// stream's own coordinates (translation components of the text line
    /// matrix; `cm`/CTM ignored). Meaningful in page space only for the
    /// page content stream — occurrence ranking nulls it for XObjects.
    origin: (f64, f64),
}

/// The stream's `Tj`/`TJ`/`'`/`"` operations in order, each with its decoded
/// text and the font in effect. The second value reports whether any text
/// had to be skipped or distrusted (unknown font, failed decode, U+FFFD,
/// unreliable encoding) — the [`TextEditability::UndecodableFont`] signal.
fn show_ops(stream: &EditStream) -> (Vec<ShowOp>, bool) {
    let mut ops = Vec::new();
    let mut saw_undecodable = false;
    let mut font: Option<(Vec<u8>, usize)> = None; // (resource name, Tf index)
    // Text-line origin tracking: translation components only (`Tm` scale/
    // rotation and `cm` ignored — enough to tell occurrences on different
    // lines apart, which is the wrong-occurrence case that matters).
    let mut line_origin = (0.0_f64, 0.0_f64);
    let mut leading = 0.0_f64;
    for (index, operation) in stream.content.operations.iter().enumerate() {
        match operation.operator.as_str() {
            "Tf" => font = font_operand(operation).map(|name| (name, index)),
            "BT" => {
                line_origin = (0.0, 0.0);
                leading = 0.0;
            }
            "Tm" => {
                if let (Some(x), Some(y)) = (
                    number(operation.operands.get(4)),
                    number(operation.operands.get(5)),
                ) {
                    line_origin = (x, y);
                }
            }
            "Td" | "TD" => {
                if let (Some(tx), Some(ty)) = (
                    number(operation.operands.first()),
                    number(operation.operands.get(1)),
                ) {
                    if operation.operator == "TD" {
                        leading = -ty;
                    }
                    line_origin.0 += tx;
                    line_origin.1 += ty;
                }
            }
            "TL" => {
                if let Some(value) = number(operation.operands.first()) {
                    leading = value;
                }
            }
            "T*" => line_origin.1 -= leading,
            "Tj" | "TJ" | "'" | "\"" => {
                // `'` and `"` move to the next line before showing.
                if operation.operator != "Tj" && operation.operator != "TJ" {
                    line_origin.1 -= leading;
                }
                let Some((name, tf_index)) = &font else {
                    saw_undecodable = true; // text before any font selection
                    continue;
                };
                let Some(info) = stream.fonts.get(name) else {
                    saw_undecodable = true; // font resource we couldn't resolve
                    continue;
                };
                let Some(text) = operator_text(&info.encoding, operation) else {
                    saw_undecodable = true; // decode failure
                    continue;
                };
                if !info.reliable || text.contains('\u{FFFD}') {
                    // Still matchable (an ASCII-compatible builtin encoding
                    // often decodes fine), but a failed match should say
                    // "unreadable font" rather than "not found".
                    saw_undecodable = true;
                }
                ops.push(ShowOp {
                    index,
                    text: text.chars().collect(),
                    font: name.clone(),
                    tf_index: *tf_index,
                    origin: line_origin,
                });
            }
            _ => {}
        }
    }
    (ops, saw_undecodable)
}

/// The edit's anchor (selection bounding rect, top-left crop-relative) as a
/// center point in PDF page space, or `None` when the edit carries none.
fn anchor_point(document: &Document, page_id: ObjectId, edit: &TextEdit) -> Option<(f64, f64)> {
    let rect = edit.anchor.as_ref()?;
    let (box_x0, box_y1) = page_box_top_left(document, page_id).ok()?;
    Some((
        box_x0 + rect.x + rect.width / 2.0,
        box_y1 - rect.y - rect.height / 2.0,
    ))
}

/// A numeric operand as `f64`, or `None`.
fn number(operand: Option<&Object>) -> Option<f64> {
    match operand {
        Some(Object::Integer(value)) => Some(*value as f64),
        Some(Object::Real(value)) => Some(f64::from(*value)),
        _ => None,
    }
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

/// A located span: first and last `(op ordinal, char index within that op)`.
type Span = ((usize, usize), (usize, usize));

/// The first occurrence of the folded `original` in `ops` (see
/// [`locate_all`]).
fn locate(ops: &[ShowOp], original: &str) -> Option<Span> {
    locate_all(ops, original).into_iter().next()
}

/// Locates every occurrence of the folded `original` as a contiguous
/// stretch of the folded characters of `ops`, possibly spanning operators,
/// in stream order. Spans are in *source* (unfolded) cells, so a boundary
/// inside a ligature covers the whole glyph.
fn locate_all(ops: &[ShowOp], original: &str) -> Vec<Span> {
    let mut needle: Vec<char> = Vec::new();
    for ch in original.chars() {
        push_folded(ch, &mut needle);
    }
    if needle.is_empty() {
        return Vec::new();
    }
    // Flatten folded chars, remembering the source cell each came from (a
    // ligature contributes several folded chars pointing at one cell).
    let mut haystack: Vec<char> = Vec::new();
    let mut cells: Vec<(usize, usize)> = Vec::new();
    for (ord, op) in ops.iter().enumerate() {
        for (ci, &ch) in op.text.iter().enumerate() {
            let before = haystack.len();
            push_folded(ch, &mut haystack);
            for _ in before..haystack.len() {
                cells.push((ord, ci));
            }
        }
    }
    if needle.len() > haystack.len() {
        return Vec::new();
    }
    let mut spans = Vec::new();
    let mut start = 0;
    while start + needle.len() <= haystack.len() {
        if haystack[start..start + needle.len()] == needle[..] {
            spans.push((cells[start], cells[start + needle.len() - 1]));
            start += needle.len(); // next non-overlapping occurrence
        } else {
            start += 1;
        }
    }
    spans
}

/// Finds `original` across the streams and rebuilds the winning stream's
/// operation list with the replacement applied. Without an anchor the first
/// occurrence (stream order, then text order) wins — with one, the
/// occurrence whose line origin lies nearest the selection is chosen, so a
/// phrase appearing twice replaces the one the user actually selected.
/// XObject occurrences carry no page-space origin and rank last.
fn prepare_replacement(
    streams: &[EditStream],
    original: &str,
    replacement: &str,
    anchor: Option<(f64, f64)>,
) -> Prepared {
    let mut saw_undecodable = false;
    // (stream index, ops, span, page-space origin) per occurrence.
    let mut best: Option<(usize, Vec<ShowOp>, Span)> = None;
    let mut best_rank = (true, f64::INFINITY); // (origin-less, distance²)
    for (stream_index, stream) in streams.iter().enumerate() {
        let (ops, undecodable) = show_ops(stream);
        saw_undecodable |= undecodable;
        let spans = locate_all(&ops, original);
        if spans.is_empty() {
            continue;
        }
        match anchor {
            // No anchor: first occurrence overall — done searching.
            None => {
                let span = spans[0];
                return build_stream_edit(stream, &ops, span, replacement);
            }
            Some((ax, ay)) => {
                for span in spans {
                    // Only the page content's coordinates live in page
                    // space; XObject origins are meaningless here.
                    let rank = match stream.target {
                        StreamTarget::PageContent => {
                            let (ox, oy) = ops[span.0 .0].origin;
                            (false, (ox - ax).powi(2) + (oy - ay).powi(2))
                        }
                        StreamTarget::XObject(_) => (true, f64::INFINITY),
                    };
                    if best.is_none() || rank < best_rank {
                        best_rank = rank;
                        best = Some((stream_index, ops.clone(), span));
                    }
                }
            }
        }
    }
    match best {
        Some((stream_index, ops, span)) => {
            build_stream_edit(&streams[stream_index], &ops, span, replacement)
        }
        None => Prepared::NotFound { saw_undecodable },
    }
}

/// Rebuilds `stream`'s operations for a located span: the first matched
/// operator keeps its prefix and gains the whole replacement, fully-covered
/// middle operators are emptied, and the last keeps only its suffix. Each
/// new string must round-trip through its own operator's font; when only the
/// *replacement* fails that check, it is drawn with a substitute base-14
/// font instead (prefix/suffix stay in the original font) — reported via
/// [`StreamEdit::fallback`] so the caller can require user confirmation.
fn build_stream_edit(
    stream: &EditStream,
    ops: &[ShowOp],
    ((op_a, off_a), (op_b, off_b)): ((usize, usize), (usize, usize)),
    replacement: &str,
) -> Prepared {
    let mut operations = stream.content.operations.clone();
    let first = &ops[op_a];
    let prefix: String = first.text[..off_a].iter().collect();
    // In the single-operator case the suffix rides with the first operator;
    // otherwise it stays in the last matched operator, patched below.
    let single_suffix: Option<String> =
        (op_a == op_b).then(|| first.text[off_b + 1..].iter().collect());

    // Patch middle and last operators first — in place, so the later splice
    // at the first operator cannot shift their indices. (An emptied `'`
    // still performs its implicit line move — positioning must survive.)
    if op_a != op_b {
        for op in &ops[op_a + 1..op_b] {
            let Some(bytes) = encode_checked(&stream.fonts, &op.font, "") else {
                return Prepared::Unsupported;
            };
            set_operator_text(&mut operations[op.index], bytes);
        }
        let suffix: String = ops[op_b].text[off_b + 1..].iter().collect();
        let Some(bytes) = encode_checked(&stream.fonts, &ops[op_b].font, &suffix) else {
            return Prepared::Unsupported;
        };
        set_operator_text(&mut operations[ops[op_b].index], bytes);
    }

    // First operator, native path: everything in the run's own font.
    let native = match &single_suffix {
        Some(suffix) => format!("{prefix}{replacement}{suffix}"),
        None => format!("{prefix}{replacement}"),
    };
    if let Some(bytes) = encode_checked(&stream.fonts, &first.font, &native) {
        set_operator_text(&mut operations[first.index], bytes);
        return Prepared::Ready {
            edits: vec![StreamEdit {
                target: stream.target,
                operations,
                fallback: None,
            }],
        };
    }

    // The font cannot represent the replacement: draw it with a substitute
    // base-14 font, keeping prefix/suffix in the original font.
    let Some(prefix_bytes) = encode_checked(&stream.fonts, &first.font, &prefix) else {
        return Prepared::Unsupported; // even the existing prefix fails
    };
    let Some(replacement_bytes) = encode_win_ansi_checked(replacement) else {
        return Prepared::Unsupported; // not even WinAnsi can show it
    };
    let suffix_bytes = match &single_suffix {
        Some(suffix) => match encode_checked(&stream.fonts, &first.font, suffix) {
            Some(bytes) => Some(bytes),
            None => return Prepared::Unsupported,
        },
        None => None,
    };

    // [original op with prefix] [Tf substitute] [Tj replacement]
    // [Tf restore] (+ [Tj suffix] when single-operator). The original
    // operator keeps its kind so `'`/`"` side effects fire once, in place;
    // the restore is a clone of the `Tf` in force, size operand included.
    let restore_tf = operations[first.tf_index].clone();
    let size = restore_tf
        .operands
        .get(1)
        .cloned()
        .unwrap_or(Object::Integer(12));
    let mut first_op = operations[first.index].clone();
    set_operator_text(&mut first_op, prefix_bytes);
    // The substitute's name and the replacement's bytes are placeholders:
    // which font is actually installed is only knowable with the document at
    // hand, and an embedded CID substitute needs glyph ids where base-14
    // needs WinAnsi. `attach_substitute_font` fills both in.
    let mut sequence = vec![
        first_op,
        Operation::new("Tf", vec![Object::Name(Vec::new()), size]),
        Operation::new(
            "Tj",
            vec![Object::String(replacement_bytes, StringFormat::Literal)],
        ),
        restore_tf,
    ];
    if let Some(bytes) = suffix_bytes {
        sequence.push(Operation::new(
            "Tj",
            vec![Object::String(bytes, StringFormat::Literal)],
        ));
    }
    // The splice replaces one operation with `sequence`, so within
    // `operations` the substitute's Tf lands right after the original
    // operator and its Tj right after that.
    let tf_index = first.index + 1;
    let tj_index = first.index + 2;
    operations.splice(first.index..=first.index, sequence);

    let base_font = stream
        .fonts
        .get(&first.font)
        .and_then(|info| info.base_font.clone());
    let base14 = fallback_base14(base_font.as_deref());
    Prepared::Ready {
        edits: vec![StreamEdit {
            target: stream.target,
            operations,
            fallback: Some(FallbackNeed {
                tf_index,
                tj_index,
                text: replacement.to_owned(),
                base14,
                base_font,
            }),
        }],
    }
}

/// Picks the base-14 font that best approximates `base_font` for the
/// substitute run: family by name substrings, weight/slant by the usual
/// style markers. Subset prefixes (`ABCDEF+`) are ignored by virtue of
/// substring matching.
fn fallback_base14(base_font: Option<&str>) -> &'static str {
    let name = base_font.unwrap_or("").to_lowercase();
    let bold = name.contains("bold") || name.contains("black") || name.contains("heavy");
    let italic = name.contains("italic") || name.contains("oblique");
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

/// Encodes `text` with the named font's encoding and confirms it
/// round-trips, so a glyph the font lacks is caught rather than silently
/// dropped. `None` when the font is unknown or the text does not round-trip.
fn encode_checked(
    fonts: &HashMap<Vec<u8>, FontInfo>,
    name: &[u8],
    text: &str,
) -> Option<Vec<u8>> {
    let encoding = &fonts.get(name)?.encoding;
    let bytes = Document::encode_text(encoding, text);
    match Document::decode_text(encoding, &bytes) {
        Ok(back) if back == text => Some(bytes),
        _ => None,
    }
}

/// The decoded text a show operation draws, or `None`. `Tj` and `'` carry
/// the string as their only operand; `"` carries `[aw, ac, string]`; `TJ`
/// interleaves strings with kerning numbers.
fn operator_text(encoding: &Encoding, operation: &Operation) -> Option<String> {
    match operation.operator.as_str() {
        "Tj" | "'" => match operation.operands.first() {
            Some(Object::String(bytes, _)) => Document::decode_text(encoding, bytes).ok(),
            _ => None,
        },
        "\"" => match operation.operands.get(2) {
            Some(Object::String(bytes, _)) => Document::decode_text(encoding, bytes).ok(),
            _ => None,
        },
        "TJ" => match operation.operands.first() {
            Some(Object::Array(elements)) => {
                let mut text = String::new();
                for element in elements {
                    if let Object::String(bytes, _) = element {
                        text.push_str(&Document::decode_text(encoding, bytes).ok()?);
                    }
                }
                Some(text)
            }
            _ => None,
        },
        _ => None,
    }
}

/// Replaces the shown text of a show operation with `bytes`. A `TJ` array
/// collapses to a single string (kerning dropped); `'` keeps its operator
/// (the implicit line move must survive); `"` keeps its aw/ac operands
/// (they also set word/char spacing state).
fn set_operator_text(operation: &mut Operation, bytes: Vec<u8>) {
    let string = Object::String(bytes, StringFormat::Literal);
    match operation.operator.as_str() {
        "TJ" => operation.operands = vec![Object::Array(vec![string])],
        "\"" => {
            if let Some(slot) = operation.operands.get_mut(2) {
                *slot = string;
            }
        }
        _ => operation.operands = vec![string], // Tj and '
    }
}

/// The font resource name of a `Tf` operation (its first Name operand).
fn font_operand(operation: &Operation) -> Option<Vec<u8>> {
    match operation.operands.first() {
        Some(Object::Name(name)) => Some(name.clone()),
        _ => None,
    }
}

/// Resolves every font of a `/Font` dictionary chain to its encoding.
/// Later dictionaries shadow earlier ones (an XObject's fonts overlay the
/// page's). Borrows the document for the returned encodings' lifetime.
fn font_map<'a>(
    document: &'a Document,
    font_dicts: &[&'a Dictionary],
    skip_fonts: &HashSet<ObjectId>,
) -> HashMap<Vec<u8>, FontInfo<'a>> {
    let mut map = HashMap::new();
    for fonts in font_dicts {
        for (name, value) in fonts.iter() {
            // A substitute font this very save created is a placeholder
            // dictionary until `SubstituteFonts::finish`, and its run was
            // just written by us — never part of the match space.
            if matches!(value, Object::Reference(id) if skip_fonts.contains(id)) {
                continue;
            }
            let Some(font_dict) = deref_dict(document, value) else {
                continue;
            };
            if let Ok(encoding) = font_dict.get_font_encoding(document) {
                let base_font = match font_dict.get(b"BaseFont") {
                    Ok(Object::Name(base)) => {
                        Some(String::from_utf8_lossy(base).into_owned())
                    }
                    _ => None,
                };
                map.insert(
                    name.clone(),
                    FontInfo {
                        encoding,
                        reliable: font_is_reliable(font_dict),
                        base_font,
                    },
                );
            }
        }
    }
    map
}

/// Whether lopdf's decoding of this font can be trusted. lopdf never
/// reports its own fallback, so this mirrors its logic: a `/ToUnicode` is
/// always usable; `Identity-H/V` *without* one decodes 2-byte CIDs as
/// garbage; no `/Encoding` at all makes lopdf guess StandardEncoding, which
/// is wrong for symbolic TrueType/Type0 and for subset fonts.
fn font_is_reliable(dict: &Dictionary) -> bool {
    if dict.get(b"ToUnicode").is_ok() {
        return true;
    }
    match dict.get(b"Encoding") {
        Ok(Object::Name(name)) if name == b"Identity-H" || name == b"Identity-V" => false,
        Ok(_) => true, // an explicit encoding name/dict lopdf understands
        Err(_) => {
            let subtype = match dict.get(b"Subtype") {
                Ok(Object::Name(name)) => name.as_slice(),
                _ => b"",
            };
            let base_font = match dict.get(b"BaseFont") {
                Ok(Object::Name(name)) => name.as_slice(),
                _ => b"",
            };
            let subset_prefixed = base_font.len() > 7
                && base_font[6] == b'+'
                && base_font[..6].iter().all(u8::is_ascii_uppercase);
            !(subtype == b"TrueType" || subtype == b"Type0" || subset_prefixed)
        }
    }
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

#[cfg(test)]
mod tests {
    use super::fallback_base14;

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
        assert_eq!(fallback_base14(Some("CourierNewPSMT")), "Courier");
        assert_eq!(
            fallback_base14(Some("JetBrainsMono-BoldItalic")),
            "Courier-BoldOblique"
        );
    }
}
