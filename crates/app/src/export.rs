//! Exporting a rendered page as a PNG or JPEG file.
//!
//! Pure app logic (render buffer → encoded file): no UI and no PDF
//! structures here. Follows the project's write discipline — encode into a
//! sibling temp file, then atomically rename onto the target.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::{ExtendedColorType, ImageEncoder};
use pdf_core::RenderedPage;

use crate::error::AppError;

/// Export resolution. 300 dpi is the print standard: text stays sharp
/// when zoomed or re-printed.
pub const EXPORT_DPI: f64 = 300.0;

/// JPEG quality (0-100). 95 keeps compression artifacts invisible around
/// text; JPEG is offered for photos/scans, PNG is the default otherwise.
const JPEG_QUALITY: u8 = 95;

/// The render scale corresponding to [`EXPORT_DPI`].
pub fn export_scale() -> f64 {
    EXPORT_DPI / 72.0
}

/// Image formats a page can be exported to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Png,
    Jpeg,
}

impl ExportFormat {
    /// Format implied by `path`'s extension (case-insensitive); `None` for
    /// missing or unrecognized extensions.
    pub fn from_path(path: &Path) -> Option<Self> {
        let extension = path.extension()?.to_str()?.to_ascii_lowercase();
        match extension.as_str() {
            "png" => Some(Self::Png),
            "jpg" | "jpeg" => Some(Self::Jpeg),
            _ => None,
        }
    }
}

/// Final target path and format for a user-picked path: recognized
/// extensions decide the format; anything else defaults to PNG, appending
/// the extension (save dialogs don't enforce one on every platform).
pub fn resolve_target(picked: &Path) -> (PathBuf, ExportFormat) {
    match ExportFormat::from_path(picked) {
        Some(format) => (picked.to_path_buf(), format),
        None => {
            let mut name = picked.as_os_str().to_owned();
            name.push(".png");
            (PathBuf::from(name), ExportFormat::Png)
        }
    }
}

/// Encodes `page` to `target` as `format`. Writes a sibling temp file
/// first and renames it onto `target`, so a failed export never leaves a
/// partial image behind.
pub fn export_page(
    page: RenderedPage,
    target: &Path,
    format: ExportFormat,
) -> Result<(), AppError> {
    let export_error = |reason: String| AppError::Export {
        path: target.to_path_buf(),
        reason,
    };

    if page.pixels.len() != page.width as usize * page.height as usize * 4 {
        return Err(export_error("render buffer size mismatch".to_owned()));
    }

    let temp = temp_path(target);
    let result = encode_to(page, &temp, format)
        .and_then(|()| std::fs::rename(&temp, target).map_err(|error| error.to_string()));
    if let Err(reason) = result {
        let _ = std::fs::remove_file(&temp);
        return Err(export_error(reason));
    }
    Ok(())
}

/// Encodes `page` into the file at `path` (errors as plain strings — the
/// caller wraps them with the target path for the user), from its own pixels:
/// a second copy of a big page could be too much.
fn encode_to(mut page: RenderedPage, path: &Path, format: ExportFormat) -> Result<(), String> {
    let file = File::create(path).map_err(|error| error.to_string())?;
    let mut writer = BufWriter::new(file);
    match format {
        ExportFormat::Png => PngEncoder::new(&mut writer)
            .write_image(&page.pixels, page.width, page.height, ExtendedColorType::Rgba8)
            .map_err(|error| error.to_string())?,
        ExportFormat::Jpeg => {
            // JPEG has no transparency: what shows through is the paper.
            let pixels = page.pixels.len() / 4;
            for pixel in 0..pixels {
                let alpha = u32::from(page.pixels[pixel * 4 + 3]);
                for channel in 0..3 {
                    let value = u32::from(page.pixels[pixel * 4 + channel]);
                    page.pixels[pixel * 3 + channel] = ((value * alpha + 255 * (255 - alpha) + 127) / 255) as u8;
                }
            }
            page.pixels.truncate(pixels * 3);
            JpegEncoder::new_with_quality(&mut writer, JPEG_QUALITY)
                .write_image(&page.pixels, page.width, page.height, ExtendedColorType::Rgb8)
                .map_err(|error| error.to_string())?;
        }
    }
    writer.flush().map_err(|error| error.to_string())
}

/// A sibling path in `target`'s directory, so the final rename stays on
/// one filesystem (same pattern as the PDF write path).
fn temp_path(target: &Path) -> PathBuf {
    let mut name = target.file_name().unwrap_or_default().to_owned();
    name.push(".openpdfreader.tmp");
    target.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pdf_core::Rotation;

    use crate::app::Document;

    fn corpus_minimal() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/minimal.pdf")
    }

    fn temp_target(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("openpdfreader-export-test-{name}"))
    }

    #[test]
    fn format_follows_the_extension_case_insensitively() {
        assert_eq!(ExportFormat::from_path(Path::new("a.png")), Some(ExportFormat::Png));
        assert_eq!(ExportFormat::from_path(Path::new("a.PNG")), Some(ExportFormat::Png));
        assert_eq!(ExportFormat::from_path(Path::new("a.jpg")), Some(ExportFormat::Jpeg));
        assert_eq!(ExportFormat::from_path(Path::new("a.JPEG")), Some(ExportFormat::Jpeg));
        assert_eq!(ExportFormat::from_path(Path::new("a.tiff")), None);
        assert_eq!(ExportFormat::from_path(Path::new("plain")), None);
    }

    #[test]
    fn unrecognized_targets_default_to_png_with_appended_extension() {
        let (path, format) = resolve_target(Path::new("/tmp/page one"));
        assert_eq!(path, Path::new("/tmp/page one.png"));
        assert_eq!(format, ExportFormat::Png);

        let (path, format) = resolve_target(Path::new("/tmp/photo.jpg"));
        assert_eq!(path, Path::new("/tmp/photo.jpg"));
        assert_eq!(format, ExportFormat::Jpeg);
    }

    #[test]
    fn png_export_round_trips_through_the_image_crate() {
        let target = temp_target("roundtrip.png");
        let _ = std::fs::remove_file(&target);

        // minimal.pdf: 200x100pt, black left half — pinned pixel content.
        let document = Document::open(&corpus_minimal()).unwrap();
        let page = document.render_page(0, export_scale(), Rotation::R0).unwrap();
        let expected = (page.width, page.height);
        assert_eq!(expected.0, (200.0 * export_scale()).ceil() as u32);

        export_page(page, &target, ExportFormat::Png).unwrap();
        let decoded = image::open(&target).unwrap().to_rgba8();
        assert_eq!(decoded.dimensions(), expected);
        assert_eq!(decoded.get_pixel(10, 50).0, [0, 0, 0, 255]);
        assert_eq!(
            decoded.get_pixel(expected.0 - 10, 50).0,
            [255, 255, 255, 255]
        );

        std::fs::remove_file(target).unwrap();
    }

    #[test]
    fn jpeg_export_is_close_enough_and_rotation_carries_through() {
        let target = temp_target("rotated.jpg");
        let _ = std::fs::remove_file(&target);

        // Rotated sideways the 200x100 page exports as (tall) 209x417.
        let document = Document::open(&corpus_minimal()).unwrap();
        let page = document.render_page(0, export_scale(), Rotation::R90).unwrap();
        let expected = (page.width, page.height);
        assert!(expected.1 > expected.0, "sideways export is taller than wide");

        export_page(page, &target, ExportFormat::Jpeg).unwrap();
        let decoded = image::open(&target).unwrap().to_rgb8();
        assert_eq!(decoded.dimensions(), expected);
        // Lossy: the black (top, after R90) half stays near-black.
        assert!(decoded.get_pixel(50, 50).0.iter().all(|&c| c < 30));
        assert!(decoded.get_pixel(50, expected.1 - 50).0.iter().all(|&c| c > 225));

        std::fs::remove_file(target).unwrap();
    }

    #[test]
    fn failed_export_leaves_no_temp_file_behind() {
        let missing_dir = temp_target("no-such-dir");
        let target = missing_dir.join("page.png");

        let document = Document::open(&corpus_minimal()).unwrap();
        let page = document.render_page(0, 1.0, Rotation::R0).unwrap();
        assert!(matches!(
            export_page(page, &target, ExportFormat::Png),
            Err(AppError::Export { .. })
        ));
        assert!(!missing_dir.exists());
    }

    #[test]
    fn a_picture_picked_on_a_page_is_saved_at_its_own_size() {
        // "Save image…" end to end, minus the dialog: list, extract, encode.
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/images.pdf");
        let listed = pdf_write::list_images(&source, None).unwrap();
        let photo = listed.iter().find(|image| image.width == 2).unwrap();
        let document = Document::open(&source).unwrap();

        for (name, format) in [("picture.png", ExportFormat::Png), ("picture.jpg", ExportFormat::Jpeg)] {
            let target = temp_target(name);
            let _ = std::fs::remove_file(&target);
            let picture = document.extract_image(photo.page, photo.rect).unwrap();
            export_page(picture, &target, format).unwrap();
            // The stored 2x2 pixels — not the 160x40 points it is drawn at.
            let saved = image::open(&target).unwrap();
            assert_eq!((saved.width(), saved.height()), (2, 2), "{name}");
            std::fs::remove_file(target).unwrap();
        }

        // Where no picture is drawn there is nothing to save.
        let empty = pdf_core::PageRect { x: 90.0, y: 90.0, width: 20.0, height: 20.0 };
        assert!(document.extract_image(0, empty).is_err());
    }
}
