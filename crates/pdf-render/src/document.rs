//! Opening PDFs with Poppler and exposing them through the `pdf-core` traits.

use std::path::Path;
use std::sync::Once;

use pdf_core::{Allowed, OutlineEntry, PageRect, PdfDocument, PdfError, RenderedPage, Rotation, SearchOptions};

use pdf_core::SignatureField;

use crate::annotations;
use crate::images;
use crate::links;
use crate::outline;
use crate::renderer;
use crate::signatures;
use crate::text;

/// A PDF opened with Poppler. Not `Send`: GLib objects are thread-affine, so
/// the document lives on the thread that opened it (the UI thread for now).
pub struct PopplerDocument {
    inner: poppler::Document,
}

impl PopplerDocument {
    /// Opens the document at `path`. An encrypted document yields
    /// [`PdfError::PasswordRequired`]; use [`Self::open_with_password`].
    pub fn open(path: &Path) -> Result<Self, PdfError> {
        Self::open_inner(path, None)
    }

    /// Opens an encrypted document at `path` with `password` (tried as both
    /// the user and owner password by Poppler). A wrong password yields
    /// [`PdfError::PasswordRequired`] again, so callers can re-prompt.
    pub fn open_with_password(path: &Path, password: &str) -> Result<Self, PdfError> {
        Self::open_inner(path, Some(password))
    }

    fn open_inner(path: &Path, password: Option<&str>) -> Result<Self, PdfError> {
        let uri = glib::filename_to_uri(path, None)
            .map_err(|error| PdfError::Open(error.to_string()))?;
        let inner = poppler::Document::from_file(&uri, password).map_err(|error| {
            // A missing or wrong password is a distinct, recoverable case.
            if error.kind::<poppler::Error>() == Some(poppler::Error::Encrypted) {
                PdfError::PasswordRequired
            } else {
                PdfError::Open(error.to_string())
            }
        })?;
        prepare_colour_profiles(&inner);
        Ok(Self { inner })
    }
}

/// Poppler sets up the colour profiles all documents share when it first
/// draws or reads a page, without a lock: two threads doing that at once
/// crash inside lcms (seen with Poppler 26.08). So the first page read of the
/// process happens here, with every other thread's `open` waiting for it.
fn prepare_colour_profiles(document: &poppler::Document) {
    static PREPARED: Once = Once::new();
    PREPARED.call_once(|| {
        let _ = document.page(0).and_then(|page| page.text());
    });
}

impl PopplerDocument {
    /// Like `render_page`, or `render_region` when there is a `region`, but
    /// drawn straight into the buffer that `allocate` makes for that many
    /// pixels across and down (RGBA8, no padding).
    pub fn render_into<B: AsMut<[u8]> + 'static>(
        &self,
        index: usize,
        region: Option<PageRect>,
        scale: f64,
        rotation: Rotation,
        allocate: impl FnOnce(u32, u32) -> Option<B>,
    ) -> Result<B, PdfError> {
        let page = i32::try_from(index)
            .ok()
            .and_then(|i| self.inner.page(i))
            .ok_or(PdfError::PageOutOfBounds(index))?;
        let region = region.unwrap_or_else(|| {
            let (width, height) = rotation.apply_to_size(page.size());
            PageRect { x: 0.0, y: 0.0, width, height }
        });
        renderer::rasterize_into(&page, index, region, scale, rotation, allocate)
            .map(|(_, _, buffer)| buffer)
    }
}

impl PopplerDocument {
    /// The document as pictures of its pages, `dpi` dots per inch: what may be
    /// printed of one that only allows printing with low resolution.
    pub fn as_pictures(&self, dpi: f64) -> Result<Vec<u8>, PdfError> {
        renderer::as_pictures(&self.inner, dpi)
    }
}

impl PdfDocument for PopplerDocument {
    fn allowed(&self) -> Allowed {
        let given = self.inner.permissions();
        let has = |permission| given.contains(permission);
        // Some permissions come with a wider one (PDF 32000, table 22).
        let change = has(poppler::Permissions::OK_TO_MODIFY);
        let comment = has(poppler::Permissions::OK_TO_ADD_NOTES);
        Allowed {
            print: has(poppler::Permissions::OK_TO_PRINT),
            print_sharp: has(poppler::Permissions::OK_TO_PRINT_HIGH_RESOLUTION),
            copy: has(poppler::Permissions::OK_TO_COPY),
            change,
            pages: change || has(poppler::Permissions::OK_TO_ASSEMBLE),
            comment,
            fill_forms: comment || has(poppler::Permissions::OK_TO_FILL_FORM),
        }
    }

    fn page_count(&self) -> usize {
        // Poppler reports a signed count; a valid document never yields < 0.
        usize::try_from(self.inner.n_pages()).unwrap_or(0)
    }

    fn page_size(&self, index: usize) -> Result<(f64, f64), PdfError> {
        let page = i32::try_from(index)
            .ok()
            .and_then(|i| self.inner.page(i))
            .ok_or(PdfError::PageOutOfBounds(index))?;
        Ok(page.size())
    }

    fn render_page(
        &self,
        index: usize,
        scale: f64,
        rotation: Rotation,
    ) -> Result<RenderedPage, PdfError> {
        let page = i32::try_from(index)
            .ok()
            .and_then(|i| self.inner.page(i))
            .ok_or(PdfError::PageOutOfBounds(index))?;
        renderer::rasterize(&page, index, scale, rotation)
    }

    fn find_text_with(
        &self,
        index: usize,
        query: &str,
        options: SearchOptions,
    ) -> Result<Vec<PageRect>, PdfError> {
        let page = i32::try_from(index)
            .ok()
            .and_then(|i| self.inner.page(i))
            .ok_or(PdfError::PageOutOfBounds(index))?;
        Ok(text::find_on_page(&page, query, options))
    }

    fn is_image_only(&self, index: usize) -> Result<bool, PdfError> {
        let page = i32::try_from(index)
            .ok()
            .and_then(|i| self.inner.page(i))
            .ok_or(PdfError::PageOutOfBounds(index))?;
        Ok(text::is_image_only(&page))
    }

    fn outline(&self) -> Vec<OutlineEntry> {
        outline::document_outline(&self.inner)
    }

    fn signatures(&self) -> Vec<SignatureField> {
        signatures::document_signatures(&self.inner, self.page_count())
    }

    fn has_form_fields(&self) -> bool {
        signatures::document_has_form_fields(&self.inner, self.page_count())
    }

    fn has_attachments(&self) -> bool {
        self.inner.has_attachments()
    }

    fn set_form_field(&self, name: &str, value: &pdf_core::FormValue) -> bool {
        signatures::set_form_field(&self.inner, self.page_count(), name, value)
    }

    fn links(&self, index: usize) -> Result<Vec<pdf_core::PdfLink>, PdfError> {
        let page = i32::try_from(index)
            .ok()
            .and_then(|i| self.inner.page(i))
            .ok_or(PdfError::PageOutOfBounds(index))?;
        Ok(links::page_links(&self.inner, &page))
    }

    fn render_region(
        &self,
        index: usize,
        region: PageRect,
        scale: f64,
        rotation: Rotation,
    ) -> Result<RenderedPage, PdfError> {
        let page = i32::try_from(index)
            .ok()
            .and_then(|i| self.inner.page(i))
            .ok_or(PdfError::PageOutOfBounds(index))?;
        renderer::rasterize_region(&page, index, region, scale, rotation)
    }

    fn extract_image(&self, index: usize, rect: PageRect) -> Result<RenderedPage, PdfError> {
        let page = i32::try_from(index)
            .ok()
            .and_then(|i| self.inner.page(i))
            .ok_or(PdfError::PageOutOfBounds(index))?;
        images::extract(&page, index, rect)
    }

    fn set_annotation_hidden(&self, annotation: &pdf_core::PdfAnnotation, hidden: bool) -> bool {
        annotations::set_hidden(&self.inner, annotation, hidden)
    }

    fn select_text(
        &self,
        index: usize,
        start: (f64, f64),
        end: (f64, f64),
    ) -> Result<(String, Vec<PageRect>), PdfError> {
        let page = i32::try_from(index)
            .ok()
            .and_then(|i| self.inner.page(i))
            .ok_or(PdfError::PageOutOfBounds(index))?;
        Ok(text::select_on_page(&page, start, end))
    }
}
