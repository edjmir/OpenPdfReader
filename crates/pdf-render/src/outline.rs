//! Outline (table of contents) extraction.
//!
//! poppler-rs 0.26 does not bind `poppler_index_iter_get_action` (and its
//! `IndexIter::new` is unsound for documents without an outline: the C
//! function returns NULL, which the non-nullable wrapper cannot represent),
//! so this module walks the index through the raw `poppler::ffi` bindings.
//! All `unsafe` in the crate is confined to the raw-ffi modules (here and
//! `signatures`); every pointer is created, checked and freed within.

#![deny(unsafe_op_in_unsafe_fn)]

use std::ffi::CStr;

use glib::translate::ToGlibPtr;
use pdf_core::OutlineEntry;
use poppler::ffi;

/// The document outline as a flat pre-order list; empty when there is none.
pub fn document_outline(document: &poppler::Document) -> Vec<OutlineEntry> {
    let stash = document.to_glib_none();
    let mut entries = Vec::new();
    unsafe {
        let iter = ffi::poppler_index_iter_new(stash.0);
        if !iter.is_null() {
            walk(stash.0, iter, 0, &mut entries);
            ffi::poppler_index_iter_free(iter);
        }
    }
    entries
}

/// Walks one sibling chain, recursing into children (pre-order).
///
/// # Safety
/// `document` and `iter` must be valid, non-null Poppler pointers; the
/// caller retains ownership of both.
unsafe fn walk(
    document: *mut ffi::PopplerDocument,
    iter: *mut ffi::PopplerIndexIter,
    depth: usize,
    entries: &mut Vec<OutlineEntry>,
) {
    loop {
        let action = unsafe { ffi::poppler_index_iter_get_action(iter) };
        if !action.is_null() {
            unsafe {
                push_entry(document, action, depth, entries);
                ffi::poppler_action_free(action);
            }
        }
        let child = unsafe { ffi::poppler_index_iter_get_child(iter) };
        if !child.is_null() {
            unsafe {
                walk(document, child, depth + 1, entries);
                ffi::poppler_index_iter_free(child);
            }
        }
        if unsafe { ffi::poppler_index_iter_next(iter) } == 0 {
            break;
        }
    }
}

/// Converts one Poppler action into an [`OutlineEntry`].
///
/// # Safety
/// `document` and `action` must be valid, non-null Poppler pointers.
unsafe fn push_entry(
    document: *mut ffi::PopplerDocument,
    action: *mut ffi::PopplerAction,
    depth: usize,
    entries: &mut Vec<OutlineEntry>,
) {
    // Every variant of the PopplerAction union starts with {type, title}
    // (the PopplerActionAny prefix), so title and type are always readable.
    let any = unsafe { (*action).any };
    let title = if any.title.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(any.title) }
            .to_string_lossy()
            .into_owned()
    };
    // Only in-document jumps carry a page; links, launches etc. do not.
    let page = if any.type_ == ffi::POPPLER_ACTION_GOTO_DEST {
        unsafe { dest_page(document, (*action).goto_dest.dest) }
    } else {
        None
    };
    entries.push(OutlineEntry { title, page, depth });
}

/// Resolves a destination to a 0-based page index, following named
/// destinations through the document's name tables.
///
/// # Safety
/// `document` must be a valid, non-null Poppler pointer; `dest` may be null
/// (borrowed from the owning action either way).
unsafe fn dest_page(
    document: *mut ffi::PopplerDocument,
    dest: *mut ffi::PopplerDest,
) -> Option<usize> {
    if dest.is_null() {
        return None;
    }
    if unsafe { (*dest).type_ } == ffi::POPPLER_DEST_NAMED {
        let named = unsafe { (*dest).named_dest };
        if named.is_null() {
            return None;
        }
        let resolved = unsafe { ffi::poppler_document_find_dest(document, named) };
        if resolved.is_null() {
            return None;
        }
        let page = unsafe { page_index(resolved) };
        unsafe { ffi::poppler_dest_free(resolved) };
        page
    } else {
        unsafe { page_index(dest) }
    }
}

/// 0-based page index of a resolved destination (Poppler counts from 1).
///
/// # Safety
/// `dest` must be a valid, non-null Poppler pointer.
unsafe fn page_index(dest: *mut ffi::PopplerDest) -> Option<usize> {
    let page_num = unsafe { (*dest).page_num };
    usize::try_from(page_num).ok()?.checked_sub(1)
}
