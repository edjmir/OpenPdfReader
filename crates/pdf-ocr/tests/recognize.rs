//! End-to-end recognition against the real Tesseract engine: render a
//! corpus page with the read path, OCR it, and check the words and their
//! geometry. Needs the system tesseract + eng language pack (present on
//! the dev machine and required by CLAUDE.md's system dependencies).

use std::path::Path;

use pdf_core::PdfDocument;
use pdf_ocr::recognize;
use pdf_render::PopplerDocument;

#[test]
fn recognizes_rendered_corpus_text_with_sane_boxes() {
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/text.pdf");
    let document = PopplerDocument::open(&corpus).unwrap();

    // 300 dpi, the classic OCR resolution; the page is 200x100 points
    // with "Hello world" / "hello again" in Helvetica 12.
    let scale = 300.0 / 72.0;
    let page = document
        .render_page(0, scale, pdf_core::Rotation::R0)
        .unwrap();
    let words = recognize(&page, scale, "eng").unwrap();

    let texts: Vec<&str> = words.iter().map(|word| word.text.as_str()).collect();
    assert!(
        texts.iter().any(|text| text.contains("Hello")),
        "expected 'Hello' in {texts:?}"
    );
    assert!(
        texts.iter().any(|text| text.contains("world")),
        "expected 'world' in {texts:?}"
    );

    // Boxes come back in page points, inside the page, at text-ish sizes.
    for word in &words {
        let rect = word.rect;
        assert!(rect.x >= 0.0 && rect.x + rect.width <= 200.0, "{word:?}");
        assert!(rect.y >= 0.0 && rect.y + rect.height <= 100.0, "{word:?}");
        assert!(rect.height > 4.0 && rect.height < 30.0, "{word:?}");
    }

    // The first line sits above the second (top-left origin).
    let hello = words.iter().find(|word| word.text.contains("Hello")).unwrap();
    let again = words.iter().find(|word| word.text.contains("again")).unwrap();
    assert!(hello.rect.y < again.rect.y);
}

#[test]
fn tessdata_scan_finds_the_pack_recognition_just_used() {
    // The recognition test needs eng installed, so the scan must see it.
    assert!(
        pdf_ocr::available_languages().iter().any(|code| code == "eng"),
        "available_languages() missed the installed eng pack"
    );
}
