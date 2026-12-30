//! Listing, hiding and deleting annotations that are already in a file.
//!
//! The editor reads annotations through lopdf (which also removes them on
//! save) but previews a removal through Poppler, so both engines must agree
//! on which annotation is which — that correspondence is what these tests
//! pin, along with the removal itself.

use std::path::{Path, PathBuf};

use lopdf::Document;
use pdf_core::{
    AnnotationKind, FreeText, Markup, MarkupKind, PageRect, PageRotation, PdfDocument, Rgb, TextLook, TextRun,
    Rotation,
};
use pdf_render::PopplerDocument;
use pdf_write::{list_annotations, save_with_edits, Change, Edits, WriteError};

fn corpus(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus")
        .join(name)
}

fn temp_target(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("openpdfreader-annotations-test-{name}.pdf"))
}

const YELLOW: Rgb = Rgb::new(0xff, 0xe6, 0x00);
const RED: Rgb = Rgb::new(0xe5, 0x39, 0x35);

/// The whole of `text` in red Helvetica.
fn in_red(text: &str) -> Vec<TextRun> {
    vec![TextRun { len: text.len(), look: TextLook { color: RED, ..TextLook::default() } }]
}

/// Over "Hello world" on the 200x100pt text.pdf page.
const TEXT_RECT: PageRect = PageRect { x: 20.0, y: 28.0, width: 70.0, height: 12.0 };
/// In the empty lower-right of the page.
const BOX_RECT: PageRect = PageRect { x: 100.0, y: 60.0, width: 90.0, height: 30.0 };

/// text.pdf with a two-fragment yellow highlight and a red text box.
fn annotated(name: &str) -> PathBuf {
    let target = temp_target(name);
    let _ = std::fs::remove_file(&target);
    let second_line = PageRect { y: 44.0, width: 40.0, ..TEXT_RECT };
    let edits = Edits {
        markups: vec![Markup {
            page: 0,
            rects: vec![TEXT_RECT, second_line],
            kind: MarkupKind::Highlight,
            color: YELLOW,
        }],
        free_texts: vec![FreeText {
            page: 0,
            rect: BOX_RECT,
            text: "Hello".to_owned(),
            runs: in_red("Hello"),
            font_size: 10.0,
            rotation: Rotation::R0,
        }],
        ..Edits::default()
    };
    save_with_edits(&corpus("text.pdf"), &target, &edits).unwrap();
    target
}

/// How many pixels of the page are highlighter-yellow, and how many red.
fn ink(path: &Path, document: &PopplerDocument) -> (usize, usize) {
    let _ = path;
    let page = document.render_page(0, 3.0, Rotation::R0).unwrap();
    let (mut yellow, mut red) = (0, 0);
    for pixel in page.pixels.chunks_exact(4) {
        let (r, g, b) = (pixel[0], pixel[1], pixel[2]);
        if r > 200 && g > 180 && b < 120 {
            yellow += 1;
        } else if r > 170 && g < 120 && b < 120 {
            red += 1;
        }
    }
    (yellow, red)
}

fn close(a: PageRect, b: PageRect) -> bool {
    [(a.x, b.x), (a.y, b.y), (a.width, b.width), (a.height, b.height)]
        .iter()
        .all(|(left, right)| (left - right).abs() < 0.01)
}

#[test]
fn lists_markup_and_text_boxes_where_they_were_drawn() {
    let path = annotated("list");
    let listed = list_annotations(&path, None).unwrap();
    assert_eq!(listed.len(), 2);

    let highlight = &listed[0];
    assert_eq!(highlight.kind, AnnotationKind::Markup(MarkupKind::Highlight));
    assert_eq!(highlight.page, 0);
    // One hit area per line fragment, not the bounding box of both.
    assert_eq!(highlight.rects.len(), 2);
    assert!(close(highlight.rects[0], TEXT_RECT), "{:?}", highlight.rects);

    let text_box = &listed[1];
    assert_eq!(text_box.kind, AnnotationKind::FreeText);
    assert_eq!(text_box.rects.len(), 1);
    assert!(close(text_box.rects[0], BOX_RECT), "{:?}", text_box.rects);
    assert_ne!(highlight.id, text_box.id);
    // A text box comes back with what it says and how; markup carries none.
    assert!(highlight.free_text.is_none());
    let content = text_box.free_text.as_ref().unwrap();
    assert_eq!(content.text, "Hello");
    assert_eq!(content.font_size, 10.0);
    assert_eq!(content.runs, in_red("Hello"));
    assert_eq!(content.rotation, Rotation::R0);

    // A plain document lists nothing.
    assert!(list_annotations(&corpus("text.pdf"), None).unwrap().is_empty());
    std::fs::remove_file(path).unwrap();
}

#[test]
fn listed_rects_follow_a_turned_page() {
    // Highlight the first search hit on a page stored with /Rotate, then
    // list it back: the hit area must be the rectangle that was marked, in
    // the same displayed space.
    for rotation in [Rotation::R90, Rotation::R180, Rotation::R270] {
        let source = temp_target(&format!("turned-source-{}", rotation.degrees()));
        let target = temp_target(&format!("turned-{}", rotation.degrees()));
        let _ = std::fs::remove_file(&source);
        let _ = std::fs::remove_file(&target);
        save_with_edits(&corpus("text.pdf"), &source, &Edits { rotations: vec![PageRotation { page: 0, rotation }], ..Edits::default() }).unwrap();
        let hit = PopplerDocument::open(&source).unwrap().find_text(0, "hello").unwrap()[0];
        let markup = Markup { page: 0, rects: vec![hit], kind: MarkupKind::Underline, color: RED };
        save_with_edits(&source, &target, &Edits { markups: vec![markup], ..Edits::default() }).unwrap();

        let listed = list_annotations(&target, None).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].kind, AnnotationKind::Markup(MarkupKind::Underline));
        assert!(close(listed[0].rects[0], hit), "/Rotate {}: {:?} vs {hit:?}", rotation.degrees(), listed[0].rects);

        std::fs::remove_file(source).unwrap();
        std::fs::remove_file(target).unwrap();
    }
}

#[test]
fn poppler_hides_and_shows_exactly_the_listed_annotation() {
    // The preview of a deletion: both engines must mean the same object.
    let path = annotated("hide");
    let listed = list_annotations(&path, None).unwrap();
    let (highlight, text_box) = (&listed[0], &listed[1]);
    let document = PopplerDocument::open(&path).unwrap();

    let (yellow, red) = ink(&path, &document);
    assert!(yellow > 500 && red > 20, "both are drawn to begin with: {yellow}, {red}");

    // Hide the highlight: the yellow goes, the red text stays.
    assert!(document.set_annotation_hidden(highlight, true));
    let (hidden_yellow, hidden_red) = ink(&path, &document);
    assert_eq!(hidden_yellow, 0);
    assert_eq!(hidden_red, red);

    // Hide the box too, then bring the highlight back (undo).
    assert!(document.set_annotation_hidden(text_box, true));
    assert!(document.set_annotation_hidden(highlight, false));
    assert_eq!(ink(&path, &document), (yellow, 0));
    assert!(document.set_annotation_hidden(text_box, false));
    assert_eq!(ink(&path, &document), (yellow, red));

    // Something that is not in the document matches nothing.
    let mut elsewhere = highlight.clone();
    elsewhere.native_rect[0] += 30.0;
    assert!(!document.set_annotation_hidden(&elsewhere, true));
    let mut other_page = highlight.clone();
    other_page.page = 5;
    assert!(!document.set_annotation_hidden(&other_page, true));
    assert_eq!(ink(&path, &document), (yellow, red));

    std::fs::remove_file(path).unwrap();
}

#[test]
fn deleting_removes_only_the_named_annotation_from_the_file() {
    let path = annotated("delete-source");
    let target = temp_target("delete");
    let _ = std::fs::remove_file(&target);
    let listed = list_annotations(&path, None).unwrap();

    save_with_edits(&path, &target, &Edits { deleted_annotations: vec![listed[0].id], ..Edits::default() }).unwrap();

    // The highlight is gone from the list, the object table and the render;
    // the text box is untouched.
    let left = list_annotations(&target, None).unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].kind, AnnotationKind::FreeText);
    let written = Document::load(&target).unwrap();
    let page = written.get_dictionary(written.get_pages()[&1]).unwrap();
    assert_eq!(page.get(b"Annots").unwrap().as_array().unwrap().len(), 1);
    let (yellow, red) = ink(&target, &PopplerDocument::open(&target).unwrap());
    assert_eq!(yellow, 0);
    assert!(red > 20);

    // Deleting the last one drops /Annots altogether; an id that names
    // nothing fails; and a delete combines with new annotations.
    let emptied = temp_target("delete-all");
    let _ = std::fs::remove_file(&emptied);
    let ghost = pdf_core::AnnotationId { number: 9999, generation: 0 };
    let again = Markup { page: 0, rects: vec![TEXT_RECT], kind: MarkupKind::StrikeOut, color: RED };
    let result = save_with_edits(&target, &emptied, &Edits { deleted_annotations: vec![left[0].id, ghost], ..Edits::default() });
    assert!(matches!(result, Err(WriteError::NotIncluded(Change::DeletedAnnotation))));
    assert!(!emptied.exists());
    save_with_edits(&target, &emptied, &Edits { deleted_annotations: vec![left[0].id], ..Edits::default() }).unwrap();
    assert!(list_annotations(&emptied, None).unwrap().is_empty());
    let written = Document::load(&emptied).unwrap();
    assert!(written.get_dictionary(written.get_pages()[&1]).unwrap().get(b"Annots").is_err());

    let replaced = temp_target("delete-and-add");
    let _ = std::fs::remove_file(&replaced);
    save_with_edits(&path, &replaced, &Edits { deleted_annotations: vec![listed[0].id], markups: vec![again], ..Edits::default() }).unwrap();
    let kinds: Vec<AnnotationKind> = list_annotations(&replaced, None).unwrap().iter().map(|annotation| annotation.kind).collect();
    assert_eq!(kinds, [AnnotationKind::FreeText, AnnotationKind::Markup(MarkupKind::StrikeOut)]);

    for file in [path, target, emptied, replaced] {
        std::fs::remove_file(file).unwrap();
    }
}

#[test]
fn a_text_box_read_back_can_be_written_again_identically() {
    // The basis of moving / re-editing a box that is already in the file:
    // delete it and write what was read. Across page turns and view turns
    // the second file must look like the first.
    for (stored, view) in [
        (Rotation::R0, Rotation::R0),
        (Rotation::R90, Rotation::R0),
        (Rotation::R0, Rotation::R270),
        (Rotation::R180, Rotation::R90),
    ] {
        let label = format!("{}-{}", stored.degrees(), view.degrees());
        let source = temp_target(&format!("rewrite-source-{label}"));
        let first = temp_target(&format!("rewrite-first-{label}"));
        let second = temp_target(&format!("rewrite-second-{label}"));
        for file in [&source, &first, &second] {
            let _ = std::fs::remove_file(file);
        }
        save_with_edits(&corpus("text.pdf"), &source, &Edits { rotations: vec![PageRotation { page: 0, rotation: stored }], ..Edits::default() }).unwrap();
        let original = FreeText {
            page: 0,
            rect: PageRect { x: 10.0, y: 12.0, width: 60.0, height: 40.0 },
            text: "Señor “X”\nline two".to_owned(),
            runs: in_red("Señor “X”\nline two"),
            font_size: 9.0,
            rotation: view,
        };
        save_with_edits(&source, &first, &Edits { free_texts: vec![original.clone()], ..Edits::default() }).unwrap();

        let listed = list_annotations(&first, None).unwrap();
        assert_eq!(listed.len(), 1);
        let content = listed[0].free_text.clone().unwrap();
        assert_eq!(content.text, original.text, "{label}");
        assert_eq!(content.font_size, 9.0, "{label}");
        assert_eq!(content.runs, original.runs, "{label}");
        assert_eq!(content.rotation, view, "{label}");
        assert!(close(listed[0].rects[0], original.rect), "{label}: {:?}", listed[0].rects);

        let rewritten = FreeText {
            page: 0,
            rect: listed[0].rects[0],
            text: content.text,
            runs: content.runs,
            font_size: content.font_size,
            rotation: content.rotation,
        };
        save_with_edits(&first, &second, &Edits { deleted_annotations: vec![listed[0].id], free_texts: vec![rewritten], ..Edits::default() }).unwrap();
        let before = PopplerDocument::open(&first).unwrap().render_page(0, 2.0, Rotation::R0).unwrap();
        let after = PopplerDocument::open(&second).unwrap().render_page(0, 2.0, Rotation::R0).unwrap();
        assert_eq!(before.pixels, after.pixels, "{label}: the rewritten box renders differently");

        for file in [source, first, second] {
            std::fs::remove_file(file).unwrap();
        }
    }
}
