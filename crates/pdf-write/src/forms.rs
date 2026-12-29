//! Reading and filling AcroForm (interactive form) fields via lopdf.
//!
//! Both directions live in one engine so a field read for the panel and the
//! field written on save are the *same* object, matched by fully-qualified
//! name — no cross-engine correspondence. Poppler is used only to detect
//! that a document has fields at all (cheap, at open); everything here is
//! lopdf. v1 covers text fields, checkboxes and choice (dropdown) fields;
//! radio groups and push buttons are skipped.

use std::collections::HashSet;

use lopdf::{Dictionary, Document, Object, ObjectId, StringFormat};
use pdf_core::{FormField, FormFieldKind, FormFill, FormValue, PageRect};

use crate::field_look::{draw_value, ensure_appearance_string, shown_choice};
use crate::free_text::BoxFonts;
use crate::{Change, WriteError};

/// Field-flag bits (PDF 32000 tables 226–228).
const FF_MULTILINE: i64 = 1 << 12; // text fields
const FF_RADIO: i64 = 1 << 15; // button fields
const FF_PUSHBUTTON: i64 = 1 << 16; // button fields

/// Depth guard against pathological/cyclic field trees.
pub(crate) const MAX_FIELD_DEPTH: usize = 32;

/// Lists the fillable form fields of `source` (decrypting first with
/// `password` when the document is encrypted — lopdf cannot parse an
/// encrypted file). Empty when there is no form.
pub fn list_fields(
    source: &std::path::Path,
    password: Option<&str>,
) -> Result<Vec<FormField>, WriteError> {
    let source_file = crate::encrypt::resolve_source(source, password, source)?;
    let document =
        Document::load(source_file.path()).map_err(|error| WriteError::Load(error.to_string()))?;

    let mut fields = Vec::new();
    let mut visited = HashSet::new();
    for id in acroform_field_refs(&document) {
        collect_field(&document, id, "", None, 0, &mut visited, &mut fields);
    }
    Ok(fields)
}

/// Applies `fills` (keyed by fully-qualified name) to an already-loaded
/// document, and draws what the fields say now. A field that keeps its value
/// keeps its look; one that is not there fails.
pub(crate) fn fill_fields(document: &mut Document, fills: &[FormFill]) -> Result<(), WriteError> {
    if fills.is_empty() {
        return Ok(());
    }
    // Asked by the document already: what its fields look like is not known.
    let redraw = needs_appearances(document);
    let mut undrawn = false;
    let mut fonts = BoxFonts::default();
    let index = index_fields(document);
    for fill in fills {
        let entry = index
            .iter()
            .find(|entry| entry.name == fill.name)
            .ok_or_else(|| WriteError::NotIncluded(Change::Field(fill.name.clone())))?;
        let changed = value_of(document, entry.id).as_ref() != Some(&fill.value);
        if changed {
            apply_fill(document, entry, &fill.value)?;
        }
        if !changed && !redraw {
            continue;
        }
        let own = [entry.id];
        let widgets = if entry.widgets.is_empty() { &own[..] } else { &entry.widgets };
        for &widget in widgets {
            let drawn = match &fill.value {
                FormValue::Text(text) => draw_value(document, &mut fonts, entry.id, widget, text)?,
                FormValue::Choice(text) => {
                    let shown = shown_choice(document, entry.id, text);
                    draw_value(document, &mut fonts, entry.id, widget, &shown)?
                }
                // Their looks, one per state, come with the document.
                FormValue::Checkbox(_) | FormValue::Radio(_) => {
                    document.get_dictionary(widget).is_ok_and(|widget| widget.has(b"AP"))
                }
            };
            if !drawn {
                ensure_appearance_string(document, entry.id, widget);
                undrawn = true;
            }
        }
    }
    fonts.finish(document)?;
    // Readers draw every field anew when asked to, and the printing filters
    // then print none: only when there is something this could not draw.
    if redraw || undrawn {
        set_need_appearances(document, undrawn)?;
    }
    Ok(())
}

/// What the field holds, as it would be filled in.
fn value_of(document: &Document, id: ObjectId) -> Option<FormValue> {
    let dict = document.get_dictionary(id).ok()?;
    let ft = inherited(document, id, b"FT").and_then(|o| deref(document, o)).and_then(as_name_bytes)?;
    Some(match build_kind(document, dict, ft)? {
        FormFieldKind::Text { value, .. } => FormValue::Text(value),
        FormFieldKind::Choice { value, .. } => FormValue::Choice(value),
        FormFieldKind::Checkbox { checked, .. } => FormValue::Checkbox(checked),
        FormFieldKind::Radio { .. } => return None,
    })
}

/// `key` of a field, its own or from an ancestor or the whole form.
pub(crate) fn inherited<'a>(document: &'a Document, field: ObjectId, key: &[u8]) -> Option<&'a Object> {
    let mut node = field;
    for _ in 0..MAX_FIELD_DEPTH {
        let dict = document.get_dictionary(node).ok()?;
        if let Ok(value) = dict.get(key) {
            return Some(value);
        }
        match dict.get(b"Parent").ok().and_then(as_reference) {
            Some(parent) => node = parent,
            None => break,
        }
    }
    acroform(document)?.get(key).ok()
}

fn acroform(document: &Document) -> Option<&Dictionary> {
    deref_dict_at(document, document.catalog().ok()?, b"AcroForm")
}

fn needs_appearances(document: &Document) -> bool {
    acroform(document)
        .and_then(|form| deref(document, form.get(b"NeedAppearances").ok()?))
        .is_some_and(|needed| matches!(needed, Object::Boolean(true)))
}

/// A terminal field located in the tree: its name, dictionary id, and the
/// widget-annotation kids that carry appearance state (`/AS`).
struct FieldEntry {
    name: String,
    id: ObjectId,
    widgets: Vec<ObjectId>,
}

/// Top-level `/AcroForm /Fields` references, or empty when there is no form.
pub(crate) fn acroform_field_refs(document: &Document) -> Vec<ObjectId> {
    let Ok(catalog) = document.catalog() else {
        return Vec::new();
    };
    let Some(acroform) = catalog.get(b"AcroForm").ok().and_then(|o| deref_dict(document, o)) else {
        return Vec::new();
    };
    acroform
        .get(b"Fields")
        .ok()
        .and_then(|o| deref_array(document, o))
        .map(|array| array.iter().filter_map(as_reference).collect())
        .unwrap_or_default()
}

/// Walks a field node, recursing into sub-fields (kids that have their own
/// `/T`) and emitting terminal fillable fields to `out`.
fn collect_field(
    document: &Document,
    id: ObjectId,
    parent_name: &str,
    parent_ft: Option<Vec<u8>>,
    depth: usize,
    visited: &mut HashSet<ObjectId>,
    out: &mut Vec<FormField>,
) {
    if depth > MAX_FIELD_DEPTH || !visited.insert(id) {
        return;
    }
    let Ok(dict) = document.get_dictionary(id) else {
        return;
    };
    let name = qualified_name(document, dict, parent_name);
    let ft = field_type(document, dict).or(parent_ft);

    let field_kids = field_kids(document, dict);
    if !field_kids.is_empty() {
        for kid in field_kids {
            collect_field(document, kid, &name, ft.clone(), depth + 1, visited, out);
        }
        return;
    }

    let Some(ft) = ft else { return };
    let label = name.rsplit('.').next().unwrap_or(&name).to_owned();
    let flags = field_flags(document, dict);

    // A radio group is one field with a widget kid per option; emit one
    // FormField per option (they share the group name).
    if ft == b"Btn" && flags & FF_RADIO != 0 && flags & FF_PUSHBUTTON == 0 {
        let selected = dict
            .get(b"V")
            .ok()
            .and_then(|o| deref(document, o))
            .and_then(as_name_bytes)
            .map(<[u8]>::to_vec);
        for widget in widget_kids(document, dict) {
            let Ok(widget_dict) = document.get_dictionary(widget) else {
                continue;
            };
            let on_state = checkbox_on_state(document, widget_dict);
            let Some((page, rect)) = widget_geometry(document, widget_dict) else {
                continue;
            };
            out.push(FormField {
                name: name.clone(),
                label: label.clone(),
                kind: FormFieldKind::Radio {
                    selected: selected.as_deref() == Some(on_state.as_bytes()),
                    on_state,
                },
                page,
                rect,
            });
        }
        return;
    }

    if let Some(kind) = build_kind(document, dict, &ft) {
        let (page, rect) = widget_geometry(document, dict).unwrap_or((
            0,
            PageRect {
                x: 0.0,
                y: 0.0,
                width: 0.0,
                height: 0.0,
            },
        ));
        out.push(FormField {
            name,
            label,
            kind,
            page,
            rect,
        });
    }
}

/// The field's `/Ff` flag bits (own or 0).
fn field_flags(document: &Document, dict: &Dictionary) -> i64 {
    dict.get(b"Ff")
        .ok()
        .and_then(|o| deref(document, o))
        .and_then(as_integer)
        .unwrap_or(0)
}

/// The widget's page index and rectangle (top-left origin, points). The
/// geometry is on the field dict when the widget is merged, else on the
/// first widget kid. `None` when there is no locatable widget.
fn widget_geometry(document: &Document, dict: &Dictionary) -> Option<(usize, PageRect)> {
    let widget = if dict.get(b"Rect").is_ok() {
        dict
    } else {
        let kid = widget_kids(document, dict).into_iter().next()?;
        document.get_dictionary(kid).ok()?
    };
    let rect = widget.get(b"Rect").ok().and_then(|o| deref_array(document, o))?;
    if rect.len() != 4 {
        return None;
    }
    let coords: Vec<f64> = rect.iter().map(number).collect();
    let page_id = as_reference(widget.get(b"P").ok()?)?;
    let page = page_index(document, page_id)?;
    let height = page_height(document, page_id);
    // /Rect is [x0 y0 x1 y1] in bottom-left origin, any corner order.
    let (x0, x1) = (coords[0].min(coords[2]), coords[0].max(coords[2]));
    let (y0, y1) = (coords[1].min(coords[3]), coords[1].max(coords[3]));
    Some((
        page,
        PageRect {
            x: x0,
            y: height - y1, // flip to top-left origin
            width: x1 - x0,
            height: y1 - y0,
        },
    ))
}

/// 0-based page index of the page object `page_id`.
fn page_index(document: &Document, page_id: ObjectId) -> Option<usize> {
    document
        .get_pages()
        .iter()
        .find(|(_, &id)| id == page_id)
        .map(|(&number, _)| number as usize - 1)
}

/// The page's height in points from its (possibly inherited) MediaBox,
/// defaulting to US Letter.
fn page_height(document: &Document, page_id: ObjectId) -> f64 {
    let mut node = page_id;
    for _ in 0..MAX_FIELD_DEPTH {
        let Ok(dict) = document.get_dictionary(node) else {
            break;
        };
        if let Some(media_box) = dict.get(b"MediaBox").ok().and_then(|o| deref_array(document, o)) {
            if media_box.len() == 4 {
                return (number(&media_box[3]) - number(&media_box[1])).abs();
            }
        }
        match dict.get(b"Parent").ok().and_then(as_reference) {
            Some(parent) => node = parent,
            None => break,
        }
    }
    792.0
}

fn number(object: &Object) -> f64 {
    match object {
        Object::Integer(value) => *value as f64,
        Object::Real(value) => *value as f64,
        _ => 0.0,
    }
}

/// Like [`collect_field`] but records the located ids for writing.
fn index_fields(document: &Document) -> Vec<FieldEntry> {
    let mut entries = Vec::new();
    let mut visited = HashSet::new();
    for id in acroform_field_refs(document) {
        index_field(document, id, "", 0, &mut visited, &mut entries);
    }
    entries
}

fn index_field(
    document: &Document,
    id: ObjectId,
    parent_name: &str,
    depth: usize,
    visited: &mut HashSet<ObjectId>,
    out: &mut Vec<FieldEntry>,
) {
    if depth > MAX_FIELD_DEPTH || !visited.insert(id) {
        return;
    }
    let Ok(dict) = document.get_dictionary(id) else {
        return;
    };
    let name = qualified_name(document, dict, parent_name);
    let field_kids = field_kids(document, dict);
    if !field_kids.is_empty() {
        for kid in field_kids {
            index_field(document, kid, &name, depth + 1, visited, out);
        }
        return;
    }
    // Terminal: its widget kids (kids without a `/T`) carry `/AS`.
    let widgets = widget_kids(document, dict);
    out.push(FieldEntry { name, id, widgets });
}

/// The field's fully-qualified name (`parent.partial`), or the parent's when
/// the field has no partial name of its own.
pub(crate) fn qualified_name(document: &Document, dict: &Dictionary, parent_name: &str) -> String {
    match dict.get(b"T").ok().and_then(|o| deref_string(document, o)) {
        Some(partial) if parent_name.is_empty() => partial,
        Some(partial) => format!("{parent_name}.{partial}"),
        None => parent_name.to_owned(),
    }
}

pub(crate) fn field_type(document: &Document, dict: &Dictionary) -> Option<Vec<u8>> {
    dict.get(b"FT")
        .ok()
        .and_then(|o| deref(document, o))
        .and_then(as_name_bytes)
        .map(<[u8]>::to_vec)
}

/// Kids of `dict` that are themselves fields (they carry a `/T`).
pub(crate) fn field_kids(document: &Document, dict: &Dictionary) -> Vec<ObjectId> {
    kids(document, dict)
        .into_iter()
        .filter(|&kid| {
            document
                .get_dictionary(kid)
                .map(|d| d.get(b"T").is_ok())
                .unwrap_or(false)
        })
        .collect()
}

/// Kids of `dict` that are pure widget annotations (no `/T`).
fn widget_kids(document: &Document, dict: &Dictionary) -> Vec<ObjectId> {
    kids(document, dict)
        .into_iter()
        .filter(|&kid| {
            document
                .get_dictionary(kid)
                .map(|d| d.get(b"T").is_err())
                .unwrap_or(false)
        })
        .collect()
}

fn kids(document: &Document, dict: &Dictionary) -> Vec<ObjectId> {
    dict.get(b"Kids")
        .ok()
        .and_then(|o| deref_array(document, o))
        .map(|array| array.iter().filter_map(as_reference).collect())
        .unwrap_or_default()
}

fn build_kind(document: &Document, dict: &Dictionary, ft: &[u8]) -> Option<FormFieldKind> {
    let flags = dict
        .get(b"Ff")
        .ok()
        .and_then(|o| deref(document, o))
        .and_then(as_integer)
        .unwrap_or(0);
    match ft {
        b"Tx" => {
            let value = dict
                .get(b"V")
                .ok()
                .and_then(|o| deref_string(document, o))
                .unwrap_or_default();
            Some(FormFieldKind::Text {
                value,
                multiline: flags & FF_MULTILINE != 0,
            })
        }
        b"Btn" => {
            if flags & (FF_PUSHBUTTON | FF_RADIO) != 0 {
                return None; // push buttons and radio groups are out of scope
            }
            let on_state = checkbox_on_state(document, dict);
            let current = dict
                .get(b"V")
                .ok()
                .and_then(|o| deref(document, o))
                .and_then(as_name_bytes)
                .map(<[u8]>::to_vec);
            let checked = current.as_deref() == Some(on_state.as_bytes());
            Some(FormFieldKind::Checkbox { checked, on_state })
        }
        b"Ch" => {
            let value = dict
                .get(b"V")
                .ok()
                .and_then(|o| deref_string(document, o))
                .unwrap_or_default();
            Some(FormFieldKind::Choice {
                value,
                options: choice_options(document, dict),
            })
        }
        _ => None,
    }
}

/// The checkbox "on" state name — the non-`Off` key of the widget's
/// appearance dictionary — defaulting to `Yes`.
fn checkbox_on_state(document: &Document, dict: &Dictionary) -> String {
    // The /AP may be on the field dict (merged widget) or on a widget kid.
    let appearance_dict = deref_dict_at(document, dict, b"AP").or_else(|| {
        widget_kids(document, dict)
            .first()
            .and_then(|&kid| document.get_dictionary(kid).ok())
            .and_then(|widget| deref_dict_at(document, widget, b"AP"))
    });
    appearance_dict
        .and_then(|ap| deref_dict_at(document, ap, b"N"))
        .and_then(|normal| {
            normal
                .iter()
                .map(|(key, _)| key)
                .find(|key| key.as_slice() != b"Off")
                .map(|key| String::from_utf8_lossy(key).into_owned())
        })
        .unwrap_or_else(|| "Yes".to_owned())
}

fn choice_options(document: &Document, dict: &Dictionary) -> Vec<String> {
    let Some(options) = dict.get(b"Opt").ok().and_then(|o| deref_array(document, o)) else {
        return Vec::new();
    };
    options
        .iter()
        .filter_map(|option| match deref(document, option)? {
            // [export, display] pair → show the display string.
            Object::Array(pair) => pair.get(1).and_then(|o| string_of(document, o)),
            other => string_of(document, other),
        })
        .collect()
}

/// Writes one field's new value, plus `/AS` on its widgets for checkboxes.
fn apply_fill(
    document: &mut Document,
    entry: &FieldEntry,
    value: &FormValue,
) -> Result<(), WriteError> {
    match value {
        FormValue::Text(text) | FormValue::Choice(text) => {
            let field = field_mut(document, entry.id)?;
            field.set("V", encode_text(text));
            // Which of the options it was, no longer true.
            field.remove(b"I");
            // The looks it had say the old value.
            field.remove(b"AP");
            for &widget in &entry.widgets {
                if let Ok(widget) = document.get_dictionary_mut(widget) {
                    widget.remove(b"AP");
                }
            }
        }
        FormValue::Checkbox(checked) => {
            // Compute the on-state before borrowing the field mutably.
            let on_state = {
                let dict = document
                    .get_dictionary(entry.id)
                    .map_err(|error| WriteError::Malformed(error.to_string()))?;
                checkbox_on_state(document, dict)
            };
            let state = if *checked { on_state.as_str() } else { "Off" };
            let name = Object::Name(state.as_bytes().to_vec());
            let field = field_mut(document, entry.id)?;
            field.set("V", name.clone());
            field.set("AS", name.clone());
            for &widget in &entry.widgets {
                if let Ok(widget) = document.get_dictionary_mut(widget) {
                    widget.set("AS", name.clone());
                }
            }
        }
        FormValue::Radio(on_state) => {
            // The group value is the chosen option's on-state; each widget's
            // /AS is its own on-state if selected, else Off.
            let states: Vec<(ObjectId, String)> = entry
                .widgets
                .iter()
                .filter_map(|&widget| {
                    let dict = document.get_dictionary(widget).ok()?;
                    Some((widget, checkbox_on_state(document, dict)))
                })
                .collect();
            let field = field_mut(document, entry.id)?;
            field.set("V", Object::Name(on_state.as_bytes().to_vec()));
            for (widget, widget_on) in states {
                let state = if widget_on == *on_state { widget_on } else { "Off".to_owned() };
                if let Ok(widget) = document.get_dictionary_mut(widget) {
                    widget.set("AS", Object::Name(state.into_bytes()));
                }
            }
        }
    }
    Ok(())
}

fn field_mut(document: &mut Document, id: ObjectId) -> Result<&mut Dictionary, WriteError> {
    document
        .get_dictionary_mut(id)
        .map_err(|error| WriteError::Malformed(error.to_string()))
}

/// Sets `/AcroForm /NeedAppearances`: whether readers have to draw the fields
/// from their values.
fn set_need_appearances(document: &mut Document, needed: bool) -> Result<(), WriteError> {
    let acroform_id = document
        .catalog()
        .ok()
        .and_then(|catalog| catalog.get(b"AcroForm").ok())
        .and_then(as_reference);
    match acroform_id {
        Some(id) => {
            let acroform = field_mut(document, id)?;
            acroform.set("NeedAppearances", Object::Boolean(needed));
        }
        None => {
            // Inline AcroForm dictionary in the catalog.
            let catalog = document
                .catalog_mut()
                .map_err(|error| WriteError::Malformed(error.to_string()))?;
            if let Ok(Object::Dictionary(acroform)) = catalog.get_mut(b"AcroForm") {
                acroform.set("NeedAppearances", Object::Boolean(needed));
            }
        }
    }
    Ok(())
}

// --- small object helpers (pattern-based, to avoid lopdf API drift) ---

pub(crate) fn deref<'a>(document: &'a Document, object: &'a Object) -> Option<&'a Object> {
    document.dereference(object).ok().map(|(_, object)| object)
}

fn deref_dict<'a>(document: &'a Document, object: &'a Object) -> Option<&'a Dictionary> {
    match deref(document, object)? {
        Object::Dictionary(dict) => Some(dict),
        _ => None,
    }
}

fn deref_dict_at<'a>(
    document: &'a Document,
    dict: &'a Dictionary,
    key: &[u8],
) -> Option<&'a Dictionary> {
    deref_dict(document, dict.get(key).ok()?)
}

pub(crate) fn deref_array<'a>(document: &'a Document, object: &'a Object) -> Option<&'a Vec<Object>> {
    match deref(document, object)? {
        Object::Array(array) => Some(array),
        _ => None,
    }
}

fn deref_string(document: &Document, object: &Object) -> Option<String> {
    match deref(document, object)? {
        Object::String(bytes, _) => Some(decode_pdf_string(bytes)),
        _ => None,
    }
}

/// A displayable string from a string or name object.
pub(crate) fn string_of(document: &Document, object: &Object) -> Option<String> {
    match deref(document, object)? {
        Object::String(bytes, _) => Some(decode_pdf_string(bytes)),
        Object::Name(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
        _ => None,
    }
}

fn as_reference(object: &Object) -> Option<ObjectId> {
    match object {
        Object::Reference(id) => Some(*id),
        _ => None,
    }
}

fn as_name_bytes(object: &Object) -> Option<&[u8]> {
    match object {
        Object::Name(bytes) => Some(bytes),
        _ => None,
    }
}

fn as_integer(object: &Object) -> Option<i64> {
    match object {
        Object::Integer(value) => Some(*value),
        _ => None,
    }
}

/// Decodes a PDF text string: UTF-16BE when it carries the BOM, else the
/// PDFDocEncoding subset that coincides with Latin-1.
pub(crate) fn decode_pdf_string(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let units: Vec<u16> = rest
            .chunks_exact(2)
            .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        bytes.iter().map(|&byte| byte as char).collect()
    }
}

/// Encodes a value as a UTF-16BE hex string — safe for any Unicode and
/// serialized by lopdf without escaping pitfalls.
pub(crate) fn encode_text(text: &str) -> Object {
    let mut bytes = vec![0xFE, 0xFF];
    for unit in text.encode_utf16() {
        bytes.extend_from_slice(&unit.to_be_bytes());
    }
    Object::String(bytes, StringFormat::Hexadecimal)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_pdf_text_strings() {
        // ASCII, Latin-1 and non-Latin all survive encode → decode.
        for text in ["Hello", "café", "Ω≈日本"] {
            let Object::String(bytes, _) = encode_text(text) else {
                panic!("not a string");
            };
            assert_eq!(decode_pdf_string(&bytes), text);
        }
        // Bare Latin-1 (no BOM) decodes too.
        assert_eq!(decode_pdf_string(b"Plain"), "Plain");
    }
}
