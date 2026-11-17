//! Rasterization of a Poppler page into the engine-agnostic `RenderedPage`.

use pdf_core::{PageRect, PdfError, RenderedPage, Rotation};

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

    let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, width, height)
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
    } // drop the context: `surface.data()` requires exclusive access

    surface.flush();
    let stride = surface.stride() as usize;
    let data = surface
        .data()
        .map_err(|error| render_error(error.to_string()))?;

    // ARGB32 is one native-endian u32 per pixel (0xAARRGGBB); rows may be
    // padded to `stride` bytes. Repack into tight row-major RGBA8.
    let (width_px, height_px) = (width as usize, height as usize);
    let mut pixels = Vec::with_capacity(width_px * height_px * 4);
    for row in data.chunks_exact(stride).take(height_px) {
        for pixel in row.chunks_exact(4).take(width_px) {
            let argb = u32::from_ne_bytes([pixel[0], pixel[1], pixel[2], pixel[3]]);
            pixels.push((argb >> 16) as u8); // R
            pixels.push((argb >> 8) as u8); // G
            pixels.push(argb as u8); // B
            pixels.push((argb >> 24) as u8); // A (always 255, see above)
        }
    }

    Ok(RenderedPage {
        width: width as u32,
        height: height as u32,
        pixels,
    })
}
