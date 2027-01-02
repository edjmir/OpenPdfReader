//! What goes with the pages that are left out of a document.
//!
//! A page is not only its contents: bookmarks, fields, links, named
//! destinations, tags, layers and page labels tell of it from elsewhere. Here
//! all of that goes too, and the rest stays as it was. A file made with some
//! pages of a document (see [`Purpose`]) also leaves behind what is of the
//! document and not of its pages.
//!
//! First everything that goes is listed in `gone`. Each kind of reference to it
//! is then taken away in the way that suits it, and at the end the objects
//! themselves are deleted, so that one that was overlooked keeps nothing.

mod fields;
mod navigation;
mod resources;
mod structure;

use std::collections::{HashMap, HashSet};

use lopdf::{Dictionary, Document, Object, ObjectId};

use crate::forms::{deref, deref_array};
use crate::{Purpose, WriteError};

/// Deeper than any real document nests things.
const MAX_DEPTH: usize = 64;

/// What happens to the digital signatures.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Signatures {
    /// Those of the pages that stay, stay.
    Keep,
    /// Only what they look like stays, as any other drawing.
    Look,
    /// The new file is another one, that nobody signed.
    Remove,
}

impl Signatures {
    fn of(purpose: Purpose) -> Self {
        match purpose {
            Purpose::Document => Self::Keep,
            Purpose::NewFile => Self::Remove,
            Purpose::Paper => Self::Look,
        }
    }
}

/// Takes the pages of `all` that are not in `kept` out of `document`, with what
/// belongs to them. Both are in order, `all` as they were. The page tree must
/// already be the new one, and every page have its own attributes.
pub(crate) fn leave_out(
    document: &mut Document,
    all: &[ObjectId],
    kept: &[ObjectId],
    purpose: Purpose,
) -> Result<(), WriteError> {
    clean(document, all, kept, purpose != Purpose::Document, Signatures::of(purpose))
}

/// Takes the digital signatures out of a document that becomes part of another.
pub(crate) fn unsign(document: &mut Document) -> Result<(), WriteError> {
    let pages: Vec<ObjectId> = document.get_pages().into_values().collect();
    clean(document, &pages, &pages, false, Signatures::Remove)
}

fn clean(
    document: &mut Document,
    all: &[ObjectId],
    kept: &[ObjectId],
    apart: bool,
    signatures: Signatures,
) -> Result<(), WriteError> {
    let mut work = Work {
        names: navigation::named_destinations(document),
        document,
        all,
        kept,
        stays: kept.iter().copied().collect(),
        apart,
        signatures,
        gone: HashSet::new(),
        annotations: HashSet::new(),
    };
    work.list_pages();
    work.resources();
    work.annotations();
    work.fields();
    work.links();
    work.structure();
    work.outline();
    work.destinations();
    work.page_labels();
    work.threads();
    work.layers();
    work.catalog()?;
    work.sweep();
    Ok(())
}

struct Work<'a> {
    document: &'a mut Document,
    all: &'a [ObjectId],
    kept: &'a [ObjectId],
    /// The same, to ask for one.
    stays: HashSet<ObjectId>,
    /// The pages go to a file of their own.
    apart: bool,
    signatures: Signatures,
    /// The named destinations of the document.
    names: HashMap<Vec<u8>, Object>,
    /// The objects that must not be in the file.
    gone: HashSet<ObjectId>,
    /// The annotations of the pages that stay.
    annotations: HashSet<ObjectId>,
}

impl Work<'_> {
    fn dictionary(&self, id: ObjectId) -> Option<&Dictionary> {
        match self.document.objects.get(&id)? {
            Object::Dictionary(dictionary) => Some(dictionary),
            Object::Stream(stream) => Some(&stream.dict),
            _ => None,
        }
    }

    fn dictionary_mut(&mut self, id: ObjectId) -> Option<&mut Dictionary> {
        match self.document.objects.get_mut(&id)? {
            Object::Dictionary(dictionary) => Some(dictionary),
            Object::Stream(stream) => Some(&mut stream.dict),
            _ => None,
        }
    }

    /// The entry `key` of the catalog, when it is a dictionary, copied.
    fn of_catalog(&self, key: &[u8]) -> Option<Dictionary> {
        let value = self.document.catalog().ok()?.get(key).ok()?;
        deref(self.document, value)?.as_dict().ok().cloned()
    }

    /// Puts `value` in the catalog, or takes `key` out of it. What was there is
    /// not touched: others could use it.
    fn set_in_catalog(&mut self, key: &str, value: Option<Object>) {
        let Ok(catalog) = self.document.catalog_mut() else { return };
        match value {
            Some(value) => catalog.set(key, value),
            None => {
                catalog.remove(key.as_bytes());
            }
        }
    }

    fn is_gone(&self, object: &Object) -> bool {
        matches!(object, Object::Reference(id) if self.gone.contains(id))
    }

    /// The pages that are not kept, also those that no page tree lists.
    fn list_pages(&mut self) {
        let pages = self.document.objects.iter().filter(|(_, object)| is_page(object)).map(|(&id, _)| id);
        self.gone.extend(pages.chain(self.all.iter().copied()).filter(|id| !self.stays.contains(id)));
    }

    fn left_out(&self) -> Vec<ObjectId> {
        self.all.iter().copied().filter(|page| !self.stays.contains(page)).collect()
    }

    /// Lists the annotations of each page, and takes out of the kept ones those
    /// that go.
    fn annotations(&mut self) {
        let of = |work: &Self, page: ObjectId| -> Vec<Object> {
            let annotations = work.dictionary(page).and_then(|page| page.get(b"Annots").ok());
            annotations.and_then(|list| deref_array(work.document, list)).cloned().unwrap_or_default()
        };
        for &page in self.kept {
            self.annotations.extend(of(self, page).iter().filter_map(|item| item.as_reference().ok()));
        }
        let left_out: Vec<ObjectId> = self.gone.iter().copied().collect();
        for page in left_out {
            let theirs = of(self, page).into_iter().filter_map(|item| item.as_reference().ok());
            let theirs: Vec<ObjectId> = theirs.filter(|id| !self.annotations.contains(id)).collect();
            self.gone.extend(theirs);
        }
        for page in self.kept {
            let mut list = of(self, *page);
            if list.is_empty() {
                continue;
            }
            if self.signatures == Signatures::Remove {
                self.take_out(&mut list, |work, annotation, id| work.is_signature(annotation, id));
            }
            if self.apart {
                // (On paper, its icon is still seen.)
                if self.signatures != Signatures::Look {
                    self.take_out(&mut list, |_, annotation, _| is_named(annotation, b"Subtype", b"FileAttachment"));
                }
                // Another program may show a field in one page and say that it is of another.
                let page = *page;
                for id in list.iter().filter_map(|item| item.as_reference().ok()).collect::<Vec<_>>() {
                    if let Some(annotation) = self.dictionary_mut(id).filter(|annotation| annotation.has(b"P")) {
                        annotation.set("P", Object::Reference(page));
                    }
                }
            }
            self.set_annotations(*page, list);
        }
    }

    /// Takes out of `list` the annotations that are `unwanted`, with the windows
    /// of their comments.
    fn take_out(&mut self, list: &mut Vec<Object>, unwanted: impl Fn(&Self, &Dictionary, Option<ObjectId>) -> bool) {
        let goes: Vec<bool> = list
            .iter()
            .map(|item| {
                let annotation = deref(self.document, item).and_then(|annotation| annotation.as_dict().ok());
                annotation.is_some_and(|annotation| unwanted(self, annotation, item.as_reference().ok()))
            })
            .collect();
        for (item, _) in list.iter().zip(&goes).filter(|(_, goes)| **goes) {
            if let Ok(id) = item.as_reference() {
                self.gone.insert(id);
                self.annotations.remove(&id);
                let popup = self.dictionary(id).and_then(|annotation| annotation.get(b"Popup").ok()?.as_reference().ok());
                self.gone.extend(popup);
            }
        }
        let mut goes = goes.into_iter();
        list.retain(|item| !goes.next().unwrap_or(false) && !self.is_gone(item));
    }

    fn set_annotations(&mut self, page: ObjectId, list: Vec<Object>) {
        let Some(page) = self.dictionary_mut(page) else { return };
        if list.is_empty() {
            page.remove(b"Annots");
        } else {
            page.set("Annots", Object::Array(list));
        }
    }

    /// Everything that can be reached from `pages` without going through another
    /// page, a field or a link.
    fn reached(&self, pages: &[ObjectId]) -> HashSet<ObjectId> {
        let starts: HashSet<ObjectId> = pages.iter().copied().collect();
        let mut found = HashSet::new();
        let mut next = pages.to_vec();
        while let Some(id) = next.pop() {
            let Some(object) = self.document.objects.get(&id) else { continue };
            if !starts.contains(&id) && (is_page(object) || self.gone.contains(&id)) || !found.insert(id) {
                continue;
            }
            references(object, &mut next);
        }
        found
    }

    /// Layers that only the pages left out have.
    fn layers(&mut self) {
        let Some(mut properties) = self.of_catalog(b"OCProperties") else { return };
        let list = |properties: &Dictionary, document: &Document| -> Vec<ObjectId> {
            let layers = properties.get(b"OCGs").ok().and_then(|list| deref_array(document, list));
            layers.into_iter().flatten().filter_map(|layer| layer.as_reference().ok()).collect()
        };
        let layers = list(&properties, self.document);
        let of_kept: HashSet<ObjectId> = self.reached(self.kept);
        let others: HashSet<ObjectId> = match self.apart {
            true => layers.iter().copied().collect(),
            false => self.reached(&self.left_out()),
        };
        let unused: Vec<ObjectId> =
            layers.iter().copied().filter(|layer| others.contains(layer) && !of_kept.contains(layer)).collect();
        if unused.is_empty() {
            return;
        }
        self.gone.extend(&unused);
        if unused.len() == layers.len() {
            self.set_in_catalog("OCProperties", None);
            return;
        }
        // (The lists themselves are seen to at the end, as any other.)
        let configuration = |work: &Self, object: &Object| -> Option<Object> {
            let mut configuration = deref(work.document, object)?.as_dict().ok()?.clone();
            if let Some(order) = configuration.get(b"Order").ok().and_then(|order| deref_array(work.document, order)) {
                let order = work.order(order, 0);
                configuration.set("Order", Object::Array(order));
            }
            Some(Object::Dictionary(configuration))
        };
        if let Some(main) = properties.get(b"D").ok().and_then(|main| configuration(self, main)) {
            properties.set("D", main);
        }
        let more = properties.get(b"Configs").ok().and_then(|more| deref_array(self.document, more));
        if let Some(more) = more.map(|more| more.iter().filter_map(|one| configuration(self, one)).collect()) {
            properties.set("Configs", Object::Array(more));
        }
        self.set_in_catalog("OCProperties", Some(Object::Dictionary(properties)));
    }

    /// The layers as they are listed to the reader, without the groups (and their
    /// headings) that are left with none.
    fn order(&self, list: &[Object], depth: usize) -> Vec<Object> {
        let mut kept = Vec::new();
        for item in list {
            match deref(self.document, item) {
                _ if self.is_gone(item) => {}
                Some(Object::Array(group)) if depth < MAX_DEPTH => {
                    let group = self.order(group, depth + 1);
                    if group.iter().any(|item| !matches!(item, Object::String(..))) {
                        kept.push(Object::Array(group));
                    }
                }
                _ => kept.push(item.clone()),
            }
        }
        kept
    }

    /// What the catalog and the end of the file say of the whole document.
    fn catalog(&mut self) -> Result<(), WriteError> {
        if !self.apart {
            return Ok(());
        }
        // Those that tell how to show the pages that are there. Any other one,
        // also of versions to come, is of the document.
        const KEPT: [&[u8]; 15] = [
            b"Type", b"Version", b"Pages", b"PageLabels", b"Names", b"Dests", b"ViewerPreferences", b"PageLayout",
            b"Outlines", b"OpenAction", b"AcroForm", b"StructTreeRoot", b"MarkInfo", b"Lang", b"OCProperties",
        ];
        let catalog = self.document.catalog_mut().map_err(|error| WriteError::Malformed(error.to_string()))?;
        let keys: Vec<Vec<u8>> = catalog.iter().map(|(key, _)| key.clone()).collect();
        for key in keys.iter().filter(|key| !KEPT.contains(&key.as_slice()) && *key != b"OutputIntents") {
            catalog.remove(key);
        }
        let trailer = &mut self.document.trailer;
        let keys: Vec<Vec<u8>> = trailer.iter().map(|(key, _)| key.clone()).collect();
        for key in keys.iter().filter(|key| ![b"Root".as_slice(), b"Size"].contains(&key.as_slice())) {
            trailer.remove(key);
        }
        for &page in self.kept {
            if let Some(page) = self.dictionary_mut(page) {
                page.remove(b"Thumb");
                page.remove(b"B");
            }
        }
        Ok(())
    }

    /// The last step: no reference to what goes is left, and then it goes.
    fn sweep(&mut self) {
        let actions: Vec<ObjectId> = self
            .document
            .objects
            .iter()
            .filter(|(_, object)| object.as_dict().is_ok_and(|action| self.is_dead_action(action)))
            .map(|(&id, _)| id)
            .collect();
        self.gone.extend(actions);
        // All of them are looked at before any changes: where one leads may be
        // said in another.
        let mut swept: Vec<(ObjectId, Object)> = Vec::new();
        for (&id, object) in self.document.objects.iter().filter(|(id, _)| !self.gone.contains(id)) {
            let mut new = match object {
                // (Without its contents, which may be large.)
                Object::Stream(stream) => Object::Dictionary(stream.dict.clone()),
                Object::Dictionary(_) | Object::Array(_) => object.clone(),
                _ => continue,
            };
            self.sweep_object(&mut new, 0);
            swept.push((id, new));
        }
        for id in &self.gone {
            self.document.objects.remove(id);
        }
        for (id, new) in swept {
            match (self.document.objects.get_mut(&id), new) {
                (Some(Object::Stream(stream)), Object::Dictionary(dictionary)) => stream.dict = dictionary,
                (Some(object), new) => *object = new,
                (None, _) => {}
            }
        }
        let mut trailer = std::mem::take(&mut self.document.trailer);
        self.sweep_dictionary(&mut trailer, 0);
        self.document.trailer = trailer;
        self.document.prune_objects();
    }

    fn sweep_object(&self, object: &mut Object, depth: usize) {
        if depth > MAX_DEPTH * 4 {
            *object = Object::Null;
            return;
        }
        match object {
            Object::Array(list) => {
                let dead = |item: &Object| item.as_dict().is_ok_and(|action| self.is_dead_action(action));
                list.retain(|item| !self.is_gone(item) && !dead(item));
                list.iter_mut().for_each(|item| self.sweep_object(item, depth + 1));
            }
            Object::Dictionary(dictionary) => self.sweep_dictionary(dictionary, depth),
            _ => {}
        }
    }

    fn sweep_dictionary(&self, dictionary: &mut Dictionary, depth: usize) {
        let unwanted: Vec<Vec<u8>> = dictionary
            .iter()
            .filter(|(key, value)| {
                self.is_gone(value)
                    || value.as_dict().is_ok_and(|action| self.is_dead_action(action))
                    || (self.apart && is_of_the_document(dictionary, key, value))
            })
            .map(|(key, _)| key.clone())
            .collect();
        unwanted.iter().for_each(|key| {
            dictionary.remove(key);
        });
        dictionary.iter_mut().for_each(|(_, value)| self.sweep_object(value, depth + 1));
    }
}

/// Whether the entry `key` of some object is about the document, or the program
/// that made it, and not something that its pages show. The key alone is not
/// enough: resources have names that anybody chooses.
fn is_of_the_document(owner: &Dictionary, key: &[u8], value: &Object) -> bool {
    let links = matches!(value, Object::Reference(_) | Object::Dictionary(_) | Object::Array(_));
    let kind = |name: &[u8]| owner.has_type(name) || is_named(owner, b"Subtype", name);
    let typed = is_typed(owner) || owner.get(b"T").is_ok_and(|name| name.as_str().is_ok());
    match key {
        b"Metadata" | b"PieceInfo" | b"AF" | b"AA" => links && typed,
        b"EF" | b"RF" => kind(b"Filespec") || owner.get(b"F").is_ok_and(|name| name.as_str().is_ok()),
        b"FS" => kind(b"FileAttachment"),
        b"JS" => is_named(owner, b"S", b"Rendition") || is_named(owner, b"S", b"JavaScript"),
        _ => false,
    }
}

fn is_named(dictionary: &Dictionary, key: &[u8], name: &[u8]) -> bool {
    dictionary.get(key).and_then(Object::as_name).is_ok_and(|found| found == name)
}

/// Whether `dictionary` says what it is. A list of resources, or of the looks of
/// a button, does not, and its keys are names that anybody chose.
fn is_typed(dictionary: &Dictionary) -> bool {
    [b"Type".as_slice(), b"Subtype", b"S", b"FT"].iter().any(|key| dictionary.get(key).is_ok_and(|kind| kind.as_name().is_ok()))
        || dictionary.get(b"Length").is_ok_and(|length| length.as_i64().is_ok())
}

fn is_page(object: &Object) -> bool {
    object.as_dict().is_ok_and(|dictionary| dictionary.has_type(b"Page"))
}

/// The objects that `object` refers to, but for those that lead elsewhere.
fn references(object: &Object, found: &mut Vec<ObjectId>) {
    const ELSEWHERE: [&[u8]; 9] = [b"Parent", b"P", b"Dest", b"A", b"AA", b"B", b"PA", b"IRT", b"Pg"];
    match object {
        Object::Reference(id) => found.push(*id),
        Object::Array(list) => list.iter().for_each(|item| references(item, found)),
        Object::Dictionary(dictionary) => {
            let typed = is_typed(dictionary);
            dictionary
                .iter()
                .filter(|(key, _)| !typed || !ELSEWHERE.contains(&key.as_slice()))
                .for_each(|(_, value)| references(value, found));
        }
        Object::Stream(stream) => stream.dict.iter().for_each(|(_, value)| references(value, found)),
        _ => {}
    }
}

/// The entries of a tree of names or numbers (`leaves` is its key for them).
fn tree(document: &Document, root: &Object, leaves: &[u8]) -> Vec<(Object, Object)> {
    fn walk(
        document: &Document,
        node: &Object,
        leaves: &[u8],
        depth: usize,
        seen: &mut HashSet<ObjectId>,
        found: &mut Vec<(Object, Object)>,
    ) {
        if depth > MAX_DEPTH || node.as_reference().is_ok_and(|id| !seen.insert(id)) {
            return;
        }
        let Some(node) = deref(document, node).and_then(|node| node.as_dict().ok()) else { return };
        if let Some(list) = node.get(leaves).ok().and_then(|list| deref_array(document, list)) {
            let entries = list.chunks_exact(2).filter_map(|pair| Some((deref(document, &pair[0])?.clone(), pair[1].clone())));
            found.extend(entries);
        }
        for kid in node.get(b"Kids").ok().and_then(|kids| deref_array(document, kids)).into_iter().flatten() {
            walk(document, kid, leaves, depth + 1, seen, found);
        }
    }
    let mut found = Vec::new();
    walk(document, root, leaves, 0, &mut HashSet::new(), &mut found);
    found
}

/// The opposite of [`tree`], in a single node.
fn leaf(leaves: &str, entries: Vec<(Object, Object)>) -> Object {
    let list = entries.into_iter().flat_map(|(key, value)| [key, value]).collect();
    Object::Dictionary(Dictionary::from_iter([(leaves, Object::Array(list))]))
}
