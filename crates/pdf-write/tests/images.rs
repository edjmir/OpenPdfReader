//! Listing and replacing raster images: geometry from the content stream's
//! transformation matrix, in-place object rewriting, and aspect-safe
//! padding — all verified by re-reading with Poppler.

use std::path::{Path, PathBuf};

use lopdf::{Document, Object};
use pdf_core::{ImageEdit, PdfDocument};
use pdf_render::PopplerDocument;
use pdf_write::{list_images, save_with_edits, Change, Edits, WriteError};

fn corpus(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus")
        .join(name)
}

fn temp_target(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("openpdfreader-images-test-{name}.pdf"))
}

/// Writes a PNG of `width`x`height` (opaque red) and returns its path.
fn png_fixture(name: &str, width: u32, height: u32) -> PathBuf {
    let path = std::env::temp_dir().join(format!("openpdfreader-images-src-{name}.png"));
    let buffer = image::RgbImage::from_pixel(width, height, image::Rgb([220, 30, 30]));
    buffer.save(&path).unwrap();
    path
}

#[test]
fn lists_every_image_with_its_placement_and_sharing() {
    // images.pdf p1: a 2x2 photo in a 160x40 frame at (20,140) bottom-left
    // on a 200x200 page, plus a 30x30 logo at (20,20). p2: the same logo
    // object again.
    let listed = list_images(&corpus("images.pdf"), None).unwrap();
    assert_eq!(listed.len(), 3, "two occurrences on p1, one on p2: {listed:?}");

    let photo = listed
        .iter()
        .find(|image| image.width == 2 && image.height == 2)
        .expect("the 2x2 photo");
    assert_eq!(photo.page, 0);
    assert_eq!(photo.pages_used, 1, "the photo is drawn on one page only");
    // The `cm` maps the unit square onto 160x40 at (20,140); flipped to
    // top-left origin on a 200pt-tall page that is y = 200 - 180 = 20.
    assert_eq!((photo.rect.x, photo.rect.y), (20.0, 20.0));
    assert_eq!((photo.rect.width, photo.rect.height), (160.0, 40.0));

    // The logo object is drawn once per page — same identity, two entries.
    let logo: Vec<_> = listed.iter().filter(|image| image.width == 1).collect();
    assert_eq!(logo.len(), 2);
    assert_eq!(logo[0].id, logo[1].id, "one object, two occurrences");
    assert!(logo.iter().all(|image| image.pages_used == 2), "shared: {logo:?}");
    assert_eq!(logo[0].page, 0);
    assert_eq!(logo[1].page, 1);
    // 30x30 at (20,20) bottom-left → top-left y = 200 - 50 = 150.
    assert_eq!((logo[0].rect.x, logo[0].rect.y), (20.0, 150.0));
}

#[test]
fn replacing_an_image_swaps_it_in_place_and_the_page_still_renders() {
    let source = png_fixture("plain", 8, 8);
    let target = temp_target("replace");
    let _ = std::fs::remove_file(&target);

    let photo = list_images(&corpus("images.pdf"), None)
        .unwrap()
        .into_iter()
        .find(|image| image.width == 2)
        .unwrap();

    let edits = Edits {
        image_edits: vec![ImageEdit {
            id: photo.id,
            replacement: source.clone(),
        }],
        ..Edits::default()
    };
    save_with_edits(&corpus("images.pdf"), &target, &edits).unwrap();

    // Poppler still opens and renders the page.
    let document = PopplerDocument::open(&target).unwrap();
    assert_eq!(document.page_count(), 2);
    document
        .render_page(0, 1.0, pdf_core::Rotation::R0)
        .expect("the edited page renders");

    // The object was rewritten in place — same identity, new pixels, and
    // the placement (which lives in the content stream) is untouched.
    let listed = list_images(&target, None).unwrap();
    let replaced = listed
        .iter()
        .find(|image| image.id == photo.id)
        .expect("the image object kept its identity");
    assert_ne!((replaced.width, replaced.height), (2, 2), "new pixels");
    assert_eq!(
        (replaced.rect.width, replaced.rect.height),
        (160.0, 40.0),
        "the frame in the content stream is untouched"
    );

    std::fs::remove_file(target).unwrap();
    std::fs::remove_file(source).unwrap();
}

#[test]
fn a_square_replacement_is_padded_to_the_frame_not_stretched() {
    // The photo's frame is 4:1 (160x40). A square replacement must be
    // padded out to 4:1 so the unit-square stretch cannot distort it.
    let source = png_fixture("square", 40, 40);
    let target = temp_target("padded");
    let _ = std::fs::remove_file(&target);

    let photo = list_images(&corpus("images.pdf"), None)
        .unwrap()
        .into_iter()
        .find(|image| image.width == 2)
        .unwrap();
    let edits = Edits {
        image_edits: vec![ImageEdit {
            id: photo.id,
            replacement: source.clone(),
        }],
        ..Edits::default()
    };
    save_with_edits(&corpus("images.pdf"), &target, &edits).unwrap();

    let replaced = list_images(&target, None)
        .unwrap()
        .into_iter()
        .find(|image| image.id == photo.id)
        .unwrap();
    // Height kept, width grown to 4x it: the picture keeps its proportions.
    assert_eq!((replaced.width, replaced.height), (160, 40));

    // Padding is transparent, so the image gained a soft mask.
    let reloaded = Document::load(&target).unwrap();
    let stream = reloaded
        .get_object((photo.id.number, photo.id.generation))
        .unwrap()
        .as_stream()
        .unwrap();
    assert!(stream.dict.get(b"SMask").is_ok(), "padded image needs an /SMask");
    assert_eq!(
        stream.dict.get(b"Filter").unwrap(),
        &Object::Name(b"FlateDecode".to_vec()),
        "image data is compressed"
    );

    std::fs::remove_file(target).unwrap();
    std::fs::remove_file(source).unwrap();
}

#[test]
fn a_matching_aspect_replacement_needs_no_mask() {
    // 4:1 into a 4:1 frame: nothing to pad, so no transparency is added.
    let source = png_fixture("wide", 160, 40);
    let target = temp_target("exact");
    let _ = std::fs::remove_file(&target);

    let photo = list_images(&corpus("images.pdf"), None)
        .unwrap()
        .into_iter()
        .find(|image| image.width == 2)
        .unwrap();
    let edits = Edits {
        image_edits: vec![ImageEdit {
            id: photo.id,
            replacement: source.clone(),
        }],
        ..Edits::default()
    };
    save_with_edits(&corpus("images.pdf"), &target, &edits).unwrap();

    let reloaded = Document::load(&target).unwrap();
    let stream = reloaded
        .get_object((photo.id.number, photo.id.generation))
        .unwrap()
        .as_stream()
        .unwrap();
    assert!(
        stream.dict.get(b"SMask").is_err(),
        "an exactly-fitting opaque image needs no soft mask"
    );

    std::fs::remove_file(target).unwrap();
    std::fs::remove_file(source).unwrap();
}

#[test]
fn replacing_a_shared_image_changes_every_page_that_draws_it() {
    // The logo object is drawn on both pages; rewriting it in place is
    // meant to change both (the app warns first).
    let source = png_fixture("logo", 16, 16);
    let target = temp_target("shared");
    let _ = std::fs::remove_file(&target);

    let logo = list_images(&corpus("images.pdf"), None)
        .unwrap()
        .into_iter()
        .find(|image| image.width == 1)
        .unwrap();
    assert_eq!(logo.pages_used, 2);

    let edits = Edits {
        image_edits: vec![ImageEdit {
            id: logo.id,
            replacement: source.clone(),
        }],
        ..Edits::default()
    };
    save_with_edits(&corpus("images.pdf"), &target, &edits).unwrap();

    let listed = list_images(&target, None).unwrap();
    let occurrences: Vec<_> = listed.iter().filter(|image| image.id == logo.id).collect();
    assert_eq!(occurrences.len(), 2, "still drawn on both pages");
    assert!(
        occurrences.iter().all(|image| image.width == 16),
        "both occurrences show the new picture: {occurrences:?}"
    );

    std::fs::remove_file(target).unwrap();
    std::fs::remove_file(source).unwrap();
}

#[test]
fn an_image_that_cannot_be_replaced_writes_no_file() {
    let source = png_fixture("noop", 4, 4);
    let target = temp_target("noop");
    let _ = std::fs::remove_file(&target);

    let edits = Edits {
        image_edits: vec![ImageEdit {
            // The catalog, not an image.
            id: pdf_core::ImageId {
                number: 1,
                generation: 0,
            },
            replacement: source.clone(),
        }],
        ..Edits::default()
    };
    let left_out = |edits: &Edits| {
        let result = save_with_edits(&corpus("images.pdf"), &target, edits);
        assert!(
            matches!(&result, Err(WriteError::NotIncluded(Change::Image(path))) if *path == source),
            "{result:?}"
        );
        assert!(!target.exists());
    };
    left_out(&edits);

    // The new picture was deleted before saving.
    std::fs::remove_file(&source).unwrap();
    let mut edits = edits;
    edits.image_edits[0].id = list_images(&corpus("images.pdf"), None).unwrap()[0].id;
    left_out(&edits);
}

#[test]
fn a_document_without_images_lists_nothing() {
    assert!(list_images(&corpus("text.pdf"), None).unwrap().is_empty());
}

#[test]
fn poppler_extracts_the_listed_picture_at_its_stored_resolution() {
    // "Save image": the editor lists pictures through lopdf and pulls the
    // pixels out through Poppler, found by where the picture is drawn — so
    // the two engines must agree on that place.
    let listed = list_images(&corpus("images.pdf"), None).unwrap();
    let document = PopplerDocument::open(&corpus("images.pdf")).unwrap();
    for image in &listed {
        let extracted = document.extract_image(image.page, image.rect).unwrap();
        assert_eq!(
            (extracted.width, extracted.height),
            (image.width, image.height),
            "stored pixels, not the size it is drawn at: {image:?}"
        );
        assert_eq!(extracted.pixels.len(), (image.width * image.height * 4) as usize);
        assert!(extracted.pixels.chunks_exact(4).all(|pixel| pixel[3] == 255));
    }
    // Nothing is drawn in the empty middle of the page, or on a page that
    // does not exist.
    let empty = pdf_core::PageRect { x: 90.0, y: 90.0, width: 20.0, height: 20.0 };
    assert!(document.extract_image(0, empty).is_err());
    assert!(document.extract_image(9, listed[0].rect).is_err());

    // A real picture: swap the photo for a 40x10 red PNG and pull it back
    // out — same size, same colour, nothing rescaled to the 160x40 frame.
    let target = temp_target("extract");
    let _ = std::fs::remove_file(&target);
    let photo = listed.iter().find(|image| image.width == 2).unwrap();
    let replacement = png_fixture("extract", 40, 10);
    save_with_edits(&corpus("images.pdf"), &target, &Edits { image_edits: vec![ImageEdit { id: photo.id, replacement: replacement.clone() }], ..Edits::default() }).unwrap();
    let extracted = PopplerDocument::open(&target).unwrap().extract_image(0, photo.rect).unwrap();
    assert_eq!((extracted.width, extracted.height), (40, 10));
    assert!(
        extracted.pixels.chunks_exact(4).all(|pixel| pixel == [220, 30, 30, 255]),
        "first pixel {:?}",
        &extracted.pixels[..4]
    );

    std::fs::remove_file(target).unwrap();
    std::fs::remove_file(replacement).unwrap();
}
