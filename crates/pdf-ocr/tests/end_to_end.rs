//! The full OCR story against the real engine, end to end: a *true* scan
//! (a rasterized text page embedded as an image, no text layer) goes
//! through recognition and the invisible text layer, and the saved copy
//! must be searchable and — crucially — *selectable right where the
//! words are visible on the scan*. Needs system tesseract + eng.

use std::path::{Path, PathBuf};

use pdf_core::{PageText, PdfDocument, RenderedPage, Rotation};
use pdf_render::PopplerDocument;
use pdf_write::{save_with_edits, Edits};

fn corpus(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus")
        .join(name)
}

fn temp_target(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("openpdfreader-ocr-e2e-{name}.pdf"))
}

/// Writes a minimal single-page PDF whose only content is `image` drawn
/// across the whole page — what a scanner produces. Hand-rolled bytes:
/// the test must not depend on the code under test to build its fixture.
fn write_scan_pdf(path: &Path, image: &RenderedPage, page_width: f64, page_height: f64) {
    // Pages render opaque over white, so dropping alpha is lossless.
    let rgb: Vec<u8> = image
        .pixels
        .chunks_exact(4)
        .flat_map(|pixel| [pixel[0], pixel[1], pixel[2]])
        .collect();
    let content = format!("q {page_width} 0 0 {page_height} 0 0 cm /Im0 Do Q");
    let objects: Vec<Vec<u8>> = vec![
        b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n".to_vec(),
        b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n".to_vec(),
        format!(
            "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {page_width} {page_height}] \
             /Resources << /XObject << /Im0 5 0 R >> >> /Contents 4 0 R >>\nendobj\n"
        )
        .into_bytes(),
        format!(
            "4 0 obj\n<< /Length {} >>\nstream\n{content}\nendstream\nendobj\n",
            content.len()
        )
        .into_bytes(),
        {
            let mut object = format!(
                "5 0 obj\n<< /Type /XObject /Subtype /Image /Width {} /Height {} \
                 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Length {} >>\nstream\n",
                image.width,
                image.height,
                rgb.len()
            )
            .into_bytes();
            object.extend_from_slice(&rgb);
            object.extend_from_slice(b"\nendstream\nendobj\n");
            object
        },
    ];

    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for object in &objects {
        offsets.push(pdf.len());
        pdf.extend_from_slice(object);
    }
    let xref_at = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in &offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_at}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    std::fs::write(path, pdf).unwrap();
}

#[test]
fn real_scan_becomes_selectable_where_the_words_show() {
    let scale = 300.0 / 72.0;

    // A true scan: text.pdf p0 (200x100, "Hello world…") rasterized at
    // 300 dpi and embedded as the page's only content.
    let source = PopplerDocument::open(&corpus("text.pdf")).unwrap();
    let rendered = source.render_page(0, scale, Rotation::R0).unwrap();
    let scan_path = temp_target("scan");
    write_scan_pdf(&scan_path, &rendered, 200.0, 100.0);

    let scan = PopplerDocument::open(&scan_path).unwrap();
    assert!(scan.is_image_only(0).unwrap(), "the fixture must be a scan");

    // Recognize it exactly like the app does.
    let page = scan.render_page(0, scale, Rotation::R0).unwrap();
    let words = pdf_ocr::recognize(&page, scale, "eng").unwrap();
    let target_rect = words
        .iter()
        .find(|word| word.text.contains("world"))
        .expect("tesseract should read 'world' off the scan")
        .rect;

    let output = temp_target("searchable");
    let _ = std::fs::remove_file(&output);
    save_with_edits(
        &scan_path,
        &output,
        &Edits {
            ocr_text: vec![PageText { page: 0, words }],
            ..Edits::default()
        },
    )
    .unwrap();

    let searchable = PopplerDocument::open(&output).unwrap();
    assert!(!searchable.is_image_only(0).unwrap());

    // Search lands on the word's visible position (±3 pt tolerance).
    let hits = searchable.find_text(0, "world").unwrap();
    assert_eq!(hits.len(), 1);
    assert!((hits[0].x - target_rect.x).abs() < 3.0, "{hits:?} vs {target_rect:?}");

    // Dragging right over the visible word must select it.
    let (text, rects) = searchable
        .select_text(
            0,
            (target_rect.x - 1.0, target_rect.y - 1.0),
            (
                target_rect.x + target_rect.width + 1.0,
                target_rect.y + target_rect.height + 1.0,
            ),
        )
        .unwrap();
    assert!(text.contains("world"), "selected {text:?}");
    assert!(!rects.is_empty());

    std::fs::remove_file(scan_path).unwrap();
    std::fs::remove_file(output).unwrap();
}
