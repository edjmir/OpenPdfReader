//! Pulling an embedded picture out of a page at its stored resolution.
//!
//! Poppler decodes whatever the PDF stores — JPEG, JPEG 2000, CCITT, Flate,
//! any colour space — and hands back a cairo surface, which spares the
//! write engine from growing a decoder for each. The picture is found by
//! where it is drawn: the editor lists images through the write engine, and
//! the two engines share no object identity.
//!
//! poppler-rs 0.26 does not bind `PopplerImageMapping`'s fields, so they
//! are read through the raw ffi struct — the same situation and pattern as
//! `signatures.rs` and `annotations.rs`.

#![deny(unsafe_op_in_unsafe_fn)]

use glib::translate::ToGlibPtr;
use pdf_core::{PageRect, PdfError, RenderedPage};
use poppler::ffi;

/// How far apart (points) the two engines may place the same picture's
/// corner, and by how much (fraction) its sides may differ.
const CORNER_TOLERANCE: f64 = 2.0;
const SIDE_TOLERANCE: f64 = 0.05;

/// `(image id, area)` of every image on `page`, the area in page points
/// with a top-left origin.
fn page_images(page: &poppler::Page) -> Vec<(i32, PageRect)> {
    let mut images = Vec::new();
    for mapping in page.image_mapping() {
        // SAFETY: `mapping` is a live PopplerImageMapping owned by the
        // returned Vec; only plain-data fields are copied out of it.
        let (id, x1, y1, x2, y2) = unsafe {
            let raw = ToGlibPtr::<*const ffi::PopplerImageMapping>::to_glib_none(&mapping).0;
            if raw.is_null() {
                continue;
            }
            let area = (*raw).area;
            ((*raw).image_id, area.x1, area.y1, area.x2, area.y2)
        };
        images.push((
            id,
            PageRect {
                x: x1.min(x2),
                y: y1.min(y2),
                width: (x1 - x2).abs(),
                height: (y1 - y2).abs(),
            },
        ));
    }
    images
}

/// How well `area` (as Poppler reports it) matches `rect` (as the editor
/// listed it): the distance between their top-left corners, or `None` when
/// they are not the same picture.
///
/// Poppler reports a non-square picture's area with its **width and height
/// exchanged** (verified against the corpus: a 160x40 frame comes back as
/// 40x160 at the right corner), so the sides are compared both ways round
/// and the corner is what decides.
fn mismatch(area: PageRect, rect: PageRect) -> Option<f64> {
    let close = |a: f64, b: f64| (a - b).abs() <= SIDE_TOLERANCE * a.abs().max(b.abs()).max(1.0);
    let same_sides = (close(area.width, rect.width) && close(area.height, rect.height))
        || (close(area.width, rect.height) && close(area.height, rect.width));
    let distance = (area.x - rect.x).abs().max((area.y - rect.y).abs());
    (same_sides && distance <= CORNER_TOLERANCE).then_some(distance)
}

/// Decodes the picture drawn at `rect` on `page` (page `index`, for error
/// messages) into tight RGBA8 at its stored pixel size.
pub fn extract(page: &poppler::Page, index: usize, rect: PageRect) -> Result<RenderedPage, PdfError> {
    let failure = |reason: &str| PdfError::Render {
        index,
        reason: reason.to_owned(),
    };

    let (id, _) = page_images(page)
        .into_iter()
        .filter_map(|(id, area)| Some((id, mismatch(area, rect)?)))
        .min_by(|(_, a), (_, b)| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
        .ok_or_else(|| failure("no picture is drawn there"))?;

    let surface = page
        .image(id)
        .ok_or_else(|| failure("the picture could not be decoded"))?;
    let mut surface = cairo::ImageSurface::try_from(surface)
        .map_err(|_| failure("the picture is not a raster image"))?;
    surface.flush();
    let format = surface.format();
    let (width, height) = (surface.width(), surface.height());
    if width <= 0 || height <= 0 {
        return Err(failure("the picture is empty"));
    }
    let stride = surface.stride() as usize;
    let data = surface
        .data()
        .map_err(|error| failure(&error.to_string()))?;

    let (width_px, height_px) = (width as usize, height as usize);
    let mut pixels = Vec::with_capacity(width_px * height_px * 4);
    for row in data.chunks_exact(stride).take(height_px) {
        match format {
            // One native-endian u32 per pixel, 0xAARRGGBB with the colour
            // premultiplied by alpha (ARgb32) or the top byte unused (Rgb24).
            cairo::Format::ARgb32 | cairo::Format::Rgb24 => {
                for pixel in row.chunks_exact(4).take(width_px) {
                    let argb = u32::from_ne_bytes([pixel[0], pixel[1], pixel[2], pixel[3]]);
                    let alpha = if format == cairo::Format::Rgb24 {
                        255
                    } else {
                        (argb >> 24) as u8
                    };
                    for shift in [16, 8, 0] {
                        let channel = (argb >> shift) as u8;
                        pixels.push(match alpha {
                            0 => 0,
                            255 => channel,
                            // Undo the premultiplication.
                            _ => ((u32::from(channel) * 255 + u32::from(alpha) / 2)
                                / u32::from(alpha))
                            .min(255) as u8,
                        });
                    }
                    pixels.push(alpha);
                }
            }
            // One byte of coverage per pixel (a stencil / gray mask): shown
            // as gray.
            cairo::Format::A8 => {
                for &value in row.iter().take(width_px) {
                    pixels.extend_from_slice(&[value, value, value, 255]);
                }
            }
            _ => return Err(failure("the picture uses a pixel format that cannot be saved yet")),
        }
    }

    Ok(RenderedPage {
        width: width as u32,
        height: height as u32,
        pixels,
    })
}
