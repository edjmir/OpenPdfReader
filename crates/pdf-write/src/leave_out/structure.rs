//! The tags of the document: what each part of a page is, for screen readers.

use std::collections::HashSet;

use lopdf::{Dictionary, Object, ObjectId};

use super::{leaf, tree, Work, MAX_DEPTH};
use crate::forms::deref;

/// What is left of a part of the structure.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Left {
    /// Something in a page that stays.
    Something,
    /// It had nothing, like an empty cell of a table.
    Nothing,
    Gone,
}

impl Work<'_> {
    pub(super) fn structure(&mut self) {
        if self.gone.is_empty() && !self.apart {
            return;
        }
        let Ok(entry) = self.document.catalog().and_then(|catalog| catalog.get(b"StructTreeRoot")) else { return };
        let entry = entry.clone();
        let Some(mut root) = self.of_catalog(b"StructTreeRoot") else { return };
        let mut parts = HashSet::new();
        let left = self.part(&mut root, None, 0, &mut parts);
        if left != Left::Something {
            self.gone.extend(parts);
            self.gone.extend(entry.as_reference().ok());
            self.set_in_catalog("StructTreeRoot", None);
            self.set_in_catalog("MarkInfo", None);
            return;
        }
        // Of the numbers that pages and annotations give to find their part.
        let used: HashSet<i64> = self
            .reached(self.kept)
            .into_iter()
            .filter_map(|id| self.dictionary(id))
            .flat_map(|object| [object.get(b"StructParents"), object.get(b"StructParent")])
            .filter_map(|number| number.ok()?.as_i64().ok())
            .collect();
        if let Ok(numbers) = root.get(b"ParentTree") {
            let entries = tree(self.document, numbers, b"Nums")
                .into_iter()
                .filter(|(number, _)| number.as_i64().is_ok_and(|number| used.contains(&number)))
                .filter_map(|(number, value)| {
                    let value = match deref(self.document, &value)? {
                        // By place: none can move.
                        Object::Array(list) => Object::Array(
                            list.iter().map(|part| if self.is_gone(part) { Object::Null } else { part.clone() }).collect(),
                        ),
                        _ if self.is_gone(&value) => return None,
                        _ => value,
                    };
                    Some((number, value))
                })
                .collect();
            root.set("ParentTree", leaf("Nums", entries));
        }
        if let Ok(names) = root.get(b"IDTree") {
            let mut entries = tree(self.document, names, b"Names");
            entries.retain(|(_, part)| !self.is_gone(part));
            root.set("IDTree", leaf("Names", entries));
        }
        match entry.as_reference().ok().and_then(|id| self.dictionary_mut(id)) {
            Some(place) => *place = root,
            None => self.set_in_catalog("StructTreeRoot", Some(Object::Dictionary(root))),
        }
    }

    /// Takes out of `part` what is of pages that are gone. `page` is the one of
    /// the part it is in, and `seen` every part so far.
    fn part(&mut self, part: &mut Dictionary, page: Option<ObjectId>, depth: usize, seen: &mut HashSet<ObjectId>) -> Left {
        let page = part.get(b"Pg").ok().and_then(|page| page.as_reference().ok()).or(page);
        let Ok(inside) = part.get(b"K") else {
            return if page.is_some_and(|page| self.gone.contains(&page)) { Left::Gone } else { Left::Nothing };
        };
        // (One that is alone may be without a list.)
        let inside = match deref(self.document, inside) {
            Some(Object::Array(list)) => list.clone(),
            _ => vec![inside.clone()],
        };
        let (mut stay, mut something, mut lost) = (Vec::new(), false, false);
        for item in inside {
            let (left, item) = self.inside(item, page, depth, seen);
            match left {
                Left::Gone => lost = true,
                _ => stay.push(item),
            }
            something |= left == Left::Something;
        }
        if lost || (self.apart && !something) {
            // They may say what the part that is gone did.
            for key in [b"T".as_slice(), b"Alt", b"ActualText", b"E"] {
                part.remove(key);
            }
        }
        let left = match (something, lost) {
            (true, _) => Left::Something,
            (false, true) => Left::Gone,
            (false, false) => Left::Nothing,
        };
        part.set("K", Object::Array(stay));
        left
    }

    fn inside(&mut self, item: Object, page: Option<ObjectId>, depth: usize, seen: &mut HashSet<ObjectId>) -> (Left, Object) {
        let in_page = |work: &Self, page: Option<ObjectId>| match page {
            Some(page) if work.stays.contains(&page) => Left::Something,
            None if !work.apart => Left::Something,
            _ => Left::Gone,
        };
        let id = item.as_reference().ok();
        let Some(Object::Dictionary(found)) = deref(self.document, &item) else {
            // A piece of the page, by its number.
            let is_number = deref(self.document, &item).is_some_and(|item| item.as_i64().is_ok());
            return (if is_number { in_page(self, page) } else { Left::Gone }, item);
        };
        let own_page = found.get(b"Pg").ok().and_then(|page| page.as_reference().ok()).or(page);
        if found.has_type(b"MCR") {
            return (in_page(self, own_page), item);
        }
        if found.has_type(b"OBJR") {
            let object = found.get(b"Obj").ok().and_then(|object| object.as_reference().ok());
            let left = match object {
                Some(object) if self.annotations.contains(&object) => Left::Something,
                Some(object) if self.gone.contains(&object) => Left::Gone,
                _ => in_page(self, own_page),
            };
            return (left, item);
        }
        if depth >= MAX_DEPTH * 2 || id.is_some_and(|id| !seen.insert(id)) {
            return (Left::Gone, item);
        }
        let mut part = found.clone();
        let left = self.part(&mut part, page, depth + 1, seen);
        if left == Left::Nothing && self.apart {
            for key in [b"T".as_slice(), b"Alt", b"ActualText", b"E"] {
                part.remove(key);
            }
        }
        match id {
            Some(id) if left == Left::Gone => {
                self.gone.insert(id);
                (left, item)
            }
            Some(id) => {
                self.document.objects.insert(id, Object::Dictionary(part));
                (left, item)
            }
            None => (left, Object::Dictionary(part)),
        }
    }
}
