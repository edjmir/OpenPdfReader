//! Rasterization of a Poppler page into the engine-agnostic `RenderedPage`,
//! or into a buffer of the caller.

use std::cell::Cell;
use std::rc::Rc;

use pdf_core::{PageRect, PdfError, RenderedPage, Rotation};

use crate::memory;

/// Bytes per pixel that must be free for a picture handed to the caller: its
/// own four, and what reading its text takes on top (measured on an A0 page;
/// encoding it takes less).
const WORKING_BYTES_PER_PIXEL: u64 = 21;

/// Renders `page` at `scale` (1.0 = one pixel per PDF point) rotated by
/// `rotation` onto a white background and converts cairo's native-endian
/// ARGB32 into tightly packed RGBA8. The surface takes the rotated size;
/// rotation costs nothing extra — it is just a device transform.
pub fn rasterize(
    page: &poppler::Page,
    index: usize,
    scale: f64,
    rotation: Rotation,
) -> Result<RenderedPage, PdfError> {
    let (width_pt, height_pt) = rotation.apply_to_size(page.size());
    rasterize_region(
        page,
        index,
        PageRect {
            x: 0.0,
            y: 0.0,
            width: width_pt,
            height: height_pt,
        },
        scale,
        rotation,
    )
}

/// Like [`rasterize`], but only for `region`: a rectangle of the page as
/// displayed under `rotation` (points, top-left origin), clamped to the
/// page. The surface is the size of the region, not of the page, so a small
/// preview of a big page costs a small surface (and cairo skips what falls
/// outside it).
pub fn rasterize_region(
    page: &poppler::Page,
    index: usize,
    region: PageRect,
    scale: f64,
    rotation: Rotation,
) -> Result<RenderedPage, PdfError> {
    let allocate = |width: u32, height: u32| {
        let pixels = u64::from(width) * u64::from(height);
        let bytes = usize::try_from(pixels * 4).ok()?;
        let mut buffer = Vec::new();
        if !memory::has_room_for(pixels * WORKING_BYTES_PER_PIXEL) || buffer.try_reserve_exact(bytes).is_err() {
            return None;
        }
        buffer.resize(bytes, 0);
        Some(buffer)
    };
    let (width, height, pixels) = rasterize_into(page, index, region, scale, rotation, allocate)?;
    Ok(RenderedPage { width, height, pixels })
}

/// A buffer on loan to cairo, which owns what it draws on: it goes to `home`
/// when cairo lets go of it.
struct Lent<B> {
    buffer: Option<B>,
    home: Rc<Cell<Option<B>>>,
}

impl<B: AsMut<[u8]>> AsMut<[u8]> for Lent<B> {
    fn as_mut(&mut self) -> &mut [u8] {
        self.buffer.as_mut().map_or(&mut [], AsMut::as_mut)
    }
}

impl<B> Drop for Lent<B> {
    fn drop(&mut self) {
        self.home.set(self.buffer.take());
    }
}

/// Like [`rasterize_region`], into the buffer that `allocate` makes for that
/// many pixels across and down (four bytes each). The page is drawn in that
/// very memory: a picture of hundreds of megabytes exists once. `None` means
/// that there is no memory for it.
pub fn rasterize_into<B: AsMut<[u8]> + 'static>(
    page: &poppler::Page,
    index: usize,
    region: PageRect,
    scale: f64,
    rotation: Rotation,
    allocate: impl FnOnce(u32, u32) -> Option<B>,
) -> Result<(u32, u32, B), PdfError> {
    let render_error = |reason: String| PdfError::Render { index, reason };

    let (width_pt, height_pt) = rotation.apply_to_size(page.size());
    // The whole rotated page in device pixels: the rotation below is done
    // against *this* size, whatever part of it is then kept.
    let full_width = (width_pt * scale).ceil() as i32;
    let full_height = (height_pt * scale).ceil() as i32;

    let left = region.x.clamp(0.0, width_pt);
    let top = region.y.clamp(0.0, height_pt);
    let right = (region.x + region.width).clamp(0.0, width_pt);
    let bottom = (region.y + region.height).clamp(0.0, height_pt);
    let width = ((right - left) * scale).ceil() as i32;
    let height = ((bottom - top) * scale).ceil() as i32;
    if width <= 0 || height <= 0 || full_width <= 0 || full_height <= 0 {
        return Err(render_error(format!(
            "invalid render area {width_pt}x{height_pt}pt (region {region:?}) at scale {scale}"
        )));
    }

    let stride = width
        .checked_mul(4)
        .filter(|stride| stride.checked_mul(height).is_some())
        .ok_or_else(|| render_error(format!("{width}x{height} pixels are too many")))?;
    let mut buffer = allocate(width as u32, height as u32).ok_or_else(|| PdfError::OutOfMemory {
        megabytes: width as u64 * height as u64 * WORKING_BYTES_PER_PIXEL / 1_000_000,
    })?;
    if buffer.as_mut().len() != stride as usize * height as usize {
        return Err(render_error("the buffer has another size".to_owned()));
    }
    let home = Rc::new(Cell::new(None));
    let lent = Lent { buffer: Some(buffer), home: home.clone() };
    let surface =
        cairo::ImageSurface::create_for_data(lent, cairo::Format::ARgb32, width, height, stride)
            .map_err(|error| render_error(error.to_string()))?;

    {
        let context = cairo::Context::new(&surface)
            .map_err(|error| render_error(error.to_string()))?;
        // Opaque white background: PDF pages are transparent by default, and
        // painting it first also makes every output pixel fully opaque (so no
        // alpha unpremultiplication is needed below).
        context.set_source_rgb(1.0, 1.0, 1.0);
        context.paint().map_err(|error| render_error(error.to_string()))?;
        // Slide the wanted region onto the surface's origin.
        context.translate(-left * scale, -top * scale);
        // Clockwise view rotation: rotate the device space around the origin,
        // then shift the page back into the surface (whose size is already
        // the rotated one — see `apply_to_size` above).
        match rotation {
            Rotation::R0 => {}
            Rotation::R90 => {
                context.translate(f64::from(full_width), 0.0);
                context.rotate(std::f64::consts::FRAC_PI_2);
            }
            Rotation::R180 => {
                context.translate(f64::from(full_width), f64::from(full_height));
                context.rotate(std::f64::consts::PI);
            }
            Rotation::R270 => {
                context.translate(0.0, f64::from(full_height));
                context.rotate(-std::f64::consts::FRAC_PI_2);
            }
        }
        context.scale(scale, scale);
        page.render(&context);
    }

    surface.flush();
    drop(surface); // the last one to hold the buffer
    let mut buffer = home
        .take()
        .ok_or_else(|| render_error("the picture is still in use".to_owned()))?;

    // ARGB32 is one native-endian u32 per pixel (0xAARRGGBB); make it RGBA8
    // in place. Alpha is always 255, see above.
    for pixel in buffer.as_mut().chunks_exact_mut(4) {
        let argb = u32::from_ne_bytes([pixel[0], pixel[1], pixel[2], pixel[3]]);
        pixel.copy_from_slice(&argb.rotate_left(8).to_be_bytes());
    }

    Ok((width as u32, height as u32, buffer))
}

/// A PDF with the pages of `document` as pictures.
pub fn as_pictures(document: &poppler::Document, dpi: f64) -> Result<Vec<u8>, PdfError> {
    let failed = |error: cairo::Error| PdfError::Open(error.to_string());
    let surface = cairo::PdfSurface::for_stream(1.0, 1.0, Vec::new()).map_err(failed)?;
    let context = cairo::Context::new(&surface).map_err(failed)?;
    for number in 0..document.n_pages() {
        let index = usize::try_from(number).unwrap_or_default();
        let page = document.page(number).ok_or(PdfError::PageOutOfBounds(index))?;
        let render_error = |error: cairo::Error| PdfError::Render { index, reason: error.to_string() };
        let (width, height) = page.size();
        let scale = dpi / 72.0;
        let size = |points: f64| (points * scale).ceil().max(1.0) as i32;
        let picture = cairo::ImageSurface::create(cairo::Format::Rgb24, size(width), size(height)).map_err(render_error)?;
        {
            let context = cairo::Context::new(&picture).map_err(render_error)?;
            context.set_source_rgb(1.0, 1.0, 1.0);
            context.paint().map_err(render_error)?;
            context.scale(scale, scale);
            page.render_for_printing(&context);
        }
        surface.set_size(width, height).map_err(render_error)?;
        context.save().map_err(render_error)?;
        context.scale(1.0 / scale, 1.0 / scale);
        context.set_source_surface(&picture, 0.0, 0.0).map_err(render_error)?;
        context.paint().map_err(render_error)?;
        context.restore().map_err(render_error)?;
        context.show_page().map_err(render_error)?;
    }
    drop(context);
    let stream = surface.finish_output_stream().map_err(|error| PdfError::Open(error.to_string()))?;
    stream
        .downcast::<Vec<u8>>()
        .map(|bytes| *bytes)
        .map_err(|_| PdfError::Open("the pictures were lost".to_owned()))
}
