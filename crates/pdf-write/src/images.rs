//! Listing and replacing the raster images a page draws.
//!
//! An image is an `/XObject /Subtype /Image` painted by a `Do` operator.
//! Unlike text, its geometry lives entirely in the **graphics state**: the
//! image always covers the unit square, and the current transformation
//! matrix (CTM) maps that square onto the page. So finding *where* a picture
//! lands means tracking `cm` through the `q`/`Q` stack — which nothing else
//! in this crate needed until now.
//!
//! **Replacement rewrites the image object in place**, keeping its object
//! id, so every `Do` in every content stream and resource dictionary still
//! resolves and no content stream has to be touched. The flip side is that
//! an object drawn on several pages (a letterhead logo, stored once and
//! reused) changes everywhere at once — [`PdfImage::pages_used`] reports
//! that so the editor can warn first.
//!
//! **Aspect ratio is preserved by padding, not by scaling.** Since the
//! content stream is left alone, the picture is still stretched onto
//! whatever rectangle the CTM describes; a replacement with different
//! proportions would be distorted. Instead the new picture is centred on a
//! transparent canvas whose proportions match the frame, so stretching it
//! back is a no-op. This works no matter how many places draw the image,
//! which rewriting the CTM would not.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use image::GenericImageView;
use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream};
use pdf_core::{ImageEdit, ImageId, PageRect, PdfImage};

use crate::annotations::page_box_top_left;
use crate::content_stream::{each_placing_operator, MAX_STREAM_BYTES};
use crate::{Change, WriteError};

/// How deep `Do` chains are followed (page → Form XObject → nested …).
const MAX_XOBJECT_DEPTH: usize = 4;

/// The most images and forms looked at in a page: a small file can draw each of
/// its forms many times from within another.
const MAX_DRAWN: usize = 100_000;

/// As many `q` as may be open at once. No real page comes near.
const MAX_SAVED_STATES: usize = 100_000;

/// A 2×3 PDF transformation matrix `[a b c d e f]`.
type Matrix = [f64; 6];

const IDENTITY: Matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

/// `first × second` — PDF composes left-to-right, so `cm` pre-multiplies the
/// current matrix.
fn multiply(first: Matrix, second: Matrix) -> Matrix {
    [
        first[0] * second[0] + first[1] * second[2],
        first[0] * second[1] + first[1] * second[3],
        first[2] * second[0] + first[3] * second[2],
        first[2] * second[1] + first[3] * second[3],
        first[4] * second[0] + first[5] * second[2] + second[4],
        first[4] * second[1] + first[5] * second[3] + second[5],
    ]
}

/// The page-space box the unit square covers under `matrix`, as
/// (x0, y0, x1, y1) in PDF coordinates (bottom-left origin).
///
/// All four corners are transformed and bounded, so a rotated or flipped
/// placement still yields the rectangle it actually occupies.
fn unit_square_bounds(matrix: Matrix) -> (f64, f64, f64, f64) {
    let [a, b, c, d, e, f] = matrix;
    let corners = [
        (e, f),
        (a + e, b + f),
        (c + e, d + f),
        (a + c + e, b + d + f),
    ];
    let (mut x0, mut y0) = corners[0];
    let (mut x1, mut y1) = corners[0];
    for (x, y) in corners {
        x0 = x0.min(x);
        y0 = y0.min(y);
        x1 = x1.max(x);
        y1 = y1.max(y);
    }
    (x0, y0, x1, y1)
}

/// Every raster image drawn by the document, in page order.
///
/// One entry per *occurrence*: an object drawn on three pages yields three
/// entries sharing an [`ImageId`] and reporting `pages_used == 3`.
pub fn list_images(source: &Path, password: Option<&str>) -> Result<Vec<PdfImage>, WriteError> {
    let document = crate::encrypt::load(source, password)?;
    Ok(collect_images(&document))
}

/// [`list_images`] against an already-loaded document.
pub(crate) fn collect_images(document: &Document) -> Vec<PdfImage> {
    let mut found = Vec::new();
    let mut per_page: Vec<HashSet<ObjectId>> = Vec::new();

    for (number, page_id) in document.get_pages() {
        let page = number.saturating_sub(1) as usize;
        let Ok((box_x0, box_y1)) = page_box_top_left(document, page_id) else {
            continue;
        };
        let mut placements = Vec::new();
        let mut visited = HashSet::new();
        walk_page(document, page_id, &mut placements, &mut visited);

        let mut on_this_page = HashSet::new();
        for (id, matrix) in placements {
            on_this_page.insert(id);
            let Some((width, height)) = image_size(document, id) else {
                continue;
            };
            let (x0, y0, x1, y1) = unit_square_bounds(matrix);
            found.push(PdfImage {
                id: ImageId {
                    number: id.0,
                    generation: id.1,
                },
                page,
                // PDF space (bottom-left) → the project's top-left points.
                rect: PageRect {
                    x: x0 - box_x0,
                    y: box_y1 - y1,
                    width: x1 - x0,
                    height: y1 - y0,
                },
                width,
                height,
                pages_used: 0, // filled in below, once every page is known
            });
        }
        per_page.push(on_this_page);
    }

    // How many pages draw each object — the "shared logo" signal.
    let mut pages_used: HashMap<ObjectId, usize> = HashMap::new();
    for page in &per_page {
        for id in page {
            *pages_used.entry(*id).or_default() += 1;
        }
    }
    for entry in &mut found {
        let id = (entry.id.number, entry.id.generation);
        entry.pages_used = pages_used.get(&id).copied().unwrap_or(1);
    }
    found
}

/// Collects `(image object, CTM)` for every image the page paints,
/// following `Do` into Form XObjects.
fn walk_page(
    document: &Document,
    page_id: ObjectId,
    out: &mut Vec<(ObjectId, Matrix)>,
    visited: &mut HashSet<ObjectId>,
) {
    let Ok(content) = document.get_page_content_with_limit(page_id, MAX_STREAM_BYTES) else {
        return;
    };
    let resources = page_resources(document, page_id);
    let mut drawn = 0;
    walk_content(document, &content, resources, IDENTITY, out, visited, 0, &mut drawn);
}

/// Runs the graphics-state machine over one content stream. `drawn` counts what
/// the page draws so far, forms inside forms included.
#[allow(clippy::too_many_arguments)]
fn walk_content(
    document: &Document,
    content: &[u8],
    resources: Option<&Dictionary>,
    initial: Matrix,
    out: &mut Vec<(ObjectId, Matrix)>,
    visited: &mut HashSet<ObjectId>,
    depth: usize,
    drawn: &mut usize,
) {
    if depth >= MAX_XOBJECT_DEPTH {
        return;
    }
    let mut ctm = initial;
    let mut stack: Vec<Matrix> = Vec::new();
    each_placing_operator(content, |operation| {
        match operation.operator.as_str() {
            "q" if stack.len() < MAX_SAVED_STATES => stack.push(ctm),
            "Q" => {
                if let Some(saved) = stack.pop() {
                    ctm = saved;
                }
            }
            "cm" => {
                if let Some(matrix) = matrix_operands(operation) {
                    ctm = multiply(matrix, ctm);
                }
            }
            "Do" => {
                *drawn += 1;
                if *drawn > MAX_DRAWN {
                    return false;
                }
                let Some(Object::Name(name)) = operation.operands.first() else {
                    return true;
                };
                let Some(xobjects) =
                    resources.and_then(|resources| dict_entry(document, resources, b"XObject"))
                else {
                    return true;
                };
                let Ok(Object::Reference(id)) = xobjects.get(name) else {
                    return true;
                };
                let Ok(stream) = document.get_object(*id).and_then(Object::as_stream) else {
                    return true;
                };
                match stream.dict.get(b"Subtype") {
                    Ok(Object::Name(kind)) if kind == b"Image" => out.push((*id, ctm)),
                    Ok(Object::Name(kind)) if kind == b"Form" => {
                        // A form draws in its own space: its /Matrix, then
                        // the CTM in force at the `Do`.
                        if !visited.insert(*id) {
                            return true; // already expanded (cycle guard)
                        }
                        let form_matrix = stream
                            .dict
                            .get(b"Matrix")
                            .ok()
                            .and_then(matrix_from_object)
                            .unwrap_or(IDENTITY);
                        let inner = stream
                            .dict
                            .get(b"Resources")
                            .ok()
                            .and_then(|object| deref_dict(document, object))
                            .or(resources);
                        if let Ok(inner_content) = stream.get_plain_content_with_limit(MAX_STREAM_BYTES) {
                            walk_content(
                                document,
                                &inner_content,
                                inner,
                                multiply(form_matrix, ctm),
                                out,
                                visited,
                                depth + 1,
                                drawn,
                            );
                        }
                        visited.remove(id);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        true
    });
}

/// The six numeric operands of a `cm`.
fn matrix_operands(operation: &lopdf::content::Operation) -> Option<Matrix> {
    let mut matrix = IDENTITY;
    for (slot, operand) in matrix.iter_mut().zip(operation.operands.iter()) {
        *slot = number(Some(operand))?;
    }
    (operation.operands.len() == 6).then_some(matrix)
}

/// A `/Matrix` array on a Form XObject.
fn matrix_from_object(object: &Object) -> Option<Matrix> {
    let Object::Array(items) = object else {
        return None;
    };
    if items.len() != 6 {
        return None;
    }
    let mut matrix = IDENTITY;
    for (slot, item) in matrix.iter_mut().zip(items) {
        *slot = number(Some(item))?;
    }
    Some(matrix)
}

/// Pixel dimensions of an image object.
fn image_size(document: &Document, id: ObjectId) -> Option<(u32, u32)> {
    let stream = document.get_object(id).and_then(Object::as_stream).ok()?;
    let width = stream.dict.get(b"Width").ok()?.as_i64().ok()?;
    let height = stream.dict.get(b"Height").ok()?.as_i64().ok()?;
    Some((u32::try_from(width).ok()?, u32::try_from(height).ok()?))
}

/// Applies each image replacement, rewriting the image object in place.
///
/// An edit naming an object that is not an image is a quiet no-op, matching
/// the other edit passes (the app validates up front).
pub(crate) fn replace_images(
    document: &mut Document,
    edits: &[ImageEdit],
) -> Result<(), WriteError> {
    if edits.is_empty() {
        return Ok(());
    }
    // Frames are measured before anything changes, so several edits cannot
    // see each other's half-applied state.
    let frames = frame_aspects(document);
    for edit in edits {
        let id = (edit.id.number, edit.id.generation);
        if !matches!(
            document.get_object(id).and_then(Object::as_stream),
            Ok(stream) if matches!(stream.dict.get(b"Subtype"), Ok(Object::Name(kind)) if kind == b"Image")
        ) {
            return Err(not_included(&edit.replacement));
        }
        let aspect = frames.get(&id).copied().unwrap_or(1.0);
        let (stream, smask) = encode_replacement(&edit.replacement, aspect)
            .map_err(|error| {
                eprintln!("{error}");
                not_included(&edit.replacement)
            })?;
        // The soft mask is a separate object; the image points at it.
        let mut stream = stream;
        match smask {
            Some(mask) => {
                let mask_id = document.add_object(mask);
                stream.dict.set("SMask", Object::Reference(mask_id));
            }
            None => {
                stream.dict.remove(b"SMask");
            }
        }
        document.set_object(id, stream);
    }
    Ok(())
}

fn not_included(replacement: &Path) -> WriteError {
    WriteError::NotIncluded(Change::Image(replacement.to_path_buf()))
}

/// Width ÷ height of the frame each image object is drawn into, taken from
/// its first occurrence. `1.0` when unknown.
fn frame_aspects(document: &Document) -> HashMap<ObjectId, f64> {
    let mut aspects = HashMap::new();
    for image in collect_images(document) {
        let id = (image.id.number, image.id.generation);
        if image.rect.height > 0.0 {
            aspects
                .entry(id)
                .or_insert(image.rect.width / image.rect.height);
        }
    }
    aspects
}

/// Builds the image XObject (and its soft mask, when anything is
/// transparent) for `path`, padded to `frame_aspect`.
fn encode_replacement(
    path: &Path,
    frame_aspect: f64,
) -> Result<(Stream, Option<Stream>), WriteError> {
    let decoded = image::open(path).map_err(|error| {
        WriteError::Malformed(format!(
            "could not read {}: {error}",
            path.file_name().unwrap_or_default().to_string_lossy()
        ))
    })?;
    let (width, height) = decoded.dimensions();
    if width == 0 || height == 0 {
        return Err(WriteError::Malformed("the image is empty".into()));
    }
    let source = decoded.to_rgba8();

    // Pad to the frame's proportions so the unit-square stretch cannot
    // distort the picture. The image keeps its own resolution; only
    // transparent margin is added on the short side.
    let aspect = if frame_aspect.is_finite() && frame_aspect > 0.0 {
        frame_aspect
    } else {
        1.0
    };
    // The smallest canvas with the frame's proportions that still contains
    // the picture: pad the *short* side, never scale the picture itself.
    let image_aspect = f64::from(width) / f64::from(height);
    let (canvas_width, canvas_height) = if image_aspect > aspect {
        // Relatively wider than the frame: keep the width, grow vertically.
        (width, ((f64::from(width) / aspect).round() as u32).max(height))
    } else {
        // Relatively taller: keep the height, grow horizontally.
        (((f64::from(height) * aspect).round() as u32).max(width), height)
    };
    let offset_x = (canvas_width - width) / 2;
    let offset_y = (canvas_height - height) / 2;

    let pixels = (canvas_width as usize) * (canvas_height as usize);
    let mut rgb = vec![0u8; pixels * 3];
    let mut alpha = vec![0u8; pixels];
    let mut transparent = false;
    for (x, y, pixel) in source.enumerate_pixels() {
        let target = ((y + offset_y) as usize) * (canvas_width as usize) + (x + offset_x) as usize;
        rgb[target * 3] = pixel[0];
        rgb[target * 3 + 1] = pixel[1];
        rgb[target * 3 + 2] = pixel[2];
        alpha[target] = pixel[3];
        transparent |= pixel[3] != 255;
    }
    // Padding is transparent, so any padding needs the mask too.
    transparent |= canvas_width != width || canvas_height != height;

    Ok(image_streams(
        canvas_width,
        canvas_height,
        rgb,
        transparent.then_some(alpha),
    ))
}

/// The image XObject for `rgb` (8 bits per channel, tight rows) and, given
/// an `alpha` channel, the soft mask to reference from its `/SMask`.
pub(crate) fn image_streams(
    width: u32,
    height: u32,
    rgb: Vec<u8>,
    alpha: Option<Vec<u8>>,
) -> (Stream, Option<Stream>) {
    let samples = |color_space: &[u8], data: Vec<u8>| {
        let mut stream = Stream::new(
            dictionary! {
                "Type" => Object::Name(b"XObject".to_vec()),
                "Subtype" => Object::Name(b"Image".to_vec()),
                "Width" => Object::Integer(i64::from(width)),
                "Height" => Object::Integer(i64::from(height)),
                "ColorSpace" => Object::Name(color_space.to_vec()),
                "BitsPerComponent" => Object::Integer(8),
            },
            data,
        );
        // Best effort: an uncompressed stream is still a valid one.
        let _ = stream.compress();
        stream
    };
    (
        samples(b"DeviceRGB", rgb),
        alpha.map(|alpha| samples(b"DeviceGray", alpha)),
    )
}

/// A numeric operand as `f64`.
fn number(operand: Option<&Object>) -> Option<f64> {
    match operand {
        Some(Object::Integer(value)) => Some(*value as f64),
        Some(Object::Real(value)) => Some(f64::from(*value)),
        _ => None,
    }
}

/// Dereferences an object expected to be a dictionary.
fn deref_dict<'a>(document: &'a Document, object: &'a Object) -> Option<&'a Dictionary> {
    match object {
        Object::Reference(id) => document.get_dictionary(*id).ok(),
        Object::Dictionary(dict) => Some(dict),
        _ => None,
    }
}

/// A named entry of `dict` resolved to a dictionary.
fn dict_entry<'a>(
    document: &'a Document,
    dict: &'a Dictionary,
    key: &[u8],
) -> Option<&'a Dictionary> {
    deref_dict(document, dict.get(key).ok()?)
}

/// The page's `/Resources`, following `/Parent` for inherited ones.
fn page_resources(document: &Document, page_id: ObjectId) -> Option<&Dictionary> {
    let mut node = page_id;
    for _ in 0..32 {
        let dict = document.get_dictionary(node).ok()?;
        if let Ok(resources) = dict.get(b"Resources") {
            return deref_dict(document, resources);
        }
        node = match dict.get(b"Parent") {
            Ok(Object::Reference(id)) => *id,
            _ => return None,
        };
    }
    None
}
