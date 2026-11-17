//! Reading the links on a page: where they are and where they lead.
//!
//! poppler-rs 0.26 does not bind the fields of `PopplerLinkMapping` (nor the
//! `PopplerAction` / `PopplerDest` unions behind it), so they are read
//! through the raw ffi structs — the same situation and pattern as
//! `outline.rs`, `signatures.rs`, `annotations.rs` and `images.rs`, and
//! confined to this module the same way. Every pointer is checked, only
//! plain data is copied out, and nothing outlives the call.
//!
//! Two coordinate systems meet here, and they differ (verified against
//! `tests/corpus/links.pdf`, including a `/Rotate 90` page):
//! - **link areas** come back in the page *as displayed* (already turned by
//!   `/Rotate`, relative to the crop box) but with the origin at the
//!   **bottom-left**, so only a vertical flip against the displayed height
//!   is needed;
//! - **destination points** come back in raw PDF user space — unrotated,
//!   not crop-box-relative — so they are shifted by the crop box and
//!   flipped against its height. The stored `/Rotate` is not reachable from
//!   Poppler's API, which is why a sideways page's anchors are not placed
//!   (see `resolved_target`).

#![deny(unsafe_op_in_unsafe_fn)]

use std::ffi::CStr;

use glib::translate::ToGlibPtr;
use pdf_core::{LinkTarget, LinkView, PageRect, PdfLink};
use poppler::ffi;

/// Bit positions inside `PopplerDest`'s bitfield (poppler-glib declares
/// `change_left`, `change_top` and `change_zoom` as consecutive one-bit
/// fields, which the bindings expose as one `c_uint`).
const CHANGE_LEFT: u32 = 1 << 0;
const CHANGE_TOP: u32 = 1 << 1;

/// How far (points) a page's reported size may differ from its crop box
/// before the two are considered swapped by a sideways `/Rotate`.
const SIZE_TOLERANCE: f64 = 0.5;

/// Every link on `page`, in the order Poppler lists them.
pub fn page_links(document: &poppler::Document, page: &poppler::Page) -> Vec<PdfLink> {
    let (_, page_height) = page.size();
    let mut links = Vec::new();
    for mapping in page.link_mapping() {
        // SAFETY: `mapping` is a live PopplerLinkMapping owned by the Vec
        // being iterated; only plain data is copied out of it, and the
        // action it points to stays owned by the mapping.
        let (rect, action) = unsafe {
            let raw = ToGlibPtr::<*const ffi::PopplerLinkMapping>::to_glib_none(&mapping).0;
            if raw.is_null() || (*raw).action.is_null() {
                continue;
            }
            let area = (*raw).area;
            (
                PageRect {
                    x: area.x1.min(area.x2),
                    // Bottom-left → top-left origin.
                    y: page_height - area.y1.max(area.y2),
                    width: (area.x2 - area.x1).abs(),
                    height: (area.y2 - area.y1).abs(),
                },
                (*raw).action,
            )
        };
        // SAFETY: `action` is non-null and owned by the mapping above.
        let target = unsafe { action_target(document, action) };
        links.push(PdfLink { rect, target });
    }
    // Poppler builds its list by prepending, so it comes out reversed;
    // the file's order is what the trait promises (and what overlapping
    // links should be resolved by).
    links.reverse();
    links
}

/// Where `action` leads.
///
/// # Safety
/// `action` must be a valid, non-null Poppler action that outlives the call.
unsafe fn action_target(document: &poppler::Document, action: *mut ffi::PopplerAction) -> LinkTarget {
    // Every variant of the union starts with {type, title}.
    let kind = unsafe { (*action).any.type_ };
    if kind == ffi::POPPLER_ACTION_URI {
        let uri = unsafe { (*action).uri.uri };
        if uri.is_null() {
            return LinkTarget::Other;
        }
        return LinkTarget::Uri(unsafe { CStr::from_ptr(uri) }.to_string_lossy().into_owned());
    }
    if kind == ffi::POPPLER_ACTION_GOTO_DEST {
        let dest = unsafe { (*action).goto_dest.dest };
        return unsafe { dest_target(document, dest) };
    }
    LinkTarget::Other
}

/// Resolves a destination (following a named one through the document's
/// name tables) to a page and a view. A named destination nobody defined
/// is [`LinkTarget::Unresolved`] — not [`LinkTarget::Other`], which is for
/// actions that are simply not links within the document.
///
/// # Safety
/// `dest` may be null; otherwise it must be a valid Poppler destination
/// that outlives the call.
unsafe fn dest_target(document: &poppler::Document, dest: *mut ffi::PopplerDest) -> LinkTarget {
    if dest.is_null() {
        return LinkTarget::Other;
    }
    if unsafe { (*dest).type_ } != ffi::POPPLER_DEST_NAMED {
        return unsafe { resolved_target(document, dest) }.unwrap_or(LinkTarget::Other);
    }
    let name = unsafe { (*dest).named_dest };
    if name.is_null() {
        return LinkTarget::Other;
    }
    let missing = || LinkTarget::Unresolved(unsafe { CStr::from_ptr(name) }.to_string_lossy().into_owned());
    let document_ptr = ToGlibPtr::<*mut ffi::PopplerDocument>::to_glib_none(document).0;
    // SAFETY: `document_ptr` borrows the live document; `name` is a
    // NUL-terminated string owned by `dest`. The result is owned by us and
    // freed below, after its plain data has been copied out.
    let resolved = unsafe { ffi::poppler_document_find_dest(document_ptr, name) };
    if resolved.is_null() {
        return missing();
    }
    let target = unsafe { resolved_target(document, resolved) };
    unsafe { ffi::poppler_dest_free(resolved) };
    // Found in the name table but leading nowhere (a page that is not in
    // the document) is just as dead as not found.
    target.unwrap_or_else(missing)
}

/// The target of a destination that names a page directly.
///
/// # Safety
/// `dest` must be a valid, non-null Poppler destination.
unsafe fn resolved_target(document: &poppler::Document, dest: *mut ffi::PopplerDest) -> Option<LinkTarget> {
    let (kind, page_num, left, top, changes) = unsafe {
        let dest = &*dest;
        (dest.type_, dest.page_num, dest.left, dest.top, dest.change_left)
    };
    // Poppler counts pages from 1.
    let page = usize::try_from(page_num).ok()?.checked_sub(1)?;
    let target_page = i32::try_from(page).ok().and_then(|index| document.page(index))?;

    // The crop box is the origin the project measures pages from, and the
    // dimensions it compares the reported size against.
    let crop = unsafe { crop_box(&target_page) };
    let (width, height) = target_page.size();
    let sideways = (width - crop.height).abs() < SIZE_TOLERANCE
        && (height - crop.width).abs() < SIZE_TOLERANCE
        && (width - height).abs() > SIZE_TOLERANCE;

    let has_left = changes & CHANGE_LEFT != 0;
    let has_top = changes & CHANGE_TOP != 0;
    let x = left - crop.x;
    let y = crop.y + crop.height - top;

    let view = if sideways {
        // A page turned by /Rotate 90/270: destination coordinates are in
        // the *unrotated* space and the stored turn is not available here,
        // so a precise anchor cannot be placed. Show the page instead.
        LinkView::Top
    } else {
        match kind {
            ffi::POPPLER_DEST_FIT | ffi::POPPLER_DEST_FITB => LinkView::WholePage,
            ffi::POPPLER_DEST_XYZ => match (has_left, has_top) {
                (false, false) => LinkView::Top,
                (left_given, top_given) => LinkView::At {
                    x: if left_given { x } else { 0.0 },
                    y: if top_given { y } else { 0.0 },
                },
            },
            ffi::POPPLER_DEST_FITH | ffi::POPPLER_DEST_FITBH => LinkView::At { x: 0.0, y },
            ffi::POPPLER_DEST_FITV | ffi::POPPLER_DEST_FITBV => LinkView::At { x, y: 0.0 },
            ffi::POPPLER_DEST_FITR => LinkView::At { x, y },
            _ => LinkView::Top,
        }
    };
    Some(LinkTarget::Page { page, view })
}

/// A page's crop box as `(x, y, width, height)` in PDF user space.
///
/// # Safety
/// Nothing beyond the usual: `page` is a live Poppler page.
unsafe fn crop_box(page: &poppler::Page) -> PageRect {
    let page_ptr = ToGlibPtr::<*mut ffi::PopplerPage>::to_glib_none(page).0;
    let mut rect = ffi::PopplerRectangle {
        x1: 0.0,
        y1: 0.0,
        x2: 0.0,
        y2: 0.0,
    };
    // SAFETY: `page_ptr` borrows the live page and `rect` is a valid
    // out-pointer for the call's duration.
    unsafe { ffi::poppler_page_get_crop_box(page_ptr, &mut rect) };
    PageRect {
        x: rect.x1.min(rect.x2),
        y: rect.y1.min(rect.y2),
        width: (rect.x2 - rect.x1).abs(),
        height: (rect.y2 - rect.y1).abs(),
    }
}
