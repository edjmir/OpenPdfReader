//! lopdf/qpdf-backed manipulation (the "write path").
//!
//! Implements the writing side of the two-engine architecture: Poppler reads
//! and renders, this crate modifies. A source file is **never** modified in
//! place — output goes to a temp file, is verified by re-parsing, then
//! atomically renamed onto the target.

mod annotations;
mod content_stream;
mod encrypt;
mod field_look;
mod font_facts;
mod forms;
mod free_text;
mod stamps;
mod images;
mod merge;
mod pages;
mod rich_text;
mod rotation;
mod signatures;
mod substitute_font;
mod system_font;
mod text_align;
mod text_edit;
mod text_face;
mod text_layer;
mod text_layout;
mod text_lines;

pub use encrypt::{flatten_for_printing, save_encrypted, Encryption, Permissions};
pub use annotations::list_annotations;
pub use forms::list_fields;
pub use signatures::signature_coverage;
pub use free_text::{FREE_TEXT_PADDING, UNDERLINE_OFFSET, UNDERLINE_THICKNESS};
pub use system_font::helvetica_stand_in;
pub use text_layout::{TextLayout, TextLine, TextPiece};
pub use text_lines::{Crowding, LineShift};
pub use text_face::{installed_fonts, InstalledFont, TextFace};
pub use images::list_images;
pub use text_edit::{
    can_replace_text, check_text_edit, normalize_tounicode_streams, review_text_edit, TextEditReview,
    TextEditability, UnsafeEdit,
};

use std::path::{Path, PathBuf};

use lopdf::Document;
use pdf_core::{
    AnnotationId, FormFill, FreeText, ImageEdit, Markup, PageRotation, PageText, Stamp, TextEdit,
};
use thiserror::Error;

/// Errors produced by the write path. Messages may be shown to the user.
#[derive(Debug, Error)]
pub enum WriteError {
    #[error("Could not read document: {0}")]
    Load(String),

    #[error("Page {0} does not exist")]
    PageOutOfBounds(usize),

    #[error("Document structure not understood: {0}")]
    Malformed(String),

    #[error("Could not write document: {0}")]
    Save(String),

    #[error("The written file failed verification: {0}")]
    Verify(String),

    #[error("Could not encrypt document: {0}")]
    Encrypt(String),

    #[error("qpdf is not installed or not on PATH")]
    NoQpdf,

    /// Nothing is written then: a copy that lacks a change without saying so
    /// is worse than none.
    #[error("A change cannot be included: {0:?}")]
    NotIncluded(Change),
}

/// A change that cannot be written, as far as it can be told to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// The text of the page is not there, or no font at hand draws the new one.
    Text { original: String, replacement: String },
    /// The file with the new image is gone or is not an image.
    Image(PathBuf),
    /// The full name of the field.
    Field(String),
    /// What the text box says.
    TextBox(String),
    DeletedAnnotation,
}

/// Copies `source` to `target` byte by byte: what is signed stays signed, what
/// is protected stays protected.
pub fn copy_exactly(source: &Path, target: &Path) -> Result<(), WriteError> {
    let temp = temp_path(target);
    let copied = std::fs::File::open(source)
        .and_then(|mut from| {
            let mut to = std::fs::File::create(&temp)?;
            std::io::copy(&mut from, &mut to)?;
            to.sync_all()
        })
        .and_then(|()| std::fs::rename(&temp, target));
    copied.map_err(|error| {
        let _ = std::fs::remove_file(&temp);
        WriteError::Save(error.to_string())
    })
}

/// The pending edits one save applies, all optional (defaults are no-ops).
#[derive(Default, Clone)]
pub struct Edits {
    /// Text-markup annotations to add, page indices into the *source* order.
    pub markups: Vec<Markup>,
    /// Annotations already in the source to remove, named by object
    /// identity (see `list_annotations`). Applied before the new ones are
    /// added.
    pub deleted_annotations: Vec<AnnotationId>,
    /// Free-text boxes to add, page indices into the *source* order.
    pub free_texts: Vec<FreeText>,
    /// Picture stamps to place, page indices into the *source* order.
    pub stamps: Vec<Stamp>,
    /// Per-page extra rotation, page indices into the *source* order (like
    /// highlights). Pages not listed keep their existing `/Rotate`.
    pub rotations: Vec<PageRotation>,
    /// Pages to *keep*, in order: `page_order[j]` is the source index of
    /// the page that ends up at position `j`; unlisted pages are dropped
    /// (so a subset deletes pages, and a short list extracts them). Must
    /// be distinct in-range indices; empty means "keep everything".
    pub page_order: Vec<usize>,
    /// Other PDF files whose pages are appended after this document's, in
    /// the given order — merging. The other edits do not touch them: the
    /// rotation, for instance, applies to the primary document only.
    pub merge_with: Vec<std::path::PathBuf>,
    /// Invisible OCR text layers to draw over scanned pages, indices into
    /// the *source* order (like highlights).
    pub ocr_text: Vec<PageText>,
    /// Password to *read* an encrypted source with. When set, the source is
    /// decrypted (via qpdf) into a temp before lopdf loads it — otherwise
    /// lopdf cannot parse an encrypted file. `None` for plain sources.
    pub source_password: Option<String>,
    /// AcroForm field values to fill, keyed by fully-qualified field name.
    /// Applied to the document's shared form objects (order-independent).
    pub form_values: Vec<FormFill>,
    /// Text-run replacements, page indices into the *source* order.
    pub text_edits: Vec<TextEdit>,
    /// Raster images to swap, named by object identity. The image object is
    /// rewritten in place, so an object drawn on several pages changes on
    /// all of them (`PdfImage::pages_used` warns of that up front).
    pub image_edits: Vec<ImageEdit>,
}

/// Writes a copy of `source` with `edits` applied. Highlights, OCR text
/// layers and per-page rotations are attached first (their page indices
/// refer to the source order, so they travel with their page), then pages
/// are reordered, and only then other documents are appended — so every
/// per-page edit stays confined to the primary.
/// The copy is written next to `target`, re-parsed as a sanity check, and
/// only then renamed onto `target` (atomic on the same filesystem);
/// `source` is never touched.
pub fn save_with_edits(source: &Path, target: &Path, edits: &Edits) -> Result<(), WriteError> {
    // An encrypted source is decrypted into a temp first (lopdf cannot parse
    // one); the guard deletes that temp when this function returns.
    let source_file = encrypt::resolve_source(source, edits.source_password.as_deref(), target)?;
    let mut document = Document::load(source_file.path())
        .map_err(|error| WriteError::Load(error.to_string()))?;

    forms::fill_fields(&mut document, &edits.form_values)?;
    text_edit::apply_text_edits(&mut document, &edits.text_edits)?;
    images::replace_images(&mut document, &edits.image_edits)?;
    annotations::delete_annotations(&mut document, &edits.deleted_annotations)?;
    annotations::add_markups(&mut document, &edits.markups)?;
    free_text::add_free_texts(&mut document, &edits.free_texts)?;
    stamps::add_stamps(&mut document, &edits.stamps)?;
    text_layer::add_text_layers(&mut document, &edits.ocr_text)?;
    rotation::add_rotations(&mut document, &edits.rotations)?;
    pages::reorder_pages(&mut document, &edits.page_order)?;
    merge::append_documents(&mut document, &edits.merge_with)?;

    let temp = temp_path(target);
    document
        .save(&temp)
        .map_err(|error| WriteError::Save(error.to_string()))?;

    // Verify before letting the file reach the target name: lopdf must be
    // able to re-parse its own output.
    if let Err(error) = Document::load(&temp) {
        let _ = std::fs::remove_file(&temp);
        return Err(WriteError::Verify(error.to_string()));
    }

    std::fs::rename(&temp, target).map_err(|error| {
        let _ = std::fs::remove_file(&temp);
        WriteError::Save(error.to_string())
    })
}

/// A sibling path in `target`'s directory, so the final rename stays on one
/// filesystem (rename across filesystems is not atomic — nor possible).
pub(crate) fn temp_path(target: &Path) -> PathBuf {
    let mut name = target.file_name().unwrap_or_default().to_owned();
    name.push(".openpdfreader.tmp");
    target.with_file_name(name)
}
