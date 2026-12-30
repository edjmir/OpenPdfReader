//! How much of a file each of its digital signatures covers.
//!
//! A signature speaks only for the bytes that its `/ByteRange` names. Poppler
//! checks those and says nothing of the rest, so a document that was added to
//! after it was signed still has a valid signature.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use lopdf::{Dictionary, Document, Object, ObjectId};
use pdf_core::SignatureCoverage;

use crate::forms::{
    acroform_field_refs, deref, deref_array, field_kids, field_type, qualified_name, MAX_FIELD_DEPTH,
};
use crate::WriteError;

/// The coverage of every signature of `source`, by the fully-qualified name of
/// its field. Two fields with one name cannot be told apart: `Unknown`.
pub fn signature_coverage(
    source: &Path,
    password: Option<&str>,
) -> Result<HashMap<String, SignatureCoverage>, WriteError> {
    // The ranges are about the file as it is, whether or not it is encrypted.
    let bytes = std::fs::read(source).map_err(|error| WriteError::Load(error.to_string()))?;
    let readable = match password {
        // Decrypted beside the other temporary files: the folder of the
        // document may be read-only.
        Some(_) => {
            let name = format!("openpdfreader-signatures-{}.pdf", std::process::id());
            crate::encrypt::resolve_source(source, password, &std::env::temp_dir().join(name))?
        }
        None => crate::encrypt::resolve_source(source, None, source)?,
    };
    let document =
        Document::load(readable.path()).map_err(|error| WriteError::Load(error.to_string()))?;

    let mut found = HashMap::new();
    let mut visited = HashSet::new();
    for id in acroform_field_refs(&document) {
        collect(&document, &bytes, id, "", None, 0, &mut visited, &mut found);
    }
    Ok(found)
}

#[allow(clippy::too_many_arguments)]
fn collect(
    document: &Document,
    bytes: &[u8],
    id: ObjectId,
    parent_name: &str,
    parent_type: Option<Vec<u8>>,
    depth: usize,
    visited: &mut HashSet<ObjectId>,
    found: &mut HashMap<String, SignatureCoverage>,
) {
    if depth > MAX_FIELD_DEPTH || !visited.insert(id) {
        return;
    }
    let Ok(field) = document.get_dictionary(id) else { return };
    let name = qualified_name(document, field, parent_name);
    let kind = field_type(document, field).or(parent_type);
    let kids = field_kids(document, field);
    if !kids.is_empty() {
        for kid in kids {
            collect(document, bytes, kid, &name, kind.clone(), depth + 1, visited, found);
        }
        return;
    }
    if kind.as_deref() != Some(b"Sig") {
        return;
    }
    let coverage = field
        .get(b"V")
        .ok()
        .and_then(|value| deref(document, value))
        .and_then(|value| value.as_dict().ok())
        .and_then(|signature| coverage(document, signature, bytes))
        .unwrap_or(SignatureCoverage::Unknown);
    found
        .entry(name)
        .and_modify(|known| *known = SignatureCoverage::Unknown)
        .or_insert(coverage);
}

/// `None` when the signature does not say what it covers, or says it in a way
/// that makes no sense for this file.
fn coverage(document: &Document, signature: &Dictionary, bytes: &[u8]) -> Option<SignatureCoverage> {
    let ranges = deref_array(document, signature.get(b"ByteRange").ok()?)?
        .iter()
        .map(|number| usize::try_from(number.as_i64().ok()?).ok())
        .collect::<Option<Vec<usize>>>()?;
    let &[start, length, rest, rest_length] = ranges.as_slice() else {
        return None;
    };
    let end = start.checked_add(length)?;
    let covers_to = rest.checked_add(rest_length)?;
    // What is left out in the middle must be the signature, and only it.
    let Ok(Object::String(contents, _)) = signature.get(b"Contents") else {
        return None;
    };
    // The signature lies in the gap, unless the file is not the signed one.
    let gap = bytes.get(end..rest).filter(|gap| covers_to <= bytes.len() && holds(gap, contents));
    let Some(gap) = gap else {
        return Some(SignatureCoverage::Mismatch);
    };
    let whole = start == 0 && covers_to == bytes.len() && is_hexadecimal_of(gap, contents);
    Some(if whole { SignatureCoverage::WholeFile } else { SignatureCoverage::Part })
}

/// Whether the digits of `contents` are somewhere in `written`.
fn holds(written: &[u8], contents: &[u8]) -> bool {
    let digits: Vec<u8> =
        written.iter().filter(|byte| !byte.is_ascii_whitespace()).map(u8::to_ascii_lowercase).collect();
    let wanted: Vec<u8> = contents.iter().flat_map(|byte| format!("{byte:02x}").into_bytes()).collect();
    !wanted.is_empty() && digits.windows(wanted.len()).any(|part| part == wanted)
}

/// Whether `written` is exactly `<…>`, the digits of `contents`.
fn is_hexadecimal_of(written: &[u8], contents: &[u8]) -> bool {
    let Some(digits) = written.strip_prefix(b"<").and_then(|rest| rest.strip_suffix(b">")) else {
        return false;
    };
    digits.len() == contents.len() * 2
        && digits.chunks_exact(2).zip(contents).all(|(pair, &byte)| {
            std::str::from_utf8(pair)
                .ok()
                .filter(|pair| pair.bytes().all(|digit| digit.is_ascii_hexdigit()))
                .and_then(|pair| u8::from_str_radix(pair, 16).ok())
                == Some(byte)
        })
}
