//! Form fields and digital signatures.

use std::collections::HashSet;

use lopdf::{Dictionary, Object, ObjectId};

use super::{is_named, Signatures, Work};
use crate::forms::{acroform_field_refs, deref, deref_array, inherited, MAX_FIELD_DEPTH};

impl Work<'_> {
    /// Whether `annotation` is where a signature is shown.
    pub(super) fn is_signature(&self, annotation: &Dictionary, id: Option<ObjectId>) -> bool {
        is_named(annotation, b"Subtype", b"Widget")
            && match id {
                Some(id) => self.is_signed_field(id),
                None => is_named(annotation, b"FT", b"Sig") && annotation.has(b"V"),
            }
    }

    fn is_signed_field(&self, id: ObjectId) -> bool {
        let is_signature = inherited(self.document, id, b"FT").and_then(|kind| deref(self.document, kind));
        is_signature.is_some_and(|kind| kind.as_name().is_ok_and(|kind| kind == b"Sig"))
            && inherited(self.document, id, b"V").and_then(|value| deref(self.document, value)).is_some_and(|value| !value.is_null())
    }

    /// The fields that are in some page that stays.
    pub(super) fn fields(&mut self) {
        let listed = acroform_field_refs(self.document);
        // Also those that the form does not list: a page shows them all the same.
        let mut roots = listed.clone();
        for &widget in &self.annotations {
            let mut field = widget;
            for _ in 0..MAX_FIELD_DEPTH {
                let parent = self.dictionary(field).filter(|field| field.has(b"FT") || field.has(b"T") || field.has(b"Kids") || is_named(field, b"Subtype", b"Widget"));
                let Some(parent) = parent.and_then(|field| field.get(b"Parent").ok()?.as_reference().ok()) else { break };
                field = parent;
            }
            roots.push(field);
        }
        let mut seen = HashSet::new();
        for root in roots {
            if seen.insert(root) && !self.field_stays(root, 0, &mut seen) {
                self.gone.insert(root);
            }
        }

        let signed = self.document.objects.iter().any(|(id, object)| {
            !self.gone.contains(id) && object.as_dict().is_ok_and(|field| field.has(b"V")) && self.is_signed_field(*id)
        });
        if !signed || self.signatures != Signatures::Keep {
            for key in ["Perms", "DSS", "Legal"] {
                self.set_in_catalog(key, None);
            }
        } else if let Some(mut permissions) = self.of_catalog(b"Perms") {
            // Given by a signature, which may be of a field that is gone.
            let signatures: HashSet<ObjectId> = self
                .document
                .objects
                .iter()
                .filter(|(id, _)| !self.gone.contains(id))
                .filter_map(|(_, field)| field.as_dict().ok()?.get(b"V").ok()?.as_reference().ok())
                .collect();
            let lost: Vec<Vec<u8>> = permissions
                .iter()
                .filter(|(_, value)| !value.as_reference().is_ok_and(|id| signatures.contains(&id)))
                .map(|(key, _)| key.clone())
                .collect();
            lost.iter().for_each(|key| {
                permissions.remove(key);
            });
            self.set_in_catalog("Perms", (!permissions.is_empty()).then_some(Object::Dictionary(permissions)));
        }

        let Some(mut form) = self.of_catalog(b"AcroForm") else { return };
        let stay: Vec<Object> = listed.iter().filter(|id| !self.gone.contains(id)).map(|&id| Object::Reference(id)).collect();
        if self.apart || stay.len() < listed.len() || self.kept.len() < self.all.len() {
            // The same form a second time, as a whole: it can't be cut.
            form.remove(b"XFA");
        }
        if !signed || self.signatures != Signatures::Keep {
            form.remove(b"SigFlags");
        }
        if stay.is_empty() && (self.apart || !listed.is_empty()) {
            self.set_in_catalog("AcroForm", None);
            return;
        }
        form.set("Fields", Object::Array(stay));
        self.set_in_catalog("AcroForm", Some(Object::Dictionary(form)));
    }

    /// Whether the field `id` is in some page that stays. Those under it that are
    /// not, go.
    fn field_stays(&mut self, id: ObjectId, depth: usize, seen: &mut HashSet<ObjectId>) -> bool {
        if depth > MAX_FIELD_DEPTH || self.gone.contains(&id) {
            return false;
        }
        if self.is_signed_field(id) {
            match self.signatures {
                Signatures::Keep => {}
                Signatures::Remove => return false,
                Signatures::Look => {
                    if let Some(field) = self.dictionary_mut(id) {
                        field.remove(b"V");
                    }
                }
            }
        }
        let Some(field) = self.dictionary(id) else { return false };
        let kids: Vec<Object> =
            field.get(b"Kids").ok().and_then(|kids| deref_array(self.document, kids)).cloned().unwrap_or_default();
        if kids.is_empty() {
            if self.annotations.contains(&id) {
                return true;
            }
            // In no page. What it says can't be seen, so a new file does without it.
            return !self.apart && !field.get(b"P").is_ok_and(|page| self.is_gone(page));
        }
        let stays: Vec<bool> = kids
            .iter()
            .map(|kid| {
                let Ok(kid) = kid.as_reference() else { return false };
                let stays = seen.insert(kid) && self.field_stays(kid, depth + 1, seen);
                if !stays {
                    self.gone.insert(kid);
                }
                stays
            })
            .collect();
        if !stays.contains(&true) {
            return false;
        }
        if stays.contains(&false) {
            self.lose_options(id, &kids, &stays);
            let kids = kids.into_iter().zip(&stays).filter(|(_, stays)| **stays).map(|(kid, _)| kid).collect();
            if let Some(field) = self.dictionary_mut(id) {
                field.set("Kids", Object::Array(kids));
            }
        }
        true
    }

    /// Some of the buttons of the group `id` go: neither what they say nor that
    /// one of them was chosen stays in it.
    fn lose_options(&mut self, id: ObjectId, kids: &[Object], stays: &[bool]) {
        let is_button = inherited(self.document, id, b"FT").is_some_and(|kind| kind.as_name().is_ok_and(|kind| kind == b"Btn"));
        if !is_button {
            return;
        }
        let states: HashSet<Vec<u8>> = kids
            .iter()
            .zip(stays)
            .filter(|(_, stays)| **stays)
            .filter_map(|(kid, _)| deref(self.document, kid)?.as_dict().ok()?.get(b"AP").ok())
            .filter_map(|looks| deref(self.document, looks)?.as_dict().ok()?.get(b"N").ok())
            .filter_map(|looks| deref(self.document, looks)?.as_dict().ok())
            .flat_map(|looks| looks.iter().map(|(state, _)| state.clone()))
            .collect();
        let options = self.dictionary(id).and_then(|field| field.get(b"Opt").ok());
        let options = options.and_then(|options| deref_array(self.document, options)).cloned();
        let Some(field) = self.dictionary_mut(id) else { return };
        for key in ["V", "DV"] {
            let lost = field.get(key.as_bytes()).is_ok_and(|value| !value.as_name().is_ok_and(|value| states.contains(value)));
            if lost {
                field.set(key, Object::Name(b"Off".to_vec()));
            }
        }
        if let Some(mut options) = options {
            // By place, so the others can't move.
            for (option, _) in options.iter_mut().zip(stays).filter(|(_, stays)| !**stays) {
                *option = Object::string_literal("");
            }
            field.set("Opt", Object::Array(options));
        }
    }
}
