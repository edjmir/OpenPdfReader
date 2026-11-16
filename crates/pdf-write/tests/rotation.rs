//! Round-trip tests for baked page rotation: lopdf writes `/Rotate`, lopdf
//! re-reads the structure, and Poppler (the other engine) must open the
//! result and report the rotated geometry.

use std::path::{Path, PathBuf};

use lopdf::Document;
use pdf_core::{PageRotation, PdfDocument, Rotation};
use pdf_render::PopplerDocument;
use pdf_write::{save_with_edits, Edits};

fn corpus(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus")
        .join(name)
}

fn temp_target(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("openpdfreader-rotate-test-{name}.pdf"))
}

/// One per-page rotation entry (0-based source page).
fn rot(page: usize, rotation: Rotation) -> PageRotation {
    PageRotation { page, rotation }
}

/// The `/Rotate` value of 1-based page `number`, as written.
fn rotate_entry(path: &Path, number: u32) -> i64 {
    let document = Document::load(path).unwrap();
    let page_id = document.get_pages()[&number];
    let page = document.get_dictionary(page_id).unwrap();
    page.get(b"Rotate").unwrap().as_i64().unwrap()
}

#[test]
fn rotation_is_baked_per_page_and_poppler_sees_it() {
    let target = temp_target("quarter");
    let _ = std::fs::remove_file(&target);

    save_with_edits(
        &corpus("three-pages.pdf"),
        &target,
        &Edits {
            rotations: vec![
                rot(0, Rotation::R90),
                rot(1, Rotation::R90),
                rot(2, Rotation::R90),
            ],
            ..Edits::default()
        },
    )
    .unwrap();

    for page in 1..=3 {
        assert_eq!(rotate_entry(&target, page), 90);
    }

    // Poppler reports sizes and pixels in the rotated orientation: the
    // 200x100 first page turns into 100x200.
    let document = PopplerDocument::open(&target).unwrap();
    assert_eq!(document.page_size(0).unwrap(), (100.0, 200.0));
    let rendered = document.render_page(0, 1.0, Rotation::R0).unwrap();
    assert_eq!((rendered.width, rendered.height), (100, 200));

    std::fs::remove_file(target).unwrap();
}

#[test]
fn per_page_rotations_are_independent() {
    let target = temp_target("independent");
    let _ = std::fs::remove_file(&target);

    // Turn page 0 clockwise and page 2 counter-clockwise; leave page 1.
    save_with_edits(
        &corpus("three-pages.pdf"),
        &target,
        &Edits {
            rotations: vec![rot(0, Rotation::R90), rot(2, Rotation::R270)],
            ..Edits::default()
        },
    )
    .unwrap();

    assert_eq!(rotate_entry(&target, 1), 90);
    // Page 1 (source index 1) is untouched — no /Rotate written.
    let document = Document::load(&target).unwrap();
    let page_2 = document.get_dictionary(document.get_pages()[&2]).unwrap();
    assert!(page_2.get(b"Rotate").is_err(), "unlisted page keeps no rotation");
    assert_eq!(rotate_entry(&target, 3), 270);

    // Poppler sees the two turned pages swap axes, the middle one unchanged.
    let poppler = PopplerDocument::open(&target).unwrap();
    assert_eq!(poppler.page_size(0).unwrap(), (100.0, 200.0));
    assert_eq!(poppler.page_size(1).unwrap(), (300.0, 150.0));
    assert_eq!(poppler.page_size(2).unwrap(), (200.0, 400.0));

    std::fs::remove_file(target).unwrap();
}

#[test]
fn rotation_accumulates_with_an_existing_rotate_entry() {
    let first = temp_target("accumulate-first");
    let second = temp_target("accumulate-second");
    let _ = std::fs::remove_file(&first);
    let _ = std::fs::remove_file(&second);

    // Two quarter turns across two saves add up to a half turn...
    save_with_edits(&corpus("minimal.pdf"), &first, &Edits { rotations: vec![rot(0, Rotation::R90)], ..Edits::default() }).unwrap();
    save_with_edits(&first, &second, &Edits { rotations: vec![rot(0, Rotation::R90)], ..Edits::default() }).unwrap();
    assert_eq!(rotate_entry(&second, 1), 180);

    // ...which restores the original width/height order.
    let document = PopplerDocument::open(&second).unwrap();
    assert_eq!(document.page_size(0).unwrap(), (200.0, 100.0));

    std::fs::remove_file(first).unwrap();
    std::fs::remove_file(second).unwrap();
}

#[test]
fn highlights_and_rotation_combine_in_one_save() {
    let target = temp_target("combined");
    let _ = std::fs::remove_file(&target);

    let highlight = pdf_core::Markup {
        page: 0,
        rects: vec![pdf_core::PageRect {
            x: 20.0,
            y: 28.0,
            width: 70.0,
            height: 12.0,
        }],
        kind: pdf_core::MarkupKind::Highlight,
        color: pdf_core::Rgb::new(0xff, 0xe6, 0x00),
    };
    save_with_edits(&corpus("text.pdf"), &target, &Edits { markups: vec![highlight], rotations: vec![rot(0, Rotation::R270)], ..Edits::default() }).unwrap();

    assert_eq!(rotate_entry(&target, 1), 270);
    let document = PopplerDocument::open(&target).unwrap();
    assert_eq!(document.page_size(0).unwrap(), (100.0, 200.0));
    // The text layer survives both edits (rects now come back rotated).
    assert_eq!(document.find_text(0, "hello").unwrap().len(), 2);

    std::fs::remove_file(target).unwrap();
}
