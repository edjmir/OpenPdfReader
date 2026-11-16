//! Round-trip tests for the invisible OCR text layer: lopdf writes it,
//! and Poppler (the other engine) must *find and select* the text while
//! the scanned appearance stays intact. No Tesseract involved — the words
//! are fabricated, which pins the layer writing in isolation.

use std::path::{Path, PathBuf};

use pdf_core::{OcrWord, PageRect, PageText, PdfDocument, Rotation};
use pdf_render::PopplerDocument;
use pdf_write::{save_with_edits, Edits};

fn corpus(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus")
        .join(name)
}

fn temp_target(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("openpdfreader-ocr-layer-test-{name}.pdf"))
}

fn word(text: &str, x: f64, y: f64, width: f64, height: f64) -> OcrWord {
    OcrWord {
        text: text.to_owned(),
        rect: PageRect { x, y, width, height },
    }
}

fn layer_edits(layers: Vec<PageText>) -> Edits {
    Edits {
        ocr_text: layers,
        ..Edits::default()
    }
}

#[test]
fn layer_text_is_searchable_and_the_scan_still_shows() {
    let target = temp_target("basic");
    let _ = std::fs::remove_file(&target);

    // scan.pdf p1: a raster image, no text — the OCR candidate.
    let layer = PageText {
        page: 0,
        words: vec![
            word("Hello", 20.0, 30.0, 50.0, 12.0),
            word("escaneo", 80.0, 30.0, 60.0, 12.0),
        ],
    };
    save_with_edits(&corpus("scan.pdf"), &target, &layer_edits(vec![layer])).unwrap();

    let document = PopplerDocument::open(&target).unwrap();
    // The page stops being an OCR candidate: it has a text layer now.
    assert!(!document.is_image_only(0).unwrap());

    // Search finds the words near their recognized boxes.
    let hits = document.find_text(0, "hello").unwrap();
    assert_eq!(hits.len(), 1);
    let hit = hits[0];
    assert!((hit.x - 20.0).abs() < 3.0, "{hit:?}");
    assert!((hit.y + hit.height - 42.0).abs() < 3.0, "box bottom ≈ 42: {hit:?}");
    assert_eq!(document.find_text(0, "escaneo").unwrap().len(), 1);

    // Selection returns the text (reading order), proving copy works.
    let (text, _) = document.select_text(0, (0.0, 0.0), (200.0, 100.0)).unwrap();
    assert!(text.contains("Hello"), "{text:?}");

    // The text is invisible: the scan's colored image still renders (the
    // top-left quadrant of the 2x2 image is pure red).
    let page = document.render_page(0, 1.0, Rotation::R0).unwrap();
    let offset = ((20 * page.width + 20) * 4) as usize;
    assert_eq!(&page.pixels[offset..offset + 3], &[255, 0, 0]);

    std::fs::remove_file(target).unwrap();
}

#[test]
fn latin1_text_survives_and_unmappable_glyphs_drop_quietly() {
    let target = temp_target("encoding");
    let _ = std::fs::remove_file(&target);

    let layer = PageText {
        page: 0,
        words: vec![
            // Spanish diacritics are Latin-1: they must round-trip.
            word("añejo", 20.0, 20.0, 40.0, 10.0),
            // € is beyond Latin-1 → dropped; the digits stay findable.
            word("€100", 20.0, 50.0, 40.0, 10.0),
            // Literal-string specials must be escaped, not corrupting.
            word("a(b)c", 20.0, 70.0, 40.0, 10.0),
        ],
    };
    save_with_edits(&corpus("scan.pdf"), &target, &layer_edits(vec![layer])).unwrap();

    let document = PopplerDocument::open(&target).unwrap();
    assert_eq!(document.find_text(0, "añejo").unwrap().len(), 1);
    assert_eq!(document.find_text(0, "100").unwrap().len(), 1);
    assert_eq!(document.find_text(0, "a(b)c").unwrap().len(), 1);

    std::fs::remove_file(target).unwrap();
}

#[test]
fn layer_combines_with_reorder_and_travels_with_its_page() {
    let target = temp_target("reordered");
    let _ = std::fs::remove_file(&target);

    // Text layer on source page 0, which the reorder moves to the end.
    let edits = Edits {
        ocr_text: vec![PageText {
            page: 0,
            words: vec![word("viaja", 20.0, 30.0, 50.0, 12.0)],
        }],
        page_order: vec![1, 2, 0],
        ..Edits::default()
    };
    save_with_edits(&corpus("scan.pdf"), &target, &edits).unwrap();

    let document = PopplerDocument::open(&target).unwrap();
    assert!(document.find_text(0, "viaja").unwrap().is_empty());
    assert_eq!(document.find_text(2, "viaja").unwrap().len(), 1);

    std::fs::remove_file(target).unwrap();
}

#[test]
fn out_of_bounds_layer_page_fails_and_leaves_no_target() {
    let target = temp_target("oob");
    let _ = std::fs::remove_file(&target);

    let layer = PageText {
        page: 9,
        words: vec![word("x", 0.0, 0.0, 10.0, 10.0)],
    };
    let result = save_with_edits(&corpus("scan.pdf"), &target, &layer_edits(vec![layer]));
    assert!(matches!(
        result,
        Err(pdf_write::WriteError::PageOutOfBounds(9))
    ));
    assert!(!target.exists());
}
