//! Writing picture stamps (`/Stamp` annotations) with lopdf — a scanned
//! signature placed on a page. A *picture*: nothing here signs anything.
//!
//! An annotation rather than page content, like other editors do it: the
//! page underneath is untouched and the stamp can be selected and removed
//! again later. The picture is drawn by the annotation's own appearance
//! stream, its transparency by a soft mask, so the page shows through.

use std::collections::HashMap;
use std::sync::Arc;

use lopdf::{Dictionary, Document, Object, ObjectId, Stream};
use pdf_core::{Stamp, StampPicture};

use crate::annotations::{attach_to_page, PageFrame, FLAG_PRINT};
use crate::images::image_streams;
use crate::WriteError;

/// Image resource name inside the appearance stream.
const IMAGE_RESOURCE: &str = "Im0";

/// Adds `stamps` to `document` (in memory — saving and verification live in
/// the crate root). Page indices refer to the source order. Stamps sharing
/// a picture share the embedded image, however many pages they are on.
pub(crate) fn add_stamps(document: &mut Document, stamps: &[Stamp]) -> Result<(), WriteError> {
    let pages: Vec<ObjectId> = document.get_pages().into_values().collect();
    // Keyed by identity: the pictures outlive this call, held by `stamps`.
    let mut embedded: HashMap<*const StampPicture, ObjectId> = HashMap::new();
    for stamp in stamps {
        let &page_id = pages
            .get(stamp.page)
            .ok_or(WriteError::PageOutOfBounds(stamp.page))?;
        let key = Arc::as_ptr(&stamp.picture);
        let image_id = match embedded.get(&key) {
            Some(&id) => id,
            None => {
                let id = embed_picture(document, &stamp.picture)?;
                embedded.insert(key, id);
                id
            }
        };
        let annotation = build_annotation(document, page_id, image_id, stamp)?;
        let annotation_id = document.add_object(annotation);
        attach_to_page(document, page_id, annotation_id)?;
    }
    Ok(())
}

/// Adds the image object (and its soft mask) for `picture`.
fn embed_picture(document: &mut Document, picture: &StampPicture) -> Result<ObjectId, WriteError> {
    let pixel_count = picture.width as usize * picture.height as usize;
    if pixel_count == 0 || picture.pixels.len() != pixel_count * 4 {
        return Err(WriteError::Malformed("the stamp's picture is empty".into()));
    }
    let mut rgb = Vec::with_capacity(pixel_count * 3);
    let mut alpha = Vec::with_capacity(pixel_count);
    for pixel in picture.pixels.chunks_exact(4) {
        rgb.extend_from_slice(&pixel[..3]);
        alpha.push(pixel[3]);
    }
    let alpha = alpha.iter().any(|&value| value != u8::MAX).then_some(alpha);
    let (mut image, mask) = image_streams(picture.width, picture.height, rgb, alpha);
    if let Some(mask) = mask {
        let mask_id = document.add_object(mask);
        image.dict.set("SMask", Object::Reference(mask_id));
    }
    Ok(document.add_object(image))
}

fn build_annotation(
    document: &mut Document,
    page_id: ObjectId,
    image_id: ObjectId,
    stamp: &Stamp,
) -> Result<Dictionary, WriteError> {
    let frame = PageFrame::of(document, page_id)?;

    // Drawn upright in the stamp's own frame, turned onto the page by the
    // /Matrix; viewers fit the result onto /Rect.
    let (width, height) = stamp
        .rotation
        .apply_to_size((stamp.rect.width, stamp.rect.height));
    let mut images = Dictionary::new();
    images.set(IMAGE_RESOURCE, Object::Reference(image_id));
    let mut resources = Dictionary::new();
    resources.set("XObject", Object::Dictionary(images));
    let mut form = Dictionary::new();
    form.set("Type", Object::Name(b"XObject".to_vec()));
    form.set("Subtype", Object::Name(b"Form".to_vec()));
    form.set(
        "BBox",
        Object::Array(vec![0.into(), 0.into(), real(width), real(height)]),
    );
    form.set("Matrix", frame.upright_matrix(stamp.rotation));
    form.set("Resources", Object::Dictionary(resources));
    let content = format!("q\n{width:.3} 0 0 {height:.3} 0 0 cm\n/{IMAGE_RESOURCE} Do\nQ\n");
    let appearance_id = document.add_object(Stream::new(form, content.into_bytes()));

    let mut appearance = Dictionary::new();
    appearance.set("N", Object::Reference(appearance_id));
    let mut annotation = Dictionary::new();
    annotation.set("Type", Object::Name(b"Annot".to_vec()));
    annotation.set("Subtype", Object::Name(b"Stamp".to_vec()));
    annotation.set("Rect", Object::Array(frame.bounds(stamp.rect).map(real).to_vec()));
    annotation.set("F", Object::Integer(FLAG_PRINT));
    annotation.set("AP", Object::Dictionary(appearance));
    Ok(annotation)
}

fn real(value: f64) -> Object {
    Object::Real(value as f32)
}
