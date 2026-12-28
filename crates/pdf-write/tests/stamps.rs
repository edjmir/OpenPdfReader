//! Round-trip tests for picture stamps: lopdf writes them, Poppler must draw
//! them where they were placed, the right way up, with the page showing
//! through — on turned pages too.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use lopdf::{Document, Object};
use pdf_core::{
    AnnotationKind, PageRect, PageRotation, PdfDocument, Rotation, Stamp, StampPicture,
};
use pdf_render::PopplerDocument;
use pdf_write::{list_annotations, save_with_edits, Edits, WriteError};

const ROTATIONS: [Rotation; 4] = [Rotation::R0, Rotation::R90, Rotation::R180, Rotation::R270];
const RED: [u8; 3] = [255, 0, 0];
const GREEN: [u8; 3] = [0, 255, 0];
const BLUE: [u8; 3] = [0, 0, 255];

fn corpus(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus").join(name)
}

fn temp_target(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("openpdfreader-stamp-test-{name}.pdf"));
    let _ = std::fs::remove_file(&path);
    path
}

/// 40x20, different on every side: the left quarter is red over green, the
/// right quarter blue, and the middle fully transparent.
fn picture() -> Arc<StampPicture> {
    let mut pixels = Vec::new();
    for y in 0..20 {
        for x in 0..40 {
            let (color, alpha) = match (x, y) {
                (0..=9, 0..=9) => (RED, 255),
                (0..=9, _) => (GREEN, 255),
                (30.., _) => (BLUE, 255),
                _ => ([9, 9, 9], 0),
            };
            pixels.extend_from_slice(&[color[0], color[1], color[2], alpha]);
        }
    }
    Arc::new(StampPicture { width: 40, height: 20, pixels })
}

fn stamp(page: usize, x: f64, y: f64) -> Stamp {
    Stamp {
        page,
        rect: PageRect { x, y, width: 40.0, height: 20.0 },
        picture: picture(),
        rotation: Rotation::R0,
    }
}

fn save(source: &Path, target: &Path, stamps: Vec<Stamp>) {
    save_with_edits(source, target, &Edits { stamps, ..Edits::default() }).unwrap();
}

/// The colour at a point (in points) of a page viewed under `rotation`.
fn color_at(path: &Path, page: usize, rotation: Rotation, (x, y): (f64, f64)) -> [u8; 3] {
    let scale = 2.0;
    let image = PopplerDocument::open(path).unwrap().render_page(page, scale, rotation).unwrap();
    let offset = (((y * scale) as u32 * image.width + (x * scale) as u32) * 4) as usize;
    [image.pixels[offset], image.pixels[offset + 1], image.pixels[offset + 2]]
}

#[test]
fn a_stamp_is_drawn_in_place_with_the_page_showing_through() {
    // Left half of the page is black, right half white.
    let target = temp_target("transparent");
    save(&corpus("minimal.pdf"), &target, vec![stamp(0, 80.0, 40.0)]);

    let at = |x, y| color_at(&target, 0, Rotation::R0, (x, y));
    assert_eq!(at(85.0, 45.0), RED);
    assert_eq!(at(85.0, 55.0), GREEN);
    assert_eq!(at(115.0, 50.0), BLUE);
    assert_eq!(at(95.0, 50.0), [0, 0, 0], "black page through the transparent middle");
    assert_eq!(at(105.0, 50.0), [255, 255, 255], "white page through it");
    assert_eq!(at(85.0, 37.0), [0, 0, 0], "nothing outside the stamp");
    std::fs::remove_file(target).unwrap();
}

#[test]
fn a_stamp_is_upright_in_the_view_it_was_placed_in() {
    for stored in ROTATIONS {
        let source = temp_target(&format!("stored-{}", stored.degrees()));
        let rotations = vec![PageRotation { page: 0, rotation: stored }];
        save_with_edits(&corpus("text.pdf"), &source, &Edits { rotations, ..Edits::default() })
            .unwrap();
        let displayed = PopplerDocument::open(&source).unwrap().page_size(0).unwrap();

        for view in ROTATIONS {
            // Placed at (30, 30) of what is on screen.
            let (ax, ay) = view.unapply_to_point((30.0, 30.0), displayed);
            let (bx, by) = view.unapply_to_point((70.0, 50.0), displayed);
            let placed = Stamp {
                rect: PageRect {
                    x: ax.min(bx),
                    y: ay.min(by),
                    width: (ax - bx).abs(),
                    height: (ay - by).abs(),
                },
                rotation: view,
                ..stamp(0, 0.0, 0.0)
            };
            let target = temp_target(&format!("view-{}-{}", stored.degrees(), view.degrees()));
            save(&source, &target, vec![placed]);

            let at = |x, y| color_at(&target, 0, view, (x, y));
            let seen = [at(35.0, 35.0), at(35.0, 45.0), at(65.0, 40.0)];
            assert_eq!(seen, [RED, GREEN, BLUE], "stored {stored:?}, view {view:?}");
            std::fs::remove_file(target).unwrap();
        }
        std::fs::remove_file(source).unwrap();
    }
}

#[test]
fn stamps_of_one_picture_embed_it_once() {
    let target = temp_target("shared");
    let first = stamp(0, 10.0, 10.0);
    let second = Stamp { page: 1, ..first.clone() };
    save(&corpus("text.pdf"), &target, vec![first, second]);

    let written = Document::load(&target).unwrap();
    let images = written
        .objects
        .values()
        .filter_map(|object| object.as_stream().ok())
        .filter(|stream| {
            stream.dict.get(b"Subtype").and_then(Object::as_name).is_ok_and(|name| name == b"Image")
        })
        .count();
    assert_eq!(images, 2, "one picture and its soft mask");
    for page in 0..2 {
        assert_eq!(color_at(&target, page, Rotation::R0, (15.0, 15.0)), RED);
    }
    std::fs::remove_file(target).unwrap();
}

#[test]
fn a_saved_stamp_can_be_listed_hidden_and_deleted() {
    let source = temp_target("listed");
    save(&corpus("text.pdf"), &source, vec![stamp(0, 120.0, 10.0)]);

    let listed = list_annotations(&source, None).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].kind, AnnotationKind::Stamp);
    assert_eq!(listed[0].rects, [stamp(0, 120.0, 10.0).rect]);

    // The preview of a removal, in the rendering engine.
    let document = PopplerDocument::open(&source).unwrap();
    let ink = |document: &PopplerDocument| {
        let page = document.render_page(0, 1.0, Rotation::R0).unwrap();
        page.pixels.chunks_exact(4).filter(|pixel| pixel[..3] == BLUE).count()
    };
    assert!(ink(&document) > 100);
    assert!(document.set_annotation_hidden(&listed[0], true));
    assert_eq!(ink(&document), 0);

    let target = temp_target("deleted");
    let deleted_annotations = vec![listed[0].id];
    save_with_edits(&source, &target, &Edits { deleted_annotations, ..Edits::default() }).unwrap();
    assert!(list_annotations(&target, None).unwrap().is_empty());
    std::fs::remove_file(source).unwrap();
    std::fs::remove_file(target).unwrap();
}

#[test]
fn a_bad_stamp_fails_and_leaves_no_target_behind() {
    let target = temp_target("bad");
    let try_save = |stamp: Stamp| {
        save_with_edits(&corpus("text.pdf"), &target, &Edits { stamps: vec![stamp], ..Edits::default() })
    };
    assert!(matches!(try_save(stamp(9, 0.0, 0.0)), Err(WriteError::PageOutOfBounds(9))));
    let truncated = StampPicture { width: 40, height: 20, pixels: vec![0; 7] };
    let broken = Stamp { picture: Arc::new(truncated), ..stamp(0, 0.0, 0.0) };
    assert!(matches!(try_save(broken), Err(WriteError::Malformed(_))));
    assert!(!target.exists());
}
