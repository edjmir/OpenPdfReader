//! Appending whole documents — the merge half of the write path.
//!
//! Each appended document is renumbered past the primary's object ids,
//! its objects are imported wholesale, and its pages are attached to the
//! primary's root Pages node (inheritable attributes materialized first —
//! an imported page leaves its old tree, and with it its inheritance
//! chain, behind). The appended documents' own catalogs and page trees
//! come along as unreachable objects and are pruned at the end.

use std::path::PathBuf;

use lopdf::{Document, Object, ObjectId};

use crate::leave_out::unsign;
use crate::pages::{materialize_inherited, root_pages_id};
use crate::WriteError;

/// Appends every page of `sources` (in the given order) after
/// `document`'s pages (in memory — saving lives in the crate root).
pub(crate) fn append_documents(
    document: &mut Document,
    sources: &[PathBuf],
) -> Result<(), WriteError> {
    if sources.is_empty() {
        return Ok(());
    }
    // What is made of several documents is none of those that were signed.
    unsign(document)?;
    let root_id = root_pages_id(document)?;

    let mut appended: Vec<ObjectId> = Vec::new();
    for path in sources {
        let mut other = crate::encrypt::load(path, None).map_err(|error| match error {
            WriteError::Encrypt(_) => WriteError::Locked(path.clone()),
            WriteError::Load(why) => WriteError::Load(format!("{}: {why}", path.display())),
            other => other,
        })?;
        unsign(&mut other)?;
        // Materialize while the pages can still see their old ancestors.
        let pages: Vec<ObjectId> = other.get_pages().into_values().collect();
        for page_id in pages {
            materialize_inherited(&mut other, page_id)?;
        }
        // Shift the whole document past the primary's ids — the imported
        // objects keep referencing each other consistently and cannot
        // collide with anything already present.
        other.renumber_objects_with(document.max_id + 1);
        document.max_id = other.max_id;
        appended.extend(other.get_pages().into_values());
        document.objects.extend(other.objects);
    }

    // Leaf-page count of the primary alone: the appended pages are not
    // reachable from the root until /Kids lists them below.
    let primary_count = document.get_pages().len();

    for &page_id in &appended {
        let page = document
            .get_dictionary_mut(page_id)
            .map_err(|error| WriteError::Malformed(error.to_string()))?;
        page.set("Parent", Object::Reference(root_id));
    }
    append_kids(
        document,
        root_id,
        appended.iter().map(|&id| Object::Reference(id)).collect(),
    )?;
    let root = document
        .get_dictionary_mut(root_id)
        .map_err(|error| WriteError::Malformed(error.to_string()))?;
    // The primary's tree may still be nested (no reorder ran): mixing
    // Page refs into the root's /Kids next to Pages nodes is valid as
    // long as /Count stays the number of *leaf* pages.
    root.set(
        "Count",
        Object::Integer((primary_count + appended.len()) as i64),
    );

    // Imported catalogs and abandoned page trees are dead weight now.
    document.prune_objects();
    Ok(())
}

/// Pushes `refs` onto the root's /Kids, following an indirect reference
/// when the array is stored as one.
fn append_kids(
    document: &mut Document,
    root_id: ObjectId,
    refs: Vec<Object>,
) -> Result<(), WriteError> {
    let kids_ref = document
        .get_dictionary(root_id)
        .ok()
        .and_then(|root| root.get(b"Kids").ok())
        .and_then(|entry| entry.as_reference().ok());

    if let Some(array_id) = kids_ref {
        let array = document
            .get_object_mut(array_id)
            .ok()
            .and_then(|object| match object {
                Object::Array(array) => Some(array),
                _ => None,
            })
            .ok_or_else(|| WriteError::Malformed("/Kids is not an array".into()))?;
        array.extend(refs);
        return Ok(());
    }

    let root = document
        .get_dictionary_mut(root_id)
        .map_err(|error| WriteError::Malformed(error.to_string()))?;
    match root.get_mut(b"Kids") {
        Ok(Object::Array(array)) => array.extend(refs),
        _ => return Err(WriteError::Malformed("/Kids is not an array".into())),
    }
    Ok(())
}
