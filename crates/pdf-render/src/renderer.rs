//! Rasterization of a Poppler page into the engine-agnostic `RenderedPage`.

use pdf_core::{PdfError, RenderedPage, Rotation};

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
    let render_error = |reason: String| PdfError::Render { index, reason };

    let (width_pt, height_pt) = rotation.apply_to_size(page.size());
    let width = (width_pt * scale).ceil() as i32;
    let height = (height_pt * scale).ceil() as i32;
    if width <= 0 || height <= 0 {
        return Err(render_error(format!(
            "invalid page size {width_pt}x{height_pt}pt at scale {scale}"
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
        // Clockwise view rotation: rotate the device space around the origin,
        // then shift the page back into the surface (whose size is already
        // the rotated one — see `apply_to_size` above).
        match rotation {
            Rotation::R0 => {}
            Rotation::R90 => {
                context.translate(f64::from(width), 0.0);
                context.rotate(std::f64::consts::FRAC_PI_2);
            }
            Rotation::R180 => {
                context.translate(f64::from(width), f64::from(height));
                context.rotate(std::f64::consts::PI);
            }
            Rotation::R270 => {
                context.translate(0.0, f64::from(height));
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
