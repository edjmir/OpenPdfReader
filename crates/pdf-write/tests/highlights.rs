//! Round-trip tests for highlight writing: lopdf writes, lopdf re-reads the
//! structure, and Poppler (the other engine) must open and render the result.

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
    std::env::temp_dir().join(format!("openpdfreader-write-test-{name}.pdf"))
}

fn sample_highlight() -> Markup {
    Markup {
        page: 0,
        // On the 200x100pt text.pdf page, roughly over "Hello world"
        // (baseline at 60pt from the bottom → top-origin y ≈ 28).
        rects: vec![PageRect {
            x: 20.0,
            y: 28.0,
            width: 70.0,
            height: 12.0,
        }],
        kind: pdf_core::MarkupKind::Highlight,
        color: pdf_core::Rgb::new(0xff, 0xe6, 0x00),
    }
}

#[test]
fn writes_highlight_annotation_with_flipped_coordinates() {
    let target = temp_target("basic");
    let _ = std::fs::remove_file(&target);

    save_with_edits(&corpus("text.pdf"), &target, &Edits { markups: vec![sample_highlight()], ..Edits::default() }).unwrap();

    // Structure check with lopdf: page 1 gained one /Highlight annotation.
    let written = Document::load(&target).unwrap();
    let page_id = written.get_pages()[&1];
    let page = written.get_dictionary(page_id).unwrap();
    let annots = page.get(b"Annots").unwrap().as_array().unwrap();
    assert_eq!(annots.len(), 1);
    let annotation = written
        .get_dictionary(annots[0].as_reference().unwrap())
        .unwrap();
    assert_eq!(
        annotation.get(b"Subtype").unwrap().as_name().unwrap(),
        b"Highlight"
    );

    // Coordinate flip: y_top = 28 on a 100pt page → PDF y = 72; the quad's
    // bottom edge sits at 72 - 12 = 60.
    let quads: Vec<f32> = annotation
        .get(b"QuadPoints")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_float().unwrap())
        .collect();
    assert_eq!(quads.len(), 8);
    let expected = [20.0, 72.0, 90.0, 72.0, 20.0, 60.0, 90.0, 60.0];
    for (actual, expected) in quads.iter().zip(expected) {
        assert!((actual - expected).abs() < 0.01, "{quads:?}");
    }

    std::fs::remove_file(target).unwrap();
}

#[test]
fn poppler_opens_and_renders_the_written_file() {
    let target = temp_target("poppler-roundtrip");
    let _ = std::fs::remove_file(&target);

    save_with_edits(&corpus("text.pdf"), &target, &Edits { markups: vec![sample_highlight()], ..Edits::default() }).unwrap();

    // The other engine must accept the result: open, render, and still find
    // the text under the new annotation.
    let document = PopplerDocument::open(&target).unwrap();
    assert_eq!(document.page_count(), 2);
    let page = document.render_page(0, 1.0, Rotation::R0).unwrap();
    assert_eq!((page.width, page.height), (200, 100));
    assert_eq!(document.find_text(0, "hello").unwrap().len(), 2);

    std::fs::remove_file(target).unwrap();
}

#[test]
fn out_of_bounds_page_fails_and_leaves_no_target_behind() {
    let target = temp_target("oob");
    let _ = std::fs::remove_file(&target);

    let highlight = Markup {
        page: 7,
        rects: vec![PageRect {
            x: 0.0,
            y: 0.0,
            width: 10.0,
            height: 10.0,
        }],
        kind: pdf_core::MarkupKind::Highlight,
        color: pdf_core::Rgb::new(0xff, 0xe6, 0x00),
    };
    let result = save_with_edits(&corpus("text.pdf"), &target, &Edits { markups: vec![highlight], ..Edits::default() });
    assert!(matches!(result, Err(WriteError::PageOutOfBounds(7))));
    assert!(!target.exists(), "failed save must not leave a target file");
}

#[test]
fn source_file_is_never_modified() {
    let target = temp_target("source-untouched");
    let _ = std::fs::remove_file(&target);
    let source = corpus("text.pdf");
    let before = std::fs::read(&source).unwrap();

    save_with_edits(&source, &target, &Edits { markups: vec![sample_highlight()], ..Edits::default() }).unwrap();

    assert_eq!(std::fs::read(&source).unwrap(), before);
    std::fs::remove_file(target).unwrap();
}

/// Counts the pixels of `page` inside `rect` (page points at `scale`) that
/// look highlighter-tinted rather than white paper or black ink: strong red,
/// weak blue.
fn tinted_pixels(page: &pdf_core::RenderedPage, rect: PageRect, scale: f64) -> usize {
    let x0 = (rect.x * scale).floor().max(0.0) as u32;
    let y0 = (rect.y * scale).floor().max(0.0) as u32;
    let x1 = (((rect.x + rect.width) * scale).ceil() as u32).min(page.width);
    let y1 = (((rect.y + rect.height) * scale).ceil() as u32).min(page.height);
    let mut tinted = 0;
    for y in y0..y1 {
        for x in x0..x1 {
            let offset = ((y * page.width + x) * 4) as usize;
            let (red, blue) = (page.pixels[offset], page.pixels[offset + 2]);
            if red > 180 && blue < 120 {
                tinted += 1;
            }
        }
    }
    tinted
}

#[test]
fn a_highlight_on_a_rotated_page_lands_where_it_was_drawn() {
    // Rects reach the writer in the space the page is *displayed* in, which
    // on a page with /Rotate is not the space its boxes are written in.
    // R0 is the control: it proves the tint check itself sees a highlight.
    for rotation in [Rotation::R0, Rotation::R90, Rotation::R180, Rotation::R270] {
        let rotated = temp_target(&format!("rotated-source-{}", rotation.degrees()));
        let target = temp_target(&format!("rotated-highlight-{}", rotation.degrees()));
        let _ = std::fs::remove_file(&rotated);
        let _ = std::fs::remove_file(&target);

        // A page whose /Rotate is baked in, as after rotate + save.
        let turn = pdf_core::PageRotation { page: 0, rotation };
        save_with_edits(&corpus("text.pdf"), &rotated, &Edits { rotations: vec![turn], ..Edits::default() }).unwrap();

        // Highlight the first search hit, exactly where Poppler reports it.
        let hit = PopplerDocument::open(&rotated).unwrap().find_text(0, "hello").unwrap()[0];
        let highlight = Markup { page: 0, rects: vec![hit],
        kind: pdf_core::MarkupKind::Highlight,
        color: pdf_core::Rgb::new(0xff, 0xe6, 0x00), };
        save_with_edits(&rotated, &target, &Edits { markups: vec![highlight], ..Edits::default() }).unwrap();

        let scale = 4.0;
        let page = PopplerDocument::open(&target)
            .unwrap()
            .render_page(0, scale, Rotation::R0)
            .unwrap();
        let area = (hit.width * scale) * (hit.height * scale);
        let tinted = tinted_pixels(&page, hit, scale) as f64;
        assert!(
            tinted > area * 0.5,
            "/Rotate {}: only {tinted} of {area} pixels under the hit are highlighted",
            rotation.degrees()
        );

        std::fs::remove_file(rotated).unwrap();
        std::fs::remove_file(target).unwrap();
    }
}

#[test]
fn the_chosen_colour_is_written_and_rendered() {
    let target = temp_target("colour");
    let _ = std::fs::remove_file(&target);

    let green = pdf_core::Rgb::new(0x66, 0xdd, 0x66);
    let markup = Markup { color: green, ..sample_highlight() };
    save_with_edits(&corpus("text.pdf"), &target, &Edits { markups: vec![markup], ..Edits::default() }).unwrap();

    // /C carries the colour as DeviceRGB components.
    let written = Document::load(&target).unwrap();
    let page = written.get_dictionary(written.get_pages()[&1]).unwrap();
    let annots = page.get(b"Annots").unwrap().as_array().unwrap();
    let annotation = written.get_dictionary(annots[0].as_reference().unwrap()).unwrap();
    let color: Vec<f32> = annotation
        .get(b"C")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_float().unwrap())
        .collect();
    for (actual, expected) in color.iter().zip(green.components()) {
        assert!((actual - expected).abs() < 0.001, "{color:?}");
    }

    // And Poppler paints it green, not the old fixed yellow: sample an
    // ink-free spot of the highlighted band, left of the text.
    let scale = 4.0;
    let rendered = PopplerDocument::open(&target)
        .unwrap()
        .render_page(0, scale, Rotation::R0)
        .unwrap();
    let (x, y) = ((21.0 * scale) as u32, (30.0 * scale) as u32);
    let offset = ((y * rendered.width + x) * 4) as usize;
    let [red, green_channel, blue] = [0, 1, 2].map(|channel| rendered.pixels[offset + channel]);
    assert!(
        green_channel > red && green_channel > blue && red < 200,
        "expected a green tint, got ({red}, {green_channel}, {blue})"
    );

    std::fs::remove_file(target).unwrap();
}

#[test]
fn a_highlight_multiplies_with_the_text_and_leaves_older_ones_alone() {
    let first = temp_target("multiply-first");
    let second = temp_target("multiply-second");
    save_with_edits(&corpus("text.pdf"), &first, &Edits { markups: vec![sample_highlight()], ..Edits::default() }).unwrap();
    // As another program may have written it: with no look of its own.
    let mut older = Document::load(&first).unwrap();
    let id = |document: &Document, index: usize| {
        let page = document.get_dictionary(document.get_pages()[&1]).unwrap();
        page.get(b"Annots").unwrap().as_array().unwrap()[index].as_reference().unwrap()
    };
    let older_id = id(&older, 0);
    older.get_dictionary_mut(older_id).unwrap().remove(b"AP");
    older.save(&first).unwrap();
    let before = Document::load(&first).unwrap().get_dictionary(older_id).unwrap().clone();

    let below = Markup {
        rects: vec![PageRect { x: 20.0, y: 60.0, width: 70.0, height: 12.0 }],
        ..sample_highlight()
    };
    save_with_edits(&first, &second, &Edits { markups: vec![below], ..Edits::default() }).unwrap();
    let written = Document::load(&second).unwrap();
    assert_eq!(written.get_dictionary(id(&written, 0)).unwrap(), &before);

    // The new one says how it blends.
    let appearance = written.get_dictionary(id(&written, 1)).unwrap().get(b"AP").unwrap().as_dict().unwrap();
    let form = written.get_object(appearance.get(b"N").unwrap().as_reference().unwrap()).unwrap();
    let resources = form.as_stream().unwrap().dict.get(b"Resources").unwrap().as_dict().unwrap();
    let states = resources.get(b"ExtGState").unwrap().as_dict().unwrap();
    let state = states.get(b"Multiply").unwrap().as_dict().unwrap();
    assert_eq!(state.get(b"BM").unwrap().as_name().unwrap(), b"Multiply");

    // Highlighted text is as black as it was, on paper of the full colour.
    let target = temp_target("multiply-text");
    let hit = PopplerDocument::open(&corpus("text.pdf")).unwrap().find_text(0, "hello").unwrap()[0];
    let over = Markup { rects: vec![hit], ..sample_highlight() };
    save_with_edits(&corpus("text.pdf"), &target, &Edits { markups: vec![over], ..Edits::default() }).unwrap();
    let page = PopplerDocument::open(&target).unwrap().render_page(0, 4.0, Rotation::R0).unwrap();
    let pixels: Vec<&[u8]> = page.pixels.chunks_exact(4).collect();
    assert!(pixels.iter().any(|pixel| pixel[..3] == [0xff, 0xe6, 0x00]));
    assert!(pixels.iter().any(|pixel| pixel[..3] == [0, 0, 0]));

    for file in [first, second, target] {
        std::fs::remove_file(file).unwrap();
    }
}

/// Counts the rows of `rect` (page points at `scale`) holding at least one
/// pixel that is clearly red — the colour the line markups below are made in.
/// Returns `(rows in the upper half, rows in the lower half)`.
fn red_rows(page: &pdf_core::RenderedPage, rect: PageRect, scale: f64) -> (usize, usize) {
    let x0 = (rect.x * scale) as u32;
    let x1 = ((rect.x + rect.width) * scale) as u32;
    // A little slack below: viewers draw the underline on the quad's edge.
    let y0 = (rect.y * scale) as u32;
    let y1 = (((rect.y + rect.height) * scale) as u32 + 4).min(page.height);
    let middle = (y0 + y1) / 2;
    let (mut upper, mut lower) = (0, 0);
    for y in y0..y1 {
        let red = (x0..x1).any(|x| {
            let offset = ((y * page.width + x) * 4) as usize;
            page.pixels[offset] > 180 && page.pixels[offset + 1] < 110 && page.pixels[offset + 2] < 110
        });
        if red && y < middle {
            upper += 1;
        } else if red {
            lower += 1;
        }
    }
    (upper, lower)
}

#[test]
fn underline_and_strike_out_are_written_as_their_own_subtypes_and_drawn_as_lines() {
    let red = pdf_core::Rgb::new(0xe5, 0x39, 0x35);
    for (kind, subtype) in [
        (pdf_core::MarkupKind::Underline, b"Underline".as_slice()),
        (pdf_core::MarkupKind::StrikeOut, b"StrikeOut".as_slice()),
    ] {
        let target = temp_target(&format!("line-{}", String::from_utf8_lossy(subtype)));
        let _ = std::fs::remove_file(&target);

        let markup = Markup { kind, color: red, ..sample_highlight() };
        let rect = markup.rects[0];
        save_with_edits(&corpus("text.pdf"), &target, &Edits { markups: vec![markup], ..Edits::default() }).unwrap();

        // Same geometry as a highlight, only the subtype differs.
        let written = Document::load(&target).unwrap();
        let page = written.get_dictionary(written.get_pages()[&1]).unwrap();
        let annots = page.get(b"Annots").unwrap().as_array().unwrap();
        let annotation = written.get_dictionary(annots[0].as_reference().unwrap()).unwrap();
        assert_eq!(annotation.get(b"Subtype").unwrap().as_name().unwrap(), subtype);
        assert_eq!(annotation.get(b"QuadPoints").unwrap().as_array().unwrap().len(), 8);

        // Poppler draws a thin line, not a band: a few red rows only, and in
        // the half of the rect the kind belongs to.
        let scale = 4.0;
        let rendered = PopplerDocument::open(&target)
            .unwrap()
            .render_page(0, scale, Rotation::R0)
            .unwrap();
        let (upper, lower) = red_rows(&rendered, rect, scale);
        let rows = (rect.height * scale) as usize;
        assert!(upper + lower > 0, "{kind:?}: nothing was drawn");
        assert!(upper + lower < rows / 2, "{kind:?}: {upper}+{lower} red rows of {rows} is a band, not a line");
        if kind == pdf_core::MarkupKind::Underline {
            assert_eq!(upper, 0, "{kind:?}: the line belongs under the text");
        }

        std::fs::remove_file(target).unwrap();
    }
}
