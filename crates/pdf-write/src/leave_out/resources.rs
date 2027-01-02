//! Fonts, pictures and the like that only the pages left out draw.
//!
//! Many programs give every page the same list of resources, with the pictures
//! of all of them. Each page that stays gets a list with only what it names.

use std::collections::HashSet;

use lopdf::{Dictionary, Object, ObjectId, Stream};

use super::{is_named, Work};
use crate::forms::{deref, deref_array};

const KINDS: [&str; 6] = ["XObject", "Font", "Pattern", "Shading", "ExtGState", "Properties"];

impl Work<'_> {
    pub(super) fn resources(&mut self) {
        // Those of the pages that go, whether or not they use them.
        let theirs: HashSet<ObjectId> = self.reached(&self.left_out());
        if theirs.is_empty() {
            return;
        }
        // What a page draws may have a list of its own, maybe the same one.
        let mut owners: Vec<ObjectId> = self.reached(self.kept).into_iter().collect();
        owners.retain(|&id| self.dictionary(id).is_some_and(|object| object.has(b"Resources")));
        for owner in owners {
            if let Some(resources) = self.only_used(owner, &theirs) {
                if let Some(owner) = self.dictionary_mut(owner) {
                    owner.set("Resources", Object::Dictionary(resources));
                }
            }
        }
    }

    /// The resources of `owner`, a page or something drawn in it, without those of
    /// the pages left out that it does not name. `None` if there is none to take
    /// out, or if what it draws can't be read.
    fn only_used(&self, owner: ObjectId, theirs: &HashSet<ObjectId>) -> Option<Dictionary> {
        let drawn = self.dictionary(owner)?;
        let mut resources = deref(self.document, drawn.get(b"Resources").ok()?)?.as_dict().ok()?.clone();
        let list = |resources: &Dictionary, kind: &str| -> Option<Dictionary> {
            Some(deref(self.document, resources.get(kind.as_bytes()).ok()?)?.as_dict().ok()?.clone())
        };
        let is_theirs = |value: &Object| value.as_reference().map_or(true, |id| theirs.contains(&id));
        let doubtful = KINDS.iter().filter_map(|kind| list(&resources, kind)).any(|list| list.iter().any(|(_, value)| is_theirs(value)));
        if !doubtful {
            return None;
        }

        let mut named = HashSet::new();
        for stream in self.contents(owner)? {
            names(&self.read(stream)?, &mut named);
        }
        // What has no list of its own uses this one.
        let mut looked = HashSet::new();
        loop {
            let mut more = Vec::new();
            for (name, value) in KINDS.iter().filter_map(|kind| list(&resources, kind)).flat_map(|list| {
                list.iter().map(|(name, value)| (name.clone(), value.clone())).collect::<Vec<_>>()
            }) {
                if named.contains(&name) && looked.insert(name) {
                    more.extend(self.without_resources(&value));
                }
            }
            if more.is_empty() {
                break;
            }
            for stream in more {
                names(&self.read(&stream)?, &mut named);
            }
        }
        for kind in KINDS {
            let Some(mut entries) = list(&resources, kind) else { continue };
            let unused: Vec<Vec<u8>> = entries
                .iter()
                .filter(|(name, value)| is_theirs(value) && !named.contains(*name))
                .map(|(name, _)| name.clone())
                .collect();
            unused.iter().for_each(|name| {
                entries.remove(name);
            });
            resources.set(kind, Object::Dictionary(entries));
        }
        Some(resources)
    }

    /// The streams that draw `owner`, and the looks of its annotations that have
    /// no resources of their own.
    fn contents(&self, owner: ObjectId) -> Option<Vec<&Stream>> {
        let object = self.document.objects.get(&owner)?;
        if let Object::Stream(stream) = object {
            return Some(vec![stream]);
        }
        let dictionary = object.as_dict().ok()?;
        if let Some(glyphs) = dictionary.get(b"CharProcs").ok().and_then(|glyphs| deref(self.document, glyphs)?.as_dict().ok()) {
            return Some(glyphs.iter().filter_map(|(_, glyph)| deref(self.document, glyph)?.as_stream().ok()).collect());
        }
        let stream = |object| deref(self.document, object)?.as_stream().ok();
        match dictionary.get(b"Contents") {
            Err(_) => Some(Vec::new()),
            Ok(contents) => match deref_array(self.document, contents) {
                Some(list) => Some(list.iter().filter_map(stream).collect()),
                None => Some(stream(contents).into_iter().collect()),
            },
        }
    }

    /// The drawings in `resource` that use the resources of whoever draws them.
    fn without_resources(&self, resource: &Object) -> Vec<Stream> {
        let (mut found, mut seen) = (Vec::new(), HashSet::new());
        let mut next = Vec::new();
        super::references(resource, &mut next);
        while let Some(id) = next.pop() {
            if self.gone.contains(&id) || !seen.insert(id) {
                continue;
            }
            let Some(object) = self.document.objects.get(&id) else { continue };
            if object.as_dict().is_ok_and(|font| font.has(b"CharProcs") && !font.has(b"Resources")) {
                found.extend(self.contents(id).into_iter().flatten().cloned());
            }
            if let Object::Stream(stream) = object {
                let draws = is_named(&stream.dict, b"Subtype", b"Form") || stream.dict.has(b"PatternType");
                if draws && !stream.dict.has(b"Resources") {
                    found.push(stream.clone());
                }
            }
            super::references(object, &mut next);
        }
        found
    }

    fn read(&self, stream: &Stream) -> Option<Vec<u8>> {
        if stream.dict.has(b"Filter") { stream.decompressed_content().ok() } else { Some(stream.content.clone()) }
    }
}

/// Every name in `content`. Also what only looks like one, inside a text or a
/// picture: better one too many.
fn names(content: &[u8], found: &mut HashSet<Vec<u8>>) {
    let mut rest = content;
    while let Some(at) = rest.iter().position(|&byte| byte == b'/') {
        rest = &rest[at + 1..];
        let end = rest.iter().position(|byte| b"\0\t\n\x0c\r ()<>[]{}/%".contains(byte)).unwrap_or(rest.len());
        let (mut name, mut written) = (Vec::with_capacity(end), &rest[..end]);
        while let Some((&byte, after)) = written.split_first() {
            let code = after.get(..2).filter(|_| byte == b'#').and_then(|code| std::str::from_utf8(code).ok());
            match code.and_then(|code| u8::from_str_radix(code, 16).ok()) {
                Some(code) => {
                    name.push(code);
                    written = &after[2..];
                }
                None => {
                    name.push(byte);
                    written = after;
                }
            }
        }
        found.insert(name);
        rest = &rest[end..];
    }
}
