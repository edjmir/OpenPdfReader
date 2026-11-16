//! Round-trip tests for merging: lopdf imports and renumbers whole
//! documents, and Poppler (the other engine) must open the result with
//! every page — text layers included — in the right place.

use std::path::{Path, PathBuf};

use pdf_core::{PageRotation, PdfDocument, Rotation};
use pdf_render::PopplerDocument;
use pdf_write::{save_with_edits, Edits};

fn corpus(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus")
        .join(name)
}

fn temp_target(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("openpdfreader-merge-test-{name}.pdf"))
}

fn merge_with(sources: Vec<PathBuf>) -> Edits {
    Edits {
        merge_with: sources,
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
fn appended_documents_follow_the_primary_in_order() {
    let target = temp_target("basic");
    let _ = std::fs::remove_file(&target);

    save_with_edits(
        &corpus("three-pages.pdf"),
        &target,
        &merge_with(vec![corpus("minimal.pdf"), corpus("text.pdf")]),
    )
    .unwrap();

    // 3 + 1 + 2 pages, sizes identify every source page.
    assert_eq!(
        poppler_sizes(&target),
        [
            (200.0, 100.0),
            (300.0, 150.0),
            (400.0, 200.0),
            (200.0, 100.0), // minimal.pdf
            (200.0, 100.0), // text.pdf page 1
            (200.0, 100.0), // text.pdf page 2
        ]
    );

    // The appended text layer survived the renumbering (fonts and content
    // streams are referenced objects — dangling ids would lose them).
    let document = PopplerDocument::open(&target).unwrap();
    assert_eq!(document.find_text(4, "hello").unwrap().len(), 2);
    assert_eq!(document.find_text(5, "peace").unwrap().len(), 1);

    std::fs::remove_file(target).unwrap();
}

#[test]
fn appended_pages_keep_their_inherited_attributes() {
    let target = temp_target("inherited");
    let _ = std::fs::remove_file(&target);

    // inherited.pdf's pages take MediaBox/Rotate from ancestor nodes they
    // leave behind on import — materialization must carry the values over.
    save_with_edits(
        &corpus("minimal.pdf"),
        &target,
        &merge_with(vec![corpus("inherited.pdf")]),
    )
    .unwrap();

    assert_eq!(
        poppler_sizes(&target),
        [
            (200.0, 100.0), // minimal.pdf
            (150.0, 300.0), // inherited 300x150 + Rotate 90
            (200.0, 400.0), // own 400x200, inherited Rotate 90
            (200.0, 100.0), // inherited 200x100 from the root
        ]
    );

    std::fs::remove_file(target).unwrap();
}

#[test]
fn per_page_edits_stay_on_the_primary_document() {
    let target = temp_target("combined");
    let _ = std::fs::remove_file(&target);

    // Keep only page 2 of the primary, rotate it, then append minimal.pdf:
    // the rotation must not leak onto the appended page.
    let edits = Edits {
        rotations: vec![PageRotation { page: 2, rotation: Rotation::R90 }],
        page_order: vec![2],
        merge_with: vec![corpus("minimal.pdf")],
        ..Edits::default()
    };
    save_with_edits(&corpus("three-pages.pdf"), &target, &edits).unwrap();

    assert_eq!(
        poppler_sizes(&target),
        [
            (200.0, 400.0), // primary page 2 (400x200), rotated sideways
            (200.0, 100.0), // appended minimal.pdf, upright
        ]
    );

    std::fs::remove_file(target).unwrap();
}

#[test]
fn a_missing_source_fails_and_leaves_no_target_behind() {
    let target = temp_target("missing");
    let _ = std::fs::remove_file(&target);

    let missing = std::env::temp_dir().join("openpdfreader-merge-no-such-file.pdf");
    let result = save_with_edits(
        &corpus("minimal.pdf"),
        &target,
        &merge_with(vec![missing.clone()]),
    );
    match result {
        Err(pdf_write::WriteError::Load(message)) => {
            assert!(
                message.contains(missing.file_name().unwrap().to_str().unwrap()),
                "the error names the offending file: {message}"
            );
        }
        other => panic!("unexpected result {other:?}"),
    }
    assert!(!target.exists(), "failed merge must not leave a file");
}
