//! Engine-agnostic PDF traits and shared types.
//!
//! The UI depends on these abstractions only, never on a concrete engine, so
//! that rendering (Poppler) and writing (lopdf/qpdf) backends can be swapped
//! without touching UI code. This crate intentionally contains no engine code.

use thiserror::Error;

mod text_runs;

pub use text_runs::{
    look_before, merged_runs, runs_fit, runs_in, with_runs_replaced, TextLook, TextRun,
};

/// Errors produced by PDF engines. Messages may be shown to the user.
#[derive(Debug, Error)]
pub enum PdfError {
    #[error("Could not open document: {0}")]
    Open(String),

    /// The document is encrypted and the supplied password (if any) was
    /// wrong or missing. Callers prompt for a password and retry.
    #[error("This document is password-protected")]
    PasswordRequired,

    #[error("Page {0} does not exist")]
    PageOutOfBounds(usize),

    #[error("Could not render page {index}: {reason}")]
    Render { index: usize, reason: String },

    /// The picture of a page would not fit in the memory that is free.
    #[error("There is not enough free memory: this page needs about {megabytes} MB")]
    OutOfMemory { megabytes: u64 },
}

/// How a text search decides what matches. All off = the default search:
/// any case, anywhere in a word, accents significant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SearchOptions {
    /// Upper and lower case are different letters.
    pub match_case: bool,
    /// Only matches that are not part of a longer word.
    pub whole_words: bool,
    /// "pagina" and "página" match each other. Only for queries that are
    /// plain Latin letters once their accents are removed.
    pub ignore_accents: bool,
}

/// An axis-aligned rectangle on a page, in PDF points, with the origin at
/// the **top-left** corner (engines converting from PDF's bottom-left origin
/// do the flip themselves).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// A rotation in quarter turns, **clockwise** (the direction `/Rotate` and
/// every desktop reader count in). Text/selection geometry stays in the
/// unrotated page space; these helpers map between that space and the
/// rotated view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Rotation {
    #[default]
    R0,
    R90,
    R180,
    R270,
}

impl Rotation {
    /// One quarter turn clockwise from here.
    pub fn clockwise(self) -> Self {
        match self {
            Self::R0 => Self::R90,
            Self::R90 => Self::R180,
            Self::R180 => Self::R270,
            Self::R270 => Self::R0,
        }
    }

    /// One quarter turn counter-clockwise from here.
    pub fn counter_clockwise(self) -> Self {
        self.clockwise().clockwise().clockwise()
    }

    /// Clockwise degrees: 0, 90, 180 or 270.
    pub fn degrees(self) -> i64 {
        match self {
            Self::R0 => 0,
            Self::R90 => 90,
            Self::R180 => 180,
            Self::R270 => 270,
        }
    }

    /// Whether this rotation swaps a page's axes.
    pub fn is_sideways(self) -> bool {
        matches!(self, Self::R90 | Self::R270)
    }

    /// Size of a `(width, height)` page as displayed under this rotation.
    pub fn apply_to_size(self, (width, height): (f64, f64)) -> (f64, f64) {
        if self.is_sideways() {
            (height, width)
        } else {
            (width, height)
        }
    }

    /// Maps `rect` from unrotated page space into the rotated view (both
    /// top-left origin). `page_size` is the **unrotated** page size.
    pub fn apply_to_rect(self, rect: PageRect, (width, height): (f64, f64)) -> PageRect {
        let PageRect { x, y, width: w, height: h } = rect;
        match self {
            Self::R0 => rect,
            Self::R90 => PageRect {
                x: height - y - h,
                y: x,
                width: h,
                height: w,
            },
            Self::R180 => PageRect {
                x: width - x - w,
                y: height - y - h,
                width: w,
                height: h,
            },
            Self::R270 => PageRect {
                x: y,
                y: width - x - w,
                width: h,
                height: w,
            },
        }
    }

    /// Maps a point in the rotated view back onto the unrotated page (the
    /// inverse of [`Self::apply_to_rect`] for points). `page_size` is the
    /// **unrotated** page size.
    pub fn unapply_to_point(self, (x, y): (f64, f64), (width, height): (f64, f64)) -> (f64, f64) {
        match self {
            Self::R0 => (x, y),
            Self::R90 => (y, height - x),
            Self::R180 => (width - x, height - y),
            Self::R270 => (width - y, x),
        }
    }
}

/// A fillable interactive form (AcroForm) field, read from the document.
/// Identified by its fully-qualified name, the stable handle used to write
/// the filled value back.
#[derive(Debug, Clone, PartialEq)]
pub struct FormField {
    /// Fully-qualified field name (the `/T` chain joined with '.').
    pub name: String,
    /// Human-friendly label for display (the last name segment).
    pub label: String,
    /// The field's kind and its current value.
    pub kind: FormFieldKind,
    /// 0-based page the field's widget sits on.
    pub page: usize,
    /// The widget's rectangle (top-left origin, points — the project
    /// convention); a zero rect means the field has no locatable widget.
    pub rect: PageRect,
}

/// The kind of a fillable form field, carrying its current value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormFieldKind {
    /// A free-text field.
    Text { value: String, multiline: bool },
    /// A checkbox: `checked` plus the PDF "on" state name (`/Yes`, etc.).
    Checkbox { checked: bool, on_state: String },
    /// A dropdown/list: the selected value and the available options.
    Choice { value: String, options: Vec<String> },
    /// One *option* of a radio group: its "on" state name and whether it is
    /// the group's current selection. Several options share the field name.
    Radio { on_state: String, selected: bool },
}

/// Identity of an image inside a document: its PDF object number and
/// generation.
///
/// Opaque to callers — it exists so a listed image can be named again when
/// the edit is applied. Object numbers come from the file's own cross-
/// reference table, so they are stable across loads of the *same* file
/// (the write path reloads the source before applying edits).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct ImageId {
    pub number: u32,
    pub generation: u16,
}

/// A raster image drawn on a page, as listed for the editor.
#[derive(Debug, Clone, PartialEq)]
pub struct PdfImage {
    /// Identity of the image object, for [`ImageEdit`].
    pub id: ImageId,
    /// 0-based page index (source order) this occurrence is drawn on.
    pub page: usize,
    /// Where it lands on the page: top-left origin, points — the project
    /// convention shared with [`PageRect`] and `FormField::rect`.
    pub rect: PageRect,
    /// Pixel dimensions of the stored image.
    pub width: u32,
    pub height: u32,
    /// How many *pages* draw this image object. More than one means the
    /// same object is shared (a letterhead logo), so replacing it changes
    /// every one of them — the editor warns before doing that.
    pub pages_used: usize,
}

/// An image replacement: swap the picture stored as `id` for the one in
/// `replacement` (a PNG or JPEG file on disk).
///
/// The image object is rewritten in place, so **every** occurrence of it in
/// the document changes. The new picture is padded to the aspect ratio of
/// the frame it lands in, so it is never distorted.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ImageEdit {
    pub id: ImageId,
    pub replacement: std::path::PathBuf,
}

/// What stays where it is when a line gets longer or shorter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextAlignment {
    /// Its start.
    #[default]
    Left,
    /// Its middle.
    Center,
    /// Its end.
    Right,
    /// Both ends: the spaces between its words change.
    Justified,
}

/// A text-run replacement: swap `original` for `replacement` on `page`,
/// keeping the run's position and font (no reflow). Located by matching the
/// text-show operators' decoded text to `original`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TextEdit {
    /// 0-based page index (source order).
    pub page: usize,
    /// The exact text of the run to replace (as extracted).
    pub original: String,
    /// The new text (same font/position; may over/underflow the old width).
    pub replacement: String,
    /// Draw the replacement with a substitute base-14 font when the run's
    /// own font cannot represent it (the user confirmed the visual change).
    pub allow_fallback_font: bool,
    /// Bounding rect of the selection that seeded the edit (top-left,
    /// crop-relative points) — used to pick the nearest occurrence when the
    /// text appears more than once on the page. `None` = first occurrence.
    pub anchor: Option<PageRect>,
    /// What stays in place of the line it is in.
    pub alignment: TextAlignment,
}

/// A new value to write into a form field, keyed by fully-qualified name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormFill {
    pub name: String,
    pub value: FormValue,
}

/// The value to set for a form field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormValue {
    Text(String),
    Checkbox(bool),
    Choice(String),
    /// The selected radio option's "on" state name (or "Off" for none).
    Radio(String),
}

/// Cryptographic state of a signature: does the embedded signature match
/// the bytes it covers? Mirrors Poppler's signature status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureStatus {
    /// The signature is cryptographically valid over the signed bytes.
    Valid,
    /// The signature does not validate.
    Invalid,
    /// The signed bytes were altered after signing (document tampered).
    DigestMismatch,
    /// The signature blob could not be decoded.
    DecodingError,
    /// A generic verification error.
    GenericError,
    /// No signature data was present.
    NotFound,
    /// Verification was not performed (e.g. no crypto backend).
    NotVerified,
    /// An unrecognized status from the engine.
    Unknown,
}

/// Trust state of the signer's certificate chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CertificateStatus {
    /// Chain verifies up to a trusted root.
    Trusted,
    /// A certificate in the chain is not trusted.
    UntrustedIssuer,
    /// The issuer is unknown (e.g. self-signed).
    UnknownIssuer,
    /// A certificate in the chain was revoked.
    Revoked,
    /// A certificate in the chain has expired.
    Expired,
    /// A generic certificate error.
    GenericError,
    /// Certificate validation was not performed.
    NotVerified,
    /// An unrecognized status from the engine.
    Unknown,
}

/// Human-readable summary of a signer's certificate.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CertificateSummary {
    pub subject_common_name: Option<String>,
    pub subject_organization: Option<String>,
    pub issuer_common_name: Option<String>,
    pub issuer_organization: Option<String>,
    /// Expiry, formatted for display.
    pub expires: Option<String>,
}

/// How much of the file a signature speaks for. Only when it is the whole file
/// can a valid signature mean that the document has not changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureCoverage {
    /// All of it but the signature itself.
    WholeFile,
    /// Something is left out: added afterwards, or never signed.
    Part,
    /// The bytes it names are not in this file: it was written anew after it
    /// was signed.
    Mismatch,
    /// It could not be found out.
    Unknown,
}

/// One digital signature found in a document, already validated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureField {
    /// The signature form field's fully-qualified name, if any.
    pub field_name: Option<String>,
    /// The signer's name as recorded in the signature.
    pub signer_name: Option<String>,
    /// The signing time, formatted for display.
    pub signed_at: Option<String>,
    pub signature_status: SignatureStatus,
    pub coverage: SignatureCoverage,
    pub certificate_status: CertificateStatus,
    pub certificate: Option<CertificateSummary>,
}

/// One entry of the document outline (table of contents).
#[derive(Debug, Clone, PartialEq)]
pub struct OutlineEntry {
    /// Human-readable title, as stored in the document.
    pub title: String,
    /// Target page (0-based), when the entry points into this document.
    /// `None` for entries with external or unresolvable destinations.
    pub page: Option<usize>,
    /// Nesting depth: 0 for top-level entries.
    pub depth: usize,
}

/// An opaque colour, 8 bits per channel (DeviceRGB when written to a PDF).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// Parses `#rrggbb` (the leading `#` is optional).
    pub fn from_hex(text: &str) -> Option<Self> {
        let digits = text.strip_prefix('#').unwrap_or(text);
        if digits.len() != 6 || !digits.is_ascii() {
            return None;
        }
        let channel = |at: usize| u8::from_str_radix(&digits[at..at + 2], 16).ok();
        Some(Self::new(channel(0)?, channel(2)?, channel(4)?))
    }

    /// `#rrggbb`, lowercase — the inverse of [`Self::from_hex`].
    pub fn to_hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }

    /// The channels as PDF colour components, each in `0.0..=1.0`.
    pub fn components(self) -> [f32; 3] {
        [self.r, self.g, self.b].map(|channel| f32::from(channel) / 255.0)
    }
}

/// How a [`Markup`] marks the text it covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MarkupKind {
    /// A translucent band over the text (`/Highlight`).
    #[default]
    Highlight,
    /// A line under the text (`/Underline`).
    Underline,
    /// A line through the text (`/StrikeOut`).
    StrikeOut,
}

/// A text-markup annotation to be written into a document: the covering
/// rectangles of one marked passage on one page (top-left origin, points,
/// in the space the page is *displayed* in — the same convention as
/// [`PageRect`] everywhere; writers map to PDF space, `/Rotate` included).
#[derive(Debug, Clone, PartialEq)]
pub struct Markup {
    /// 0-based page index.
    pub page: usize,
    /// One rectangle per covered line fragment (as produced by selection).
    pub rects: Vec<PageRect>,
    pub kind: MarkupKind,
    pub color: Rgb,
}

/// Bold and italic, as drawn by a family's own faces — never synthesized.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct FontStyle {
    pub bold: bool,
    pub italic: bool,
}

/// A free-text box to be written into a document: text typed straight onto
/// the page (the way to fill a form that was never made into one).
#[derive(Debug, Clone, PartialEq)]
pub struct FreeText {
    /// 0-based page index.
    pub page: usize,
    /// The box, in the space the page is displayed in *as stored* (top-left
    /// origin, points) — before any pending view rotation, like [`Markup`].
    pub rect: PageRect,
    /// What the box says; `\n` starts a new line, long lines wrap.
    pub text: String,
    /// How it looks: runs that cover `text` exactly.
    pub runs: Vec<TextRun>,
    /// Font size in points, the same for the whole box.
    pub font_size: f64,
    /// How the page view was turned (on top of the stored page) when the
    /// box was made: the text reads upright in *that* view, so its lines
    /// run along the rect's height when this is sideways.
    pub rotation: Rotation,
}

/// The picture of a stamp: tight RGBA8 rows, top to bottom.
#[derive(Clone, PartialEq, Eq)]
pub struct StampPicture {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// The size only: a dump of the pixels helps nobody.
impl std::fmt::Debug for StampPicture {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "StampPicture({}x{})", self.width, self.height)
    }
}

/// A picture (a scanned signature) to be placed on a page. Not a digital
/// signature: it proves nothing about who signed.
#[derive(Debug, Clone, PartialEq)]
pub struct Stamp {
    /// 0-based page index.
    pub page: usize,
    /// Where it goes, in the same space as [`FreeText::rect`]. The picture
    /// fills it, so it should have the picture's proportions (exchanged
    /// when `rotation` is sideways).
    pub rect: PageRect,
    /// Its own copy of the pixels, shared by every stamp made from it: the
    /// file it came from may be gone by the time the document is saved.
    pub picture: std::sync::Arc<StampPicture>,
    /// How the page view was turned when it was placed: the picture is
    /// upright in *that* view, like [`FreeText::rotation`].
    pub rotation: Rotation,
}

/// Identity of an annotation object inside a PDF (object number +
/// generation), the handle used to name a listed annotation again when an
/// edit is applied. Stable across loads of the *same* file, like
/// [`ImageId`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct AnnotationId {
    pub number: u32,
    pub generation: u16,
}

/// The kinds of annotation the editor can select and delete.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnnotationKind {
    Markup(MarkupKind),
    FreeText,
    /// A picture stamp, ours or another program's.
    Stamp,
}

/// What a free-text box already in the document says and how — enough to
/// write it again somewhere else or with other words.
#[derive(Debug, Clone, PartialEq)]
pub struct FreeTextContent {
    pub text: String,
    /// As in [`FreeText::runs`]. Helvetica where the annotation names no family.
    pub runs: Vec<TextRun>,
    pub font_size: f64,
    /// Extra clockwise turn of the text relative to the stored page, as in
    /// [`FreeText::rotation`].
    pub rotation: Rotation,
}

/// An annotation already in the document, as listed for the editor.
#[derive(Debug, Clone, PartialEq)]
pub struct PdfAnnotation {
    pub id: AnnotationId,
    /// 0-based page index (source order).
    pub page: usize,
    pub kind: AnnotationKind,
    /// The areas it covers on the displayed page (top-left origin, points):
    /// one per marked line fragment for text markup, the box for free text.
    /// What a click is hit-tested against.
    pub rects: Vec<PageRect>,
    /// Its `/Rect` as stored — `[x0 y0 x1 y1]`, bottom-left origin,
    /// unrotated, relative to the page's displayed box. Not for geometry:
    /// it is how *another engine* finds the same annotation (the two
    /// engines share no object identity, but both see this rectangle).
    pub native_rect: [f64; 4],
    /// For a free-text box: its content, so it can be moved or re-edited
    /// (which rewrites it). `None` for text markup.
    pub free_text: Option<FreeTextContent>,
}

/// What a link asks the view to show of its destination page.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LinkView {
    /// The destination names no position: the page, from its top.
    Top,
    /// The whole page (`/Fit`, `/FitB`).
    WholePage,
    /// Start the view at this point: points, top-left origin, in the page's
    /// displayed space (`/XYZ`, `/FitH`, `/FitV`, `/FitR` — the named edge
    /// only; the other coordinate is 0).
    At { x: f64, y: f64 },
}

/// Where a link in a PDF leads.
#[derive(Debug, Clone, PartialEq)]
pub enum LinkTarget {
    /// A place in this same document.
    Page {
        /// 0-based page index, in the document's original order.
        page: usize,
        view: LinkView,
    },
    /// A jump within this document to a named destination that **is not in
    /// the document** — typically a glossary or cross-reference target that
    /// was never generated (LaTeX `\hyperlink` to a `\hypertarget` that was
    /// not printed). Every viewer shows these as dead links; this one says
    /// so. The string is the missing name.
    Unresolved(String),
    /// A web address (or mail address) — returned as written in the file,
    /// *unchecked*: callers decide which schemes they will open.
    Uri(String),
    /// Anything else (launching a file, a remote document, JavaScript, a
    /// named action such as "NextPage"): listed so the area can be told
    /// from plain text, but not followed.
    Other,
}

/// A clickable area on a page.
#[derive(Debug, Clone, PartialEq)]
pub struct PdfLink {
    /// The area on its page: points, top-left origin, the page's displayed
    /// space (the convention of [`PageRect`] everywhere).
    pub rect: PageRect,
    pub target: LinkTarget,
}

/// A per-page rotation to bake into a saved copy: the extra clockwise
/// turn applied on top of the page's existing `/Rotate` (writers key it
/// by *source* page index, like [`Markup`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageRotation {
    /// 0-based page index.
    pub page: usize,
    /// Extra clockwise rotation to add to this page.
    pub rotation: Rotation,
}

/// A rasterized page: tightly packed RGBA8 pixels (no row padding).
pub struct RenderedPage {
    pub width: u32,
    pub height: u32,
    /// `width * height * 4` bytes, row-major RGBA.
    pub pixels: Vec<u8>,
}

/// One recognized word: its text and covering box on the page (points,
/// top-left origin — the [`PageRect`] convention).
#[derive(Debug, Clone, PartialEq)]
pub struct OcrWord {
    pub text: String,
    pub rect: PageRect,
}

/// The recognized text of one page, to be written as an invisible text
/// layer over the page's existing (scanned) appearance.
#[derive(Debug, Clone, PartialEq)]
pub struct PageText {
    /// 0-based page index.
    pub page: usize,
    pub words: Vec<OcrWord>,
}

/// What a document allows. The permission to take its text for accessibility is
/// not here on purpose: nothing may keep a document from a screen reader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Allowed {
    pub print: bool,
    /// Printing as it is, and not only as pictures of low resolution.
    pub print_sharp: bool,
    /// Copying text and pictures.
    pub copy: bool,
    /// Changing what the pages have.
    pub change: bool,
    /// Rotating, moving and deleting pages.
    pub pages: bool,
    /// Adding annotations and changing them.
    pub comment: bool,
    pub fill_forms: bool,
}

impl Allowed {
    pub const EVERYTHING: Self = Self {
        print: true,
        print_sharp: true,
        copy: true,
        change: true,
        pages: true,
        comment: true,
        fill_forms: true,
    };
}

/// Read/render access to an open PDF document (the Poppler-backed read path).
pub trait PdfDocument {
    /// What the document allows whoever opened it like this. Everything, for the
    /// one that is not protected, or was opened with its permissions password.
    fn allowed(&self) -> Allowed;

    /// Total number of pages (at least 1 for any valid document).
    fn page_count(&self) -> usize;

    /// Size of page `index` in PDF points (1/72 inch), before any scaling.
    fn page_size(&self, index: usize) -> Result<(f64, f64), PdfError>;

    /// Rasterizes page `index` (0-based) at `scale`, where 1.0 maps one PDF
    /// point to one pixel (72 dpi), rotated by `rotation` (the output pixel
    /// size is the rotated one).
    fn render_page(
        &self,
        index: usize,
        scale: f64,
        rotation: Rotation,
    ) -> Result<RenderedPage, PdfError>;

    /// Finds all occurrences of `query` on page `index` under `options`,
    /// in reading order, as top-left-origin rectangles in points.
    fn find_text_with(
        &self,
        index: usize,
        query: &str,
        options: SearchOptions,
    ) -> Result<Vec<PageRect>, PdfError>;

    /// [`Self::find_text_with`] the default options (case-insensitive).
    fn find_text(&self, index: usize, query: &str) -> Result<Vec<PageRect>, PdfError> {
        self.find_text_with(index, query, SearchOptions::default())
    }

    /// Whether page `index` is an OCR candidate: it carries at least one
    /// raster image but no extractable text. A blank or vector-only page
    /// is *not* image-only — there is no scan for OCR to read on it.
    fn is_image_only(&self, index: usize) -> Result<bool, PdfError>;

    /// The document outline (table of contents) as a flat pre-order list,
    /// nesting expressed via [`OutlineEntry::depth`]. Empty when the
    /// document has no outline.
    fn outline(&self) -> Vec<OutlineEntry>;

    /// Digital signatures present in the document, each already validated
    /// (offline — no revocation network calls). Empty when there are none.
    fn signatures(&self) -> Vec<SignatureField>;

    /// Whether the document has any fillable interactive form field (text,
    /// checkbox or choice — signatures and push buttons do not count).
    /// Reading/writing the fields themselves is the write path's job.
    fn has_form_fields(&self) -> bool;

    /// Whether the document has files attached to it, and not to one of its pages.
    fn has_attachments(&self) -> bool;

    /// Sets a form field's value in the *rendering* document (by
    /// fully-qualified name), so a subsequent [`Self::render_page`] shows it
    /// natively — the live-preview counterpart to the write path. Returns
    /// whether a matching field was found. Interior mutation via `&self`
    /// (the engine's form objects), so re-rendering reflects it.
    fn set_form_field(&self, name: &str, value: &FormValue) -> bool;

    /// The picture drawn at `rect` on page `index` (top-left origin,
    /// points — as listed for the editor), decoded at its **stored**
    /// resolution rather than as rendered on the page. Fails when no image
    /// is drawn there or its pixel format cannot be read.
    fn extract_image(&self, index: usize, rect: PageRect) -> Result<RenderedPage, PdfError>;

    /// Every link on page `index`, in the order the file lists them.
    fn links(&self, index: usize) -> Result<Vec<PdfLink>, PdfError>;

    /// Renders only `region` of page `index` — a rectangle of the page *as
    /// displayed under `rotation`* (points, top-left origin) — at `scale`
    /// pixels per point. Cheaper than rendering the page and cropping it,
    /// which is the point: link previews show a small area of a big page.
    /// The region is clamped to the page; an empty result is an error.
    fn render_region(
        &self,
        index: usize,
        region: PageRect,
        scale: f64,
        rotation: Rotation,
    ) -> Result<RenderedPage, PdfError>;

    /// Hides or shows `annotation` in the *rendering* document, so a
    /// subsequent [`Self::render_page`] draws the page without (or with)
    /// it — the live preview of deleting an annotation that is still in the
    /// file. Display-only and reversible. Returns whether a matching
    /// annotation was found.
    fn set_annotation_hidden(&self, annotation: &PdfAnnotation, hidden: bool) -> bool;

    /// Text and highlight shape of a glyph-level selection dragged from
    /// `start` to `end` (page points, top-left origin). Returns the selected
    /// text in reading order plus the rectangles covering it; both empty
    /// when nothing selectable lies between the points.
    fn select_text(
        &self,
        index: usize,
        start: (f64, f64),
        end: (f64, f64),
    ) -> Result<(String, Vec<PageRect>), PdfError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 30x10 rect near the top-left of a 200x100 page.
    const RECT: PageRect = PageRect {
        x: 20.0,
        y: 5.0,
        width: 30.0,
        height: 10.0,
    };
    const PAGE: (f64, f64) = (200.0, 100.0);

    #[test]
    fn rgb_round_trips_through_hex_and_rejects_malformed_text() {
        let yellow = Rgb::new(0xff, 0xe6, 0x00);
        assert_eq!(yellow.to_hex(), "#ffe600");
        assert_eq!(Rgb::from_hex("#ffe600"), Some(yellow));
        assert_eq!(Rgb::from_hex("FFE600"), Some(yellow));
        assert_eq!(Rgb::from_hex("#ffe60"), None);
        assert_eq!(Rgb::from_hex("#ffe60g"), None);
        assert_eq!(Rgb::from_hex("#ñfe60"), None);
        assert_eq!(Rgb::new(255, 0, 51).components(), [1.0, 0.0, 0.2]);
    }

    #[test]
    fn quarter_turns_cycle_in_both_directions() {
        assert_eq!(Rotation::R0.clockwise(), Rotation::R90);
        assert_eq!(Rotation::R270.clockwise(), Rotation::R0);
        assert_eq!(Rotation::R0.counter_clockwise(), Rotation::R270);
        assert_eq!(Rotation::R90.counter_clockwise(), Rotation::R0);
        assert_eq!(Rotation::R180.degrees(), 180);
    }

    #[test]
    fn sideways_rotations_swap_the_size() {
        assert_eq!(Rotation::R90.apply_to_size(PAGE), (100.0, 200.0));
        assert_eq!(Rotation::R270.apply_to_size(PAGE), (100.0, 200.0));
        assert_eq!(Rotation::R180.apply_to_size(PAGE), PAGE);
        assert!(!Rotation::R180.is_sideways());
        assert!(Rotation::R90.is_sideways());
    }

    #[test]
    fn rect_rotation_maps_all_quarter_turns() {
        // Clockwise: the page's top edge becomes the view's right edge.
        assert_eq!(
            Rotation::R90.apply_to_rect(RECT, PAGE),
            PageRect { x: 85.0, y: 20.0, width: 10.0, height: 30.0 }
        );
        assert_eq!(
            Rotation::R180.apply_to_rect(RECT, PAGE),
            PageRect { x: 150.0, y: 85.0, width: 30.0, height: 10.0 }
        );
        assert_eq!(
            Rotation::R270.apply_to_rect(RECT, PAGE),
            PageRect { x: 5.0, y: 150.0, width: 10.0, height: 30.0 }
        );
        assert_eq!(Rotation::R0.apply_to_rect(RECT, PAGE), RECT);
    }

    #[test]
    fn unapply_inverts_the_rect_mapping_for_points() {
        for rotation in [Rotation::R0, Rotation::R90, Rotation::R180, Rotation::R270] {
            let rotated = rotation.apply_to_rect(RECT, PAGE);
            // The rotated rect's top-left corner maps back onto a corner of
            // the original rect (which corner depends on the rotation)...
            let (x, y) = rotation.unapply_to_point((rotated.x, rotated.y), PAGE);
            assert!(
                (RECT.x - 1e-9..=RECT.x + RECT.width + 1e-9).contains(&x),
                "{rotation:?}: {x}"
            );
            assert!(
                (RECT.y - 1e-9..=RECT.y + RECT.height + 1e-9).contains(&y),
                "{rotation:?}: {y}"
            );
            // ...and its center maps exactly back onto the original center.
            let center = (rotated.x + rotated.width / 2.0, rotated.y + rotated.height / 2.0);
            let (x, y) = rotation.unapply_to_point(center, PAGE);
            assert!((x - (RECT.x + RECT.width / 2.0)).abs() < 1e-9, "{rotation:?}");
            assert!((y - (RECT.y + RECT.height / 2.0)).abs() < 1e-9, "{rotation:?}");
        }
    }
}
