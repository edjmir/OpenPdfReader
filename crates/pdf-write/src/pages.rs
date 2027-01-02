//! Reordering, deleting and extracting pages by rewriting the page tree.
//!
//! One operation covers all three: the tree is *flattened* so the root
//! Pages node holds exactly the listed pages, in the listed order — a
//! subset deletes (or extracts) the rest. Before re-parenting,
//! inheritable attributes (Resources, MediaBox, CropBox, Rotate) are
//! materialized onto each kept page — a page that inherited its MediaBox
//! from an intermediate node must carry it itself once that node drops
//! out of the chain. What belongs to the pages that are dropped goes with
//! them: see `leave_out`.

use lopdf::{Document, Object, ObjectId};

use crate::leave_out::leave_out;
use crate::{Purpose, WriteError};

/// Page-tree attributes that inherit through /Parent (PDF 32000, 7.7.3.4).
const INHERITABLE_KEYS: [&[u8]; 4] = [b"Resources", b"MediaBox", b"CropBox", b"Rotate"];

/// Keeps exactly the pages listed in `order`, in that order (in memory —
/// saving lives in the crate root): position `j` shows the page that was
/// at `order[j]`; unlisted pages are dropped. `order` must be distinct
/// in-range indices; empty keeps them all.
pub(crate) fn reorder_pages(document: &mut Document, order: &[usize], purpose: Purpose) -> Result<(), WriteError> {
    if order.is_empty() {
        if purpose != Purpose::Document {
            let pages: Vec<ObjectId> = document.get_pages().into_values().collect();
            leave_out(document, &pages, &pages, purpose)?;
        }
        return Ok(());
    }

    // 1-based in lopdf; collect in page order for 0-based indexing.
    let pages: Vec<ObjectId> = document.get_pages().into_values().collect();
    validate_page_selection(order, pages.len())?;
    let root_id = root_pages_id(document)?;

    // Also those that are dropped: what they used is asked before they go.
    for &page in &pages {
        materialize_inherited(document, page)?;
    }

    // Flatten: the kept pages hang directly off the root, in order.
    let kids: Vec<Object> = order
        .iter()
        .map(|&index| Object::Reference(pages[index]))
        .collect();
    let count = kids.len() as i64;
    for &index in order {
        let page = document
            .get_dictionary_mut(pages[index])
            .map_err(|error| WriteError::Malformed(error.to_string()))?;
        page.set("Parent", Object::Reference(root_id));
    }
    let root = document
        .get_dictionary_mut(root_id)
        .map_err(|error| WriteError::Malformed(error.to_string()))?;
    root.set("Kids", Object::Array(kids));
    root.set("Count", Object::Integer(count));

    if order.len() < pages.len() || purpose != Purpose::Document {
        let kept: Vec<ObjectId> = order.iter().map(|&index| pages[index]).collect();
        leave_out(document, &pages, &kept, purpose)?;
    }
    Ok(())
}

/// Copies inherited attribute values onto the page itself, where absent.
pub(crate) fn materialize_inherited(document: &mut Document, page_id: ObjectId) -> Result<(), WriteError> {
    let inherited: Vec<(&[u8], Object)> = INHERITABLE_KEYS
        .iter()
        .filter_map(|&key| {
            let page = document.get_dictionary(page_id).ok()?;
            if page.has(key) {
                return None; // the page's own value wins
            }
            inherited_value(document, page_id, key).map(|value| (key, value))
        })
        .collect();

    if inherited.is_empty() {
        return Ok(());
    }
    let page = document
        .get_dictionary_mut(page_id)
        .map_err(|error| WriteError::Malformed(error.to_string()))?;
    for (key, value) in inherited {
        page.set(key, value);
    }
    Ok(())
}

/// The first `key` found on the page's *ancestors* (the page itself is
/// known not to carry it). Clones the raw object — references stay valid,
/// the objects they point to survive the flattening.
fn inherited_value(document: &Document, page_id: ObjectId, key: &[u8]) -> Option<Object> {
    let mut node_id = document
        .get_dictionary(page_id)
        .ok()?
        .get(b"Parent")
        .ok()?
        .as_reference()
        .ok()?;
    // Bounded walk: cycles in /Parent chains must not hang the writer.
    for _ in 0..64 {
        let node = document.get_dictionary(node_id).ok()?;
        if let Ok(value) = node.get(key) {
            return Some(value.clone());
        }
        node_id = node.get(b"Parent").ok()?.as_reference().ok()?;
    }
    None
}

/// The root Pages node referenced by the document catalog.
pub(crate) fn root_pages_id(document: &Document) -> Result<ObjectId, WriteError> {
    document
        .catalog()
        .and_then(|catalog| catalog.get(b"Pages"))
        .and_then(|entry| entry.as_reference())
        .map_err(|error| WriteError::Malformed(error.to_string()))
}

/// `order` must be distinct, in-range page indices (any subset qualifies —
/// keeping fewer pages than the document has *is* deletion/extraction).
fn validate_page_selection(order: &[usize], count: usize) -> Result<(), WriteError> {
    let mut seen = vec![false; count];
    for &index in order {
        if index >= count {
            return Err(WriteError::PageOutOfBounds(index));
        }
        if seen[index] {
            return Err(WriteError::Malformed(format!(
                "page {index} appears twice in the new order"
            )));
        }
        seen[index] = true;
    }
    Ok(())
}
