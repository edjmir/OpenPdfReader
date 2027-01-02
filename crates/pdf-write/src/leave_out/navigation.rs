//! Links, bookmarks, named destinations, page labels and articles.

use std::collections::{HashMap, HashSet};

use lopdf::{Dictionary, Document, Object, ObjectId};

use super::{is_named, leaf, tree, Work, MAX_DEPTH};
use crate::forms::{deref, deref_array};

/// Where a destination leads.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Leads {
    ToKept,
    ToGone,
    /// To nothing that can be found.
    Nowhere,
}

/// The destinations with a name, of both kinds: those of PDF 1.1 are in a
/// dictionary, and the others in a tree.
pub(super) fn named_destinations(document: &Document) -> HashMap<Vec<u8>, Object> {
    let Ok(catalog) = document.catalog() else { return HashMap::new() };
    let old = catalog.get(b"Dests").ok().and_then(|old| deref(document, old)?.as_dict().ok());
    let names = catalog.get(b"Names").ok().and_then(|names| deref(document, names)?.as_dict().ok());
    let new = names.and_then(|names| names.get(b"Dests").ok()).map(|root| tree(document, root, b"Names"));
    let old = old.into_iter().flat_map(|old| old.iter().map(|(name, value)| (name.clone(), value.clone())));
    let new = new.into_iter().flatten().filter_map(|(name, value)| Some((name.as_str().ok()?.to_vec(), value)));
    old.chain(new).collect()
}

impl Work<'_> {
    fn leads(&self, destination: &Object, depth: usize) -> Leads {
        if depth > 8 {
            return Leads::Nowhere;
        }
        let Some(destination) = deref(self.document, destination) else { return Leads::Nowhere };
        match destination {
            Object::Array(list) => match list.first() {
                Some(Object::Reference(page)) if self.stays.contains(page) => Leads::ToKept,
                Some(Object::Reference(page)) if self.gone.contains(page) => Leads::ToGone,
                // Against the rules, but there are files with the number of the page.
                Some(Object::Integer(number)) => {
                    match usize::try_from(*number).ok().and_then(|number| self.all.get(number)) {
                        Some(page) if self.stays.contains(page) => Leads::ToKept,
                        Some(_) => Leads::ToGone,
                        None => Leads::Nowhere,
                    }
                }
                _ => Leads::Nowhere,
            },
            Object::String(name, _) | Object::Name(name) => {
                self.names.get(name).map_or(Leads::Nowhere, |found| self.leads(found, depth + 1))
            }
            Object::Dictionary(dictionary) => {
                dictionary.get(b"D").map_or(Leads::Nowhere, |destination| self.leads(destination, depth + 1))
            }
            _ => Leads::Nowhere,
        }
    }

    fn is_dead(&self, destination: &Object) -> bool {
        match self.leads(destination, 0) {
            Leads::ToKept => false,
            Leads::ToGone => true,
            Leads::Nowhere => self.apart,
        }
    }

    /// Whether `action` must go: it leads to a page that is not there or, in a
    /// file of its own, it runs or opens something of the document.
    pub(super) fn is_dead_action(&self, action: &Dictionary) -> bool {
        if action.has_type(b"StructElem") {
            return false;
        }
        match action.get(b"S").and_then(Object::as_name) {
            Ok(b"GoTo") => action.get(b"D").is_ok_and(|destination| self.is_dead(destination)),
            Ok(b"JavaScript") => self.apart && action.has(b"JS"),
            Ok(b"GoToE") => self.apart,
            _ => false,
        }
    }

    /// Whether `item`, a link or a bookmark, leads somewhere that is gone. `None`
    /// if it leads nowhere by itself.
    fn is_dead_link(&self, item: &Dictionary) -> Option<bool> {
        if let Ok(destination) = item.get(b"Dest") {
            return Some(self.is_dead(destination));
        }
        let action = item.get(b"A").ok().and_then(|action| deref(self.document, action)?.as_dict().ok())?;
        Some(self.is_dead_action(action))
    }

    /// Takes out the links of the kept pages that lead to one that is gone.
    pub(super) fn links(&mut self) {
        for &page in self.kept {
            let list = self.dictionary(page).and_then(|page| page.get(b"Annots").ok());
            let Some(mut list) = list.and_then(|list| deref_array(self.document, list)).cloned() else { continue };
            self.take_out(&mut list, |work, annotation, _| {
                is_named(annotation, b"Subtype", b"Link") && work.is_dead_link(annotation) == Some(true)
            });
            self.set_annotations(page, list);
        }
        let Ok(action) = self.document.catalog().and_then(|catalog| catalog.get(b"OpenAction")) else { return };
        let dead = match deref(self.document, action) {
            Some(Object::Dictionary(action)) => self.is_dead_action(action),
            _ => self.is_dead(action),
        };
        if dead {
            self.set_in_catalog("OpenAction", None);
        }
    }

    /// The bookmarks that lead to pages that stay.
    pub(super) fn outline(&mut self) {
        let Ok(root) = self.document.catalog().and_then(|catalog| catalog.get(b"Outlines")).and_then(Object::as_reference)
        else {
            self.set_in_catalog("Outlines", None);
            return;
        };
        let mut seen = HashSet::from([root]);
        let (items, _) = self.bookmarks(root, 0, &mut seen);
        if items.is_empty() {
            self.gone.insert(root);
            self.set_in_catalog("Outlines", None);
            if self.document.catalog().is_ok_and(|catalog| is_named(catalog, b"PageMode", b"UseOutlines")) {
                self.set_in_catalog("PageMode", None);
            }
            return;
        }
        self.hang(root, &items, true);
    }

    /// The bookmarks under `parent` that stay, each with its own already in
    /// place, and whether any was lost. Those under one that goes take its place.
    fn bookmarks(&mut self, parent: ObjectId, depth: usize, seen: &mut HashSet<ObjectId>) -> (Vec<ObjectId>, bool) {
        let next = |work: &Self, item: ObjectId, key: &[u8]| {
            work.dictionary(item).and_then(|item| item.get(key).ok()?.as_reference().ok())
        };
        let (mut kept, mut lost) = (Vec::new(), false);
        let mut current = next(self, parent, b"First");
        while let Some(item) = current.filter(|&item| depth < MAX_DEPTH && seen.insert(item)) {
            current = next(self, item, b"Next");
            let (inside, fewer) = self.bookmarks(item, depth + 1, seen);
            let Some(bookmark) = self.dictionary(item) else { continue };
            let stays = match self.is_dead_link(bookmark) {
                Some(dead) => !dead && (!self.apart || self.leads_to_kept(bookmark) || !inside.is_empty()),
                // A heading, of what is under it.
                None => !inside.is_empty() || (!self.apart && !fewer),
            };
            if stays {
                let open = bookmark.get(b"Count").and_then(Object::as_i64).is_ok_and(|count| count > 0);
                self.hang(item, &inside, open);
                kept.push(item);
            } else {
                self.gone.insert(item);
                kept.extend(inside);
                lost = true;
            }
            lost |= fewer;
        }
        (kept, lost)
    }

    fn leads_to_kept(&self, bookmark: &Dictionary) -> bool {
        let action = bookmark.get(b"A").ok().and_then(|action| deref(self.document, action)?.as_dict().ok());
        let destination = bookmark.get(b"Dest").ok().or_else(|| action?.get(b"D").ok());
        destination.is_some_and(|destination| self.leads(destination, 0) == Leads::ToKept)
    }

    /// Hangs `items` under `parent`.
    fn hang(&mut self, parent: ObjectId, items: &[ObjectId], open: bool) {
        let mut shown = 0;
        for (place, &item) in items.iter().enumerate() {
            let Some(bookmark) = self.dictionary_mut(item) else { continue };
            shown += 1 + bookmark.get(b"Count").and_then(Object::as_i64).unwrap_or(0).max(0);
            bookmark.set("Parent", Object::Reference(parent));
            let beside = [("Prev", place.checked_sub(1)), ("Next", Some(place + 1))];
            for (key, other) in beside {
                match other.and_then(|other| items.get(other)) {
                    Some(&other) => bookmark.set(key, Object::Reference(other)),
                    None => {
                        bookmark.remove(key.as_bytes());
                    }
                }
            }
        }
        let Some(parent) = self.dictionary_mut(parent) else { return };
        if let (Some(&first), Some(&last)) = (items.first(), items.last()) {
            parent.set("First", Object::Reference(first));
            parent.set("Last", Object::Reference(last));
            parent.set("Count", Object::Integer(if open { shown } else { -shown }));
        } else {
            for key in [b"First".as_slice(), b"Last", b"Count"] {
                parent.remove(key);
            }
        }
    }

    /// The names that lead to pages that stay and, in a file of its own, nothing
    /// else that has a name: attachments and scripts.
    pub(super) fn destinations(&mut self) {
        if let Some(mut old) = self.of_catalog(b"Dests") {
            let dead: Vec<Vec<u8>> =
                old.iter().filter(|(_, value)| self.is_dead(value)).map(|(name, _)| name.clone()).collect();
            dead.iter().for_each(|name| {
                old.remove(name);
            });
            self.set_in_catalog("Dests", (!old.is_empty()).then_some(Object::Dictionary(old)));
        }
        let Some(mut names) = self.of_catalog(b"Names") else { return };
        if let Ok(root) = names.get(b"Dests") {
            let mut entries = tree(self.document, root, b"Names");
            let before = entries.len();
            entries.retain(|(_, value)| !self.is_dead(value));
            if entries.is_empty() {
                names.remove(b"Dests");
            } else if entries.len() < before || self.apart {
                entries.sort_by(|a, b| a.0.as_str().unwrap_or_default().cmp(b.0.as_str().unwrap_or_default()));
                names.set("Dests", leaf("Names", entries));
            }
        }
        if let Ok(root) = names.get(b"Pages") {
            let mut entries = tree(self.document, root, b"Names");
            entries.retain(|(_, page)| !self.is_gone(page));
            names.set("Pages", leaf("Names", entries));
        }
        if self.apart {
            let others: Vec<Vec<u8>> = names.iter().map(|(key, _)| key.clone()).filter(|key| key != b"Dests").collect();
            others.iter().for_each(|key| {
                names.remove(key);
            });
        }
        self.set_in_catalog("Names", (!names.is_empty()).then_some(Object::Dictionary(names)));
    }

    /// Each page keeps the label it had.
    pub(super) fn page_labels(&mut self) {
        let Ok(root) = self.document.catalog().and_then(|catalog| catalog.get(b"PageLabels")) else { return };
        let mut ranges: Vec<(usize, Dictionary)> = tree(self.document, root, b"Nums")
            .into_iter()
            .filter_map(|(start, label)| {
                let label = deref(self.document, &label)?.as_dict().ok()?.clone();
                Some((usize::try_from(start.as_i64().ok()?).ok()?, label))
            })
            .collect();
        ranges.sort_by_key(|(start, _)| *start);
        let places: HashMap<ObjectId, usize> = self.all.iter().enumerate().map(|(place, &page)| (page, place)).collect();
        let mut entries: Vec<(Object, Object)> = Vec::new();
        let mut last: Option<(usize, usize)> = None;
        for (now, page) in self.kept.iter().enumerate() {
            let Some(&before) = places.get(page) else { continue };
            let Some(range) = ranges.partition_point(|(start, _)| *start <= before).checked_sub(1) else {
                last = None;
                continue;
            };
            if last != Some((range, before.wrapping_sub(1))) {
                let (start, label) = &ranges[range];
                let mut label = label.clone();
                let first = label.get(b"St").and_then(Object::as_i64).unwrap_or(1);
                label.set("St", Object::Integer(first.saturating_add((before - start) as i64)));
                entries.push((Object::Integer(now as i64), Object::Dictionary(label)));
            }
            last = Some((range, before));
        }
        self.set_in_catalog("PageLabels", (!entries.is_empty()).then(|| leaf("Nums", entries)));
    }

    /// An article that goes through a page that is gone can't be followed.
    pub(super) fn threads(&mut self) {
        let Ok(threads) = self.document.catalog().and_then(|catalog| catalog.get(b"Threads")) else { return };
        let threads: Vec<ObjectId> = deref_array(self.document, threads)
            .into_iter()
            .flatten()
            .filter_map(|thread| thread.as_reference().ok())
            .collect();
        let mut stay = Vec::new();
        for thread in threads {
            let first = self.dictionary(thread).and_then(|thread| thread.get(b"F").ok()?.as_reference().ok());
            let (mut beads, mut whole) = (HashSet::new(), !self.apart);
            let mut current = first;
            while let Some(bead) = current.filter(|&bead| beads.insert(bead)) {
                let Some(bead) = self.dictionary(bead) else { break };
                whole &= !bead.get(b"P").is_ok_and(|page| self.is_gone(page));
                current = bead.get(b"N").ok().and_then(|next| next.as_reference().ok());
            }
            if whole {
                stay.push(Object::Reference(thread));
            } else {
                self.gone.extend(beads);
                self.gone.insert(thread);
            }
        }
        self.set_in_catalog("Threads", (!stay.is_empty()).then_some(Object::Array(stay)));
    }
}
