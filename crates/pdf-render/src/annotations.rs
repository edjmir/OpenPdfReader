//! Hiding annotations in the rendering document.
//!
//! The editor lists annotations through the write engine (lopdf), which is
//! also what removes them on save. To *preview* a removal the page must be
//! rendered without the annotation, and Poppler is the one rendering — so
//! the same annotation has to be found here, by what both engines agree on:
//! its type and its stored `/Rect`.
//!
//! poppler-rs 0.26 does not bind `PopplerAnnotMapping.annot`, the only way
//! to reach a page's annotations, so that pointer is read through the raw
//! ffi struct — the one bit of `unsafe` here, the same situation (and the
//! same pattern) as `signatures.rs`.

#![deny(unsafe_op_in_unsafe_fn)]

use glib::translate::{from_glib_none, ToGlibPtr};
use pdf_core::{AnnotationKind, MarkupKind, PdfAnnotation};
use poppler::prelude::*;
use poppler::{ffi, Annot, AnnotFlag, AnnotType};

/// How far two engines may disagree on a rectangle's edge, in points
/// (rounding in either one's number parsing).
const RECT_TOLERANCE: f64 = 0.5;

/// Every annotation on `page`, read through the raw ffi mapping struct.
fn page_annotations(page: &poppler::Page) -> Vec<Annot> {
    let mut annotations = Vec::new();
    for mapping in page.annot_mapping() {
        // SAFETY: `mapping` is a live PopplerAnnotMapping owned by the
        // returned Vec; `.annot` borrows a PopplerAnnot owned by the
        // mapping, which `from_glib_none` wraps by taking its own reference
        // (no ownership transfer).
        let annotation: Annot = unsafe {
            let raw = ToGlibPtr::<*const ffi::PopplerAnnotMapping>::to_glib_none(&mapping).0;
            if raw.is_null() || (*raw).annot.is_null() {
                continue;
            }
            from_glib_none((*raw).annot)
        };
        annotations.push(annotation);
    }
    annotations
}

/// The Poppler type an editor-side kind shows up as.
fn poppler_type(kind: AnnotationKind) -> AnnotType {
    match kind {
        AnnotationKind::Markup(MarkupKind::Highlight) => AnnotType::Highlight,
        AnnotationKind::Markup(MarkupKind::Underline) => AnnotType::Underline,
        AnnotationKind::Markup(MarkupKind::StrikeOut) => AnnotType::StrikeOut,
        AnnotationKind::FreeText => AnnotType::FreeText,
        AnnotationKind::Stamp => AnnotType::Stamp,
    }
}

/// Sets or clears the Hidden flag of the annotation matching `target` (same
/// page, type and stored rectangle). Exact duplicates — same type, same
/// rectangle — are indistinguishable here and are all affected. Returns
/// whether anything matched.
pub fn set_hidden(document: &poppler::Document, target: &PdfAnnotation, hidden: bool) -> bool {
    let Some(page) = i32::try_from(target.page).ok().and_then(|index| document.page(index)) else {
        return false;
    };
    let wanted = poppler_type(target.kind);
    let [x0, y0, x1, y1] = target.native_rect;
    let mut found = false;
    for annotation in page_annotations(&page) {
        if annotation.annot_type() != wanted {
            continue;
        }
        let rect = annotation.rectangle();
        let close = |a: f64, b: f64| (a - b).abs() <= RECT_TOLERANCE;
        if !(close(rect.x1().min(rect.x2()), x0)
            && close(rect.y1().min(rect.y2()), y0)
            && close(rect.x1().max(rect.x2()), x1)
            && close(rect.y1().max(rect.y2()), y1))
        {
            continue;
        }
        let mut flags = annotation.flags();
        flags.set(AnnotFlag::HIDDEN, hidden);
        annotation.set_flags(flags);
        found = true;
    }
    found
}
