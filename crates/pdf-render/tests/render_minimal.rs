//! Renders the minimal corpus PDF and checks dimensions and pixel content.
//! Headless: cairo image surfaces need no display server.

use pdf_core::{PdfDocument, Rotation, SearchOptions};
use pdf_render::PopplerDocument;
use std::path::Path;

fn corpus(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus")
        .join(name)
}

/// Returns the RGBA channels of pixel (x, y).
fn pixel(page: &pdf_core::RenderedPage, x: u32, y: u32) -> [u8; 4] {
    let offset = ((y * page.width + x) * 4) as usize;
    [
        page.pixels[offset],
        page.pixels[offset + 1],
        page.pixels[offset + 2],
        page.pixels[offset + 3],
    ]
}

#[test]
fn renders_minimal_pdf_at_scale_1() {
    let document = PopplerDocument::open(&corpus("minimal.pdf")).unwrap();
    assert_eq!(document.page_count(), 1);

    // 200x100pt page: left half is a black rectangle, right half is empty.
    let page = document.render_page(0, 1.0, Rotation::R0).unwrap();
    assert_eq!((page.width, page.height), (200, 100));
    assert_eq!(page.pixels.len(), 200 * 100 * 4);
    assert_eq!(pixel(&page, 10, 50), [0, 0, 0, 255], "left half is black");
    assert_eq!(
        pixel(&page, 190, 50),
        [255, 255, 255, 255],
        "right half is white (painted background), fully opaque"
    );
}

/// minimal.pdf is 200x100 with a black left half — asymmetric enough to
/// tell every quarter turn apart by sampling far from the edges.
#[test]
fn rotation_turns_the_page_clockwise() {
    let document = PopplerDocument::open(&corpus("minimal.pdf")).unwrap();

    // Sideways: axes swap; the black (left) half ends up on top (R90,
    // clockwise: the page's left edge becomes the view's top edge).
    let page = document.render_page(0, 1.0, Rotation::R90).unwrap();
    assert_eq!((page.width, page.height), (100, 200));
    assert_eq!(pixel(&page, 50, 50), [0, 0, 0, 255], "top half is black");
    assert_eq!(pixel(&page, 50, 150), [255, 255, 255, 255]);

    // Half turn: same size, black half now on the right.
    let page = document.render_page(0, 1.0, Rotation::R180).unwrap();
    assert_eq!((page.width, page.height), (200, 100));
    assert_eq!(pixel(&page, 10, 50), [255, 255, 255, 255]);
    assert_eq!(pixel(&page, 190, 50), [0, 0, 0, 255], "right half is black");

    // Counter-clockwise: black half on the bottom.
    let page = document.render_page(0, 1.0, Rotation::R270).unwrap();
    assert_eq!((page.width, page.height), (100, 200));
    assert_eq!(pixel(&page, 50, 50), [255, 255, 255, 255]);
    assert_eq!(pixel(&page, 50, 150), [0, 0, 0, 255], "bottom half is black");
}

#[test]
fn scale_multiplies_pixel_dimensions() {
    let document = PopplerDocument::open(&corpus("minimal.pdf")).unwrap();
    let page = document.render_page(0, 2.0, Rotation::R0).unwrap();
    assert_eq!((page.width, page.height), (400, 200));
}

#[test]
fn renders_each_page_of_a_multi_page_document() {
    let document = PopplerDocument::open(&corpus("three-pages.pdf")).unwrap();
    assert_eq!(document.page_count(), 3);

    // The corpus pages have distinct MediaBoxes, so size identifies the page.
    let sizes: Vec<_> = (0..3)
        .map(|index| {
            let page = document.render_page(index, 1.0, Rotation::R0).unwrap();
            (page.width, page.height)
        })
        .collect();
    assert_eq!(sizes, [(200, 100), (300, 150), (400, 200)]);
}

#[test]
fn page_size_reports_unscaled_points() {
    let document = PopplerDocument::open(&corpus("three-pages.pdf")).unwrap();
    assert_eq!(document.page_size(1).unwrap(), (300.0, 150.0));
    assert!(matches!(
        document.page_size(3),
        Err(pdf_core::PdfError::PageOutOfBounds(3))
    ));
}

#[test]
fn out_of_bounds_page_is_an_error() {
    let document = PopplerDocument::open(&corpus("minimal.pdf")).unwrap();
    assert!(matches!(
        document.render_page(1, 1.0, Rotation::R0),
        Err(pdf_core::PdfError::PageOutOfBounds(1))
    ));
}

#[test]
fn find_text_is_case_insensitive_with_top_left_rects() {
    let document = PopplerDocument::open(&corpus("text.pdf")).unwrap();

    // Page 1 has "Hello world" and "hello again" → two case-insensitive hits.
    let hits = document.find_text(0, "hello").unwrap();
    assert_eq!(hits.len(), 2);
    for hit in &hits {
        // Sane geometry: inside the 200x100pt page, top-left origin.
        assert!(hit.x >= 10.0 && hit.x + hit.width <= 200.0, "{hit:?}");
        assert!(hit.y >= 0.0 && hit.y + hit.height <= 100.0, "{hit:?}");
        assert!(hit.width > 10.0 && hit.height > 5.0, "{hit:?}");
    }
    // First line is drawn near the top (baseline 60pt from the bottom of a
    // 100pt page → top-origin y well above the second line's).
    assert!(hits[0].y < hits[1].y, "{hits:?}");

    // "world" appears once per page; page 2 exists, page 1 too.
    assert_eq!(document.find_text(0, "world").unwrap().len(), 1);
    assert_eq!(document.find_text(1, "world").unwrap().len(), 1);

    // No match → empty, not an error.
    assert!(document.find_text(1, "hello").unwrap().is_empty());
}

#[test]
fn search_options_narrow_and_widen_the_matches() {
    // Lines: "Página pagina" / "paginado PAGINA".
    let document = PopplerDocument::open(&corpus("accents.pdf")).unwrap();
    let count = |query: &str, match_case, whole_words, ignore_accents| {
        let options = SearchOptions {
            match_case,
            whole_words,
            ignore_accents,
        };
        document.find_text_with(0, query, options).unwrap().len()
    };

    assert_eq!(count("pagina", false, false, false), 3, "default");
    assert_eq!(document.find_text(0, "pagina").unwrap().len(), 3);
    assert_eq!(count("pagina", true, false, false), 2, "match case");
    assert_eq!(count("pagina", false, true, false), 2, "whole words");
    assert_eq!(count("pagina", true, true, false), 1, "case + words");
    assert_eq!(count("pagina", false, false, true), 4, "ignore accents");
    // An accented query finds the unaccented words too, and only then.
    assert_eq!(count("página", false, false, true), 4);
    assert_eq!(count("página", false, false, false), 1);
    assert_eq!(count("Página", true, true, true), 1, "all three");
}

#[test]
fn select_text_returns_text_and_rects_in_top_left_coords() {
    let document = PopplerDocument::open(&corpus("text.pdf")).unwrap();

    // Whole page: both lines, in reading order.
    let (text, rects) = document.select_text(0, (0.0, 0.0), (200.0, 100.0)).unwrap();
    assert!(text.contains("Hello world"), "{text:?}");
    assert!(text.contains("hello again"), "{text:?}");
    assert!(!rects.is_empty());
    for rect in &rects {
        assert!(rect.x >= 0.0 && rect.x + rect.width <= 200.0, "{rect:?}");
        assert!(rect.y >= 0.0 && rect.y + rect.height <= 100.0, "{rect:?}");
    }

    // Top band only (top-left origin): first line is near the top, so this
    // must catch "Hello world" and not the lower "hello again". This pins
    // the coordinate convention of poppler's selection API.
    let (text, _) = document.select_text(0, (0.0, 20.0), (200.0, 45.0)).unwrap();
    assert!(text.contains("Hello world"), "{text:?}");
    assert!(!text.contains("again"), "{text:?}");

    // Empty area → empty selection, not an error.
    let (text, rects) = document.select_text(0, (150.0, 80.0), (199.0, 99.0)).unwrap();
    assert!(text.is_empty(), "{text:?}");
    assert!(rects.is_empty());
}

#[test]
fn outline_is_flat_pre_order_with_depths_and_resolved_pages() {
    let document = PopplerDocument::open(&corpus("outline.pdf")).unwrap();
    let entries = document.outline();

    // "Section 2.1" targets page 3 via a *named* destination — its Some(2)
    // proves resolution through the catalog's /Dests dictionary works.
    let expected: Vec<(&str, Option<usize>, usize)> = vec![
        ("Chapter 1", Some(0), 0),
        ("Chapter 2", Some(1), 0),
        ("Section 2.1", Some(2), 1),
    ];
    let actual: Vec<(&str, Option<usize>, usize)> = entries
        .iter()
        .map(|entry| (entry.title.as_str(), entry.page, entry.depth))
        .collect();
    assert_eq!(actual, expected);
}

#[test]
fn document_without_outline_yields_empty_list() {
    let document = PopplerDocument::open(&corpus("minimal.pdf")).unwrap();
    assert!(document.outline().is_empty());
}

#[test]
fn image_only_detection_wants_an_image_and_no_text() {
    // scan.pdf: p1 = raster image, no text (a scan); p2 = text; p3 = blank.
    let document = PopplerDocument::open(&corpus("scan.pdf")).unwrap();
    assert!(document.is_image_only(0).unwrap());
    assert!(!document.is_image_only(1).unwrap(), "text layer present");
    assert!(!document.is_image_only(2).unwrap(), "blank page: no scan to read");
    assert!(document.is_image_only(3).is_err(), "out of bounds");

    // Vector-only content (minimal.pdf's rectangle) is not a scan either.
    let vector = PopplerDocument::open(&corpus("minimal.pdf")).unwrap();
    assert!(!vector.is_image_only(0).unwrap());
}

#[test]
fn opening_a_non_pdf_is_an_error() {
    let path = std::env::temp_dir().join("openpdfreader-render-test-not-a.pdf");
    std::fs::write(&path, b"not a pdf").unwrap();
    assert!(matches!(
        PopplerDocument::open(&path),
        Err(pdf_core::PdfError::Open(_))
    ));
    std::fs::remove_file(path).unwrap();
}
