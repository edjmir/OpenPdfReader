//! Round-trip tests for page reordering: lopdf rewrites the page tree,
//! lopdf re-reads the structure, and Poppler (the other engine) must open
//! the result and report the pages in their new order.

use std::path::{Path, PathBuf};

use lopdf::Document;
use pdf_core::{Markup, PageRect, PdfDocument, Rotation};
use pdf_render::PopplerDocument;
use pdf_write::{save_with_edits, Edits, WriteError};

fn corpus(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus")
        .join(name)
}

fn temp_target(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("openpdfreader-reorder-test-{name}.pdf"))
}

fn reorder(order: Vec<usize>) -> Edits {
    Edits {
        page_order: order,
        ..Edits::default()
    }
}

/// Poppler page sizes of the document at `path`, in page order.
fn poppler_sizes(path: &Path) -> Vec<(f64, f64)> {
    let document = PopplerDocument::open(path).unwrap();
    (0..document.page_count())
        .map(|index| document.page_size(index).unwrap())
        .collect()
}

#[test]
fn pages_come_back_in_the_new_order() {
    let target = temp_target("basic");
    let _ = std::fs::remove_file(&target);

    // three-pages.pdf sizes identify pages: 200x100, 300x150, 400x200.
    save_with_edits(&corpus("three-pages.pdf"), &target, &reorder(vec![2, 0, 1])).unwrap();

    assert_eq!(
        poppler_sizes(&target),
        [(400.0, 200.0), (200.0, 100.0), (300.0, 150.0)]
    );

    std::fs::remove_file(target).unwrap();
}

#[test]
fn flattening_materializes_inherited_attributes() {
    let target = temp_target("inherited");
    let _ = std::fs::remove_file(&target);

    // inherited.pdf (nested tree): p0 inherits MediaBox 300x150 + Rotate 90
    // from an intermediate node (Poppler shows 150x300), p1 has its own
    // 400x200 box but inherits the rotation (200x400), p2 inherits 200x100
    // from the root. The reorder flattens the tree — the inherited values
    // must survive on the pages themselves.
    assert_eq!(
        poppler_sizes(&corpus("inherited.pdf")),
        [(150.0, 300.0), (200.0, 400.0), (200.0, 100.0)]
    );

    save_with_edits(&corpus("inherited.pdf"), &target, &reorder(vec![2, 1, 0])).unwrap();
    assert_eq!(
        poppler_sizes(&target),
        [(200.0, 100.0), (200.0, 400.0), (150.0, 300.0)]
    );

    // Structure: the once-inheriting page now carries the values itself.
    let written = Document::load(&target).unwrap();
    let pages: Vec<_> = written.get_pages().into_values().collect();
    let last = written.get_dictionary(pages[2]).unwrap(); // old p0
    assert!(last.has(b"MediaBox"));
    assert_eq!(last.get(b"Rotate").unwrap().as_i64().unwrap(), 90);

    std::fs::remove_file(target).unwrap();
}

#[test]
fn highlights_target_source_pages_and_travel_with_them() {
    let target = temp_target("with-highlight");
    let _ = std::fs::remove_file(&target);

    // A highlight on source page 0 of text.pdf, which moves to position 1.
    let edits = Edits {
        markups: vec![Markup {
            page: 0,
            rects: vec![PageRect {
                x: 20.0,
                y: 28.0,
                width: 70.0,
                height: 12.0,
            }],
        kind: pdf_core::MarkupKind::Highlight,
        color: pdf_core::Rgb::new(0xff, 0xe6, 0x00),
        }],
        page_order: vec![1, 0],
        ..Edits::default()
    };
    save_with_edits(&corpus("text.pdf"), &target, &edits).unwrap();

    let written = Document::load(&target).unwrap();
    let pages = written.get_pages();
    assert!(
        !written.get_dictionary(pages[&1]).unwrap().has(b"Annots"),
        "the page now first was never highlighted"
    );
    assert!(
        written.get_dictionary(pages[&2]).unwrap().has(b"Annots"),
        "the highlight travels with its page to position 2"
    );

    // And the moved text is where Poppler now expects it.
    let document = PopplerDocument::open(&target).unwrap();
    assert_eq!(document.find_text(0, "peace").unwrap().len(), 1);
    assert_eq!(document.find_text(1, "hello").unwrap().len(), 2);

    std::fs::remove_file(target).unwrap();
}

#[test]
fn a_subset_deletes_the_unlisted_pages() {
    let target = temp_target("delete");
    let _ = std::fs::remove_file(&target);

    // Keeping pages 2 and 0 drops page 1 (300x150).
    save_with_edits(&corpus("three-pages.pdf"), &target, &reorder(vec![2, 0])).unwrap();
    assert_eq!(poppler_sizes(&target), [(400.0, 200.0), (200.0, 100.0)]);

    std::fs::remove_file(target).unwrap();
}

#[test]
fn extracting_one_page_prunes_the_rest() {
    let target = temp_target("extract");
    let _ = std::fs::remove_file(&target);

    // text.pdf: extracting page 2 keeps its text and drops page 1's — the
    // page object and its content stream must be gone, not just unlisted.
    save_with_edits(&corpus("text.pdf"), &target, &reorder(vec![1])).unwrap();

    let document = PopplerDocument::open(&target).unwrap();
    assert_eq!(document.page_count(), 1);
    assert_eq!(document.find_text(0, "peace").unwrap().len(), 1);

    let written = Document::load(&target).unwrap();
    assert_eq!(written.get_pages().len(), 1);
    let leftovers = written
        .objects
        .values()
        .filter(|object| {
            object
                .as_dict()
                .and_then(|dictionary| dictionary.get(b"Type"))
                .and_then(|entry| entry.as_name())
                .is_ok_and(|name| name == b"Page")
        })
        .count();
    assert_eq!(leftovers, 1, "dropped page objects must be pruned");

    std::fs::remove_file(target).unwrap();
}

#[test]
fn invalid_orders_fail_and_leave_no_target_behind() {
    let source = corpus("three-pages.pdf");

    for (name, order, expects_oob) in [
        ("duplicate", vec![0, 1, 1], false),
        ("out-of-range", vec![0, 1, 7], true),
    ] {
        let target = temp_target(name);
        let _ = std::fs::remove_file(&target);
        let result = save_with_edits(&source, &target, &reorder(order));
        match result {
            Err(WriteError::PageOutOfBounds(7)) if expects_oob => {}
            Err(WriteError::Malformed(_)) if !expects_oob => {}
            other => panic!("{name}: unexpected result {other:?}"),
        }
        assert!(!target.exists(), "{name}: failed save must not leave a file");
    }
}

#[test]
fn rotation_r0_render_still_matches_after_reorder() {
    let target = temp_target("render");
    let _ = std::fs::remove_file(&target);

    save_with_edits(&corpus("three-pages.pdf"), &target, &reorder(vec![1, 2, 0])).unwrap();
    let document = PopplerDocument::open(&target).unwrap();
    let rendered = document.render_page(2, 1.0, Rotation::R0).unwrap();
    assert_eq!((rendered.width, rendered.height), (200, 100));

    std::fs::remove_file(target).unwrap();
}
