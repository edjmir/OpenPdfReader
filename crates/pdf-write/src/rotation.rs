//! Baking per-page view rotations into the document's `/Rotate` entries.
//!
//! `/Rotate` is clockwise degrees (a multiple of 90) and inherits through
//! the page tree, so the new value is written directly on the page —
//! overriding, not fighting, any inherited one. Page content is untouched:
//! viewers apply `/Rotate` at display time, which is exactly what the
//! in-app view rotation does too. Keyed by *source* page index and run
//! before reorder, so a page's rotation travels with it.

use lopdf::{Document, Object, ObjectId};
use pdf_core::{PageRotation, Rotation};

use crate::WriteError;

/// Turns the listed pages by their extra rotation on top of each page's
/// existing rotation (in memory — saving lives in the crate root).
/// Page indices are 0-based into the source order; out-of-range indices
/// and [`Rotation::R0`] deltas are skipped.
pub(crate) fn add_rotations(
    document: &mut Document,
    rotations: &[PageRotation],
) -> Result<(), WriteError> {
    if rotations.is_empty() {
        return Ok(());
    }

    // 1-based page number → object id, in source order.
    let pages = document.get_pages();
    for entry in rotations {
        if entry.rotation == Rotation::R0 {
            continue;
        }
        let Some(&page_id) = pages.get(&(entry.page as u32 + 1)) else {
            return Err(WriteError::PageOutOfBounds(entry.page));
        };
        let degrees =
            (inherited_rotation(document, page_id) + entry.rotation.degrees()).rem_euclid(360);
        let page = document
            .get_dictionary_mut(page_id)
            .map_err(|error| WriteError::Malformed(error.to_string()))?;
        page.set("Rotate", Object::Integer(degrees));
    }
    Ok(())
}

/// The page's effective `/Rotate` in clockwise degrees, following the
/// inheritance chain. Absent or malformed entries count as 0 — a viewer
/// would ignore them the same way.
pub(crate) fn inherited_rotation(document: &Document, page_id: ObjectId) -> i64 {
    let mut node_id = page_id;
    // Bounded walk: cycles in /Parent chains must not hang the writer.
    for _ in 0..64 {
        let Ok(node) = document.get_dictionary(node_id) else {
            return 0;
        };
        if let Ok(entry) = node.get(b"Rotate") {
            return document
                .dereference(entry)
                .ok()
                .and_then(|(_, object)| object.as_i64().ok())
                .map_or(0, |degrees| degrees.rem_euclid(360));
        }
        match node.get(b"Parent").ok().and_then(|parent| parent.as_reference().ok()) {
            Some(parent_id) => node_id = parent_id,
            None => return 0,
        }
    }
    0
}
