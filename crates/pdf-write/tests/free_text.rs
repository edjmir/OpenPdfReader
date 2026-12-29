//! Round-trip tests for free-text boxes: lopdf writes the annotation and its
//! appearance stream, lopdf re-reads the structure, and Poppler must draw
//! the text where the box was placed — on turned pages too.

use std::path::{Path, PathBuf};

use lopdf::Document;
use pdf_core::{
    FontStyle, FreeText, PageRect, PageRotation, PdfDocument, RenderedPage, Rgb, Rotation, TextLook, TextRun,
};
use pdf_render::PopplerDocument;
use pdf_write::{installed_fonts, list_annotations, save_with_edits, Change, Edits, TextFace, TextLayout, WriteError};

fn corpus(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus")
        .join(name)
}

fn temp_target(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("openpdfreader-free-text-test-{name}.pdf"))
}

const RED: Rgb = Rgb::new(0xe5, 0x39, 0x35);

/// Plain Helvetica in red.
fn red() -> TextLook {
    TextLook { color: RED, ..TextLook::default() }
}

/// The whole of `text` in one look.
fn all(text: &str, look: TextLook) -> Vec<TextRun> {
    vec![TextRun { len: text.len(), look }]
}

fn sample_in(text: &str, look: TextLook) -> FreeText {
    FreeText { runs: all(text, look), ..sample(text) }
}

/// A red box in the empty lower-right of the 200x100pt text.pdf page.
fn sample(text: &str) -> FreeText {
    FreeText {
        page: 0,
        rect: PageRect { x: 100.0, y: 60.0, width: 90.0, height: 30.0 },
        text: text.to_owned(),
        runs: all(text, red()),
        font_size: 10.0,
        rotation: Rotation::R0,
    }
}

/// Bounding box `(x0, y0, x1, y1)`, in page points, of the clearly red
/// pixels of `page` rendered at `scale` — the box's ink.
fn red_ink(page: &RenderedPage, scale: f64) -> Option<(f64, f64, f64, f64)> {
    let mut bounds: Option<(u32, u32, u32, u32)> = None;
    for y in 0..page.height {
        for x in 0..page.width {
            let offset = ((y * page.width + x) * 4) as usize;
            let [red, green, blue] = [0, 1, 2].map(|channel| page.pixels[offset + channel]);
            if red > 170 && green < 120 && blue < 120 {
                bounds = Some(match bounds {
                    None => (x, y, x, y),
                    Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
                });
            }
        }
    }
    bounds.map(|(x0, y0, x1, y1)| {
        (
            f64::from(x0) / scale,
            f64::from(y0) / scale,
            f64::from(x1 + 1) / scale,
            f64::from(y1 + 1) / scale,
        )
    })
}

fn render(path: &Path, scale: f64) -> RenderedPage {
    PopplerDocument::open(path)
        .unwrap()
        .render_page(0, scale, Rotation::R0)
        .unwrap()
}

fn first_annotation(path: &Path) -> (Document, lopdf::Dictionary) {
    let written = Document::load(path).unwrap();
    let page = written.get_dictionary(written.get_pages()[&1]).unwrap();
    let annots = page.get(b"Annots").unwrap().as_array().unwrap();
    assert_eq!(annots.len(), 1);
    let annotation = written
        .get_dictionary(annots[0].as_reference().unwrap())
        .unwrap()
        .clone();
    (written, annotation)
}

#[test]
fn writes_a_free_text_annotation_with_its_appearance_stream() {
    let target = temp_target("structure");
    let _ = std::fs::remove_file(&target);
    save_with_edits(&corpus("text.pdf"), &target, &Edits { free_texts: vec![sample("Señor “X”")], ..Edits::default() }).unwrap();

    let (written, annotation) = first_annotation(&target);
    assert_eq!(annotation.get(b"Subtype").unwrap().as_name().unwrap(), b"FreeText");
    // Flipped onto the 100pt-high page: top 60 → 40, bottom 90 → 10.
    let rect: Vec<f32> = annotation
        .get(b"Rect")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_float().unwrap())
        .collect();
    assert_eq!(rect, [100.0, 10.0, 190.0, 40.0]);
    // /Contents is the text itself (UTF-16BE), for search and accessibility.
    let contents = annotation.get(b"Contents").unwrap().as_str().unwrap();
    let units: Vec<u16> = contents[2..]
        .chunks_exact(2)
        .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
        .collect();
    assert_eq!(String::from_utf16(&units).unwrap(), "Señor “X”");
    assert!(annotation.get(b"DA").is_ok());

    // The appearance stream draws it in WinAnsi bytes: ñ is one byte (F1),
    // the curly quotes are 93/94 — not UTF-8 sequences.
    let appearance = annotation.get(b"AP").unwrap().as_dict().unwrap();
    let stream = written
        .get_object(appearance.get(b"N").unwrap().as_reference().unwrap())
        .unwrap()
        .as_stream()
        .unwrap();
    let content = stream.decompressed_content().unwrap_or_else(|_| stream.content.clone());
    let needle = b"(Se\xF1or \x93X\x94) Tj";
    assert!(
        content.windows(needle.len()).any(|window| window == needle),
        "{}",
        String::from_utf8_lossy(&content)
    );
    assert_eq!(stream.dict.get(b"Subtype").unwrap().as_name().unwrap(), b"Form");

    std::fs::remove_file(target).unwrap();
}

#[test]
fn poppler_draws_the_text_inside_the_box_in_its_colour() {
    let target = temp_target("render");
    let _ = std::fs::remove_file(&target);
    let free_text = sample("Hello");
    let rect = free_text.rect;
    save_with_edits(&corpus("text.pdf"), &target, &Edits { free_texts: vec![free_text], ..Edits::default() }).unwrap();

    // Nothing red on the page before; afterwards, red ink inside the box,
    // starting at its padded top-left, as one horizontal line.
    assert!(red_ink(&render(&corpus("text.pdf"), 4.0), 4.0).is_none());
    let (x0, y0, x1, y1) = red_ink(&render(&target, 4.0), 4.0).expect("the text is drawn");
    assert!(x0 >= rect.x && x1 <= rect.x + rect.width, "x {x0}..{x1}");
    assert!(y0 >= rect.y && y1 <= rect.y + rect.height, "y {y0}..{y1}");
    assert!(x0 < rect.x + 6.0 && y0 < rect.y + 8.0, "anchored top-left: {x0},{y0}");
    // "Hello" at 10pt is 22.78pt wide and about a cap-height tall.
    assert!((x1 - x0 - 22.78).abs() < 3.0, "width {}", x1 - x0);
    assert!(y1 - y0 < 10.0, "height {}", y1 - y0);
    // The page's own text is untouched.
    assert_eq!(PopplerDocument::open(&target).unwrap().find_text(0, "hello").unwrap().len(), 2);

    std::fs::remove_file(target).unwrap();
}

#[test]
fn long_text_wraps_onto_several_lines_inside_the_box() {
    let target = temp_target("wrap");
    let _ = std::fs::remove_file(&target);
    let mut free_text = sample("Hello Hello Hello Hello Hello Hello");
    free_text.rect.height = 38.0;
    let rect = free_text.rect;
    // The layout the app previews is the layout that is written.
    let layout = TextLayout::new(&free_text.text, &free_text.runs, free_text.font_size, rect.width, |look| {
        TextFace::built_in(look.style)
    });
    let lines: Vec<&str> =
        layout.lines.iter().map(|line| free_text.text[line.range.clone()].trim_end()).collect();
    assert_eq!(lines, ["Hello Hello Hello", "Hello Hello Hello"]);
    save_with_edits(&corpus("text.pdf"), &target, &Edits { free_texts: vec![free_text], ..Edits::default() }).unwrap();

    let (x0, y0, x1, y1) = red_ink(&render(&target, 4.0), 4.0).unwrap();
    assert!(x1 <= rect.x + rect.width && x0 >= rect.x);
    // Two lines: taller than one, and the second sits one leading lower.
    assert!(y1 - y0 > 12.0 && y1 - y0 < 24.0, "height {}", y1 - y0);
    assert!(y1 <= rect.y + rect.height);

    std::fs::remove_file(target).unwrap();
}

#[test]
fn the_text_reads_upright_on_a_turned_page_and_in_a_turned_view() {
    // Three ways a box ends up on a page that is displayed sideways: the
    // page was already turned on disk, the view was turned when the box was
    // made (and is saved along with it), or both.
    for (stored, view) in [
        (Rotation::R90, Rotation::R0),
        (Rotation::R0, Rotation::R90),
        (Rotation::R270, Rotation::R180),
        (Rotation::R180, Rotation::R0),
    ] {
        let label = format!("{}-{}", stored.degrees(), view.degrees());
        let source = temp_target(&format!("turned-source-{label}"));
        let target = temp_target(&format!("turned-{label}"));
        let _ = std::fs::remove_file(&source);
        let _ = std::fs::remove_file(&target);
        save_with_edits(&corpus("text.pdf"), &source, &Edits { rotations: vec![PageRotation { page: 0, rotation: stored }], ..Edits::default() }).unwrap();

        // The box as the user drew it in the final view: 60 wide, 24 tall,
        // near the view's top-left corner.
        let in_view = PageRect { x: 12.0, y: 14.0, width: 60.0, height: 24.0 };
        // Its rect is stored in the page's on-disk display space, i.e.
        // with the pending view rotation taken back out.
        let stored_size = stored.apply_to_size((200.0, 100.0));
        let (ax, ay) = view.unapply_to_point((in_view.x, in_view.y), stored_size);
        let (bx, by) = view.unapply_to_point(
            (in_view.x + in_view.width, in_view.y + in_view.height),
            stored_size,
        );
        let free_text = FreeText {
            page: 0,
            rect: PageRect {
                x: ax.min(bx),
                y: ay.min(by),
                width: (ax - bx).abs(),
                height: (ay - by).abs(),
            },
            text: "Hello".to_owned(),
            runs: all("Hello", red()),
        font_size: 10.0,
            rotation: view,
        };
        save_with_edits(&source, &target, &Edits { free_texts: vec![free_text], rotations: vec![PageRotation { page: 0, rotation: view }], ..Edits::default() }).unwrap();

        let (x0, y0, x1, y1) = red_ink(&render(&target, 4.0), 4.0)
            .unwrap_or_else(|| panic!("{label}: nothing drawn"));
        assert!(
            x0 >= in_view.x && x1 <= in_view.x + in_view.width
                && y0 >= in_view.y && y1 <= in_view.y + in_view.height,
            "{label}: ink {x0},{y0}..{x1},{y1} left the box"
        );
        // Upright: one line, wider than tall, starting at the top-left.
        assert!((x1 - x0) > 2.0 * (y1 - y0), "{label}: ink {}x{} is not a horizontal line", x1 - x0, y1 - y0);
        assert!(x0 < in_view.x + 6.0 && y0 < in_view.y + 8.0, "{label}: starts at {x0},{y0}");

        std::fs::remove_file(source).unwrap();
        std::fs::remove_file(target).unwrap();
    }
}

#[test]
fn text_the_box_cannot_draw_fails_and_leaves_no_target_behind() {
    let target = temp_target("unsupported");
    let _ = std::fs::remove_file(&target);
    let result = save_with_edits(&corpus("text.pdf"), &target, &Edits { free_texts: vec![sample("Ωmega")], ..Edits::default() });
    assert!(matches!(result, Err(WriteError::NotIncluded(Change::TextBox(_)))));
    assert!(!target.exists());

    let mut out_of_bounds = sample("x");
    out_of_bounds.page = 9;
    let result = save_with_edits(&corpus("text.pdf"), &target, &Edits { free_texts: vec![out_of_bounds], ..Edits::default() });
    assert!(matches!(result, Err(WriteError::PageOutOfBounds(9))));
    assert!(!target.exists());
}

/// Greek, Cyrillic and accents: only an installed font can draw all of it.
const FOREIGN: &str = "Ωμέγα Жук ñ";

/// Installed families that can draw [`FOREIGN`]; tests needing one skip on a
/// machine without them.
fn fonts_for_foreign_text() -> Vec<String> {
    let fonts: Vec<String> = installed_fonts()
        .iter()
        .filter(|font| TextFace::load(font, FontStyle::default()).is_some_and(|face| face.supports(FOREIGN)))
        .map(|font| font.family.clone())
        .take(3)
        .collect();
    if fonts.len() < 2 {
        eprintln!("skipped: fewer than two suitable fonts installed");
    }
    fonts
}

#[test]
fn a_box_in_an_installed_font_draws_text_helvetica_cannot() {
    let Some(family) = fonts_for_foreign_text().into_iter().next() else { return };
    let target = temp_target("installed");
    let _ = std::fs::remove_file(&target);
    let free_text = sample_in(FOREIGN, TextLook { font: Some(family.clone()), ..red() });
    save_with_edits(&corpus("text.pdf"), &target, &Edits { free_texts: vec![free_text.clone()], ..Edits::default() })
        .unwrap();

    // Real glyphs, inside the box: a blank or .notdef font would not span it.
    let (x0, y0, x1, y1) = red_ink(&render(&target, 4.0), 4.0).unwrap();
    assert!(x0 >= 100.0 && x1 <= 190.0 && y0 >= 60.0 && y1 <= 90.0, "{x0} {y0} {x1} {y1}");
    assert!(x1 - x0 > 30.0, "{x0}..{x1}");

    // The font is a compressed subset, not the whole file.
    let size = std::fs::metadata(&target).unwrap().len();
    let plain = std::fs::metadata(corpus("text.pdf")).unwrap().len();
    assert!(size - plain < 40_000, "grew by {} bytes", size - plain);

    // Read back, it says and looks the same — and written again it renders
    // pixel for pixel alike, so moving it later changes nothing.
    let listed = list_annotations(&target, None).unwrap();
    let content = listed[0].free_text.clone().unwrap();
    assert_eq!((content.text.as_str(), &content.runs), (FOREIGN, &free_text.runs));
    let again = temp_target("installed-again");
    let _ = std::fs::remove_file(&again);
    let rewritten = FreeText {
        text: content.text,
        runs: content.runs,
        font_size: content.font_size,
        ..free_text
    };
    let edits = Edits {
        deleted_annotations: vec![listed[0].id],
        free_texts: vec![rewritten],
        ..Edits::default()
    };
    save_with_edits(&target, &again, &edits).unwrap();
    assert_eq!(render(&target, 2.0).pixels, render(&again, 2.0).pixels);
    std::fs::remove_file(target).unwrap();
    std::fs::remove_file(again).unwrap();
}

#[test]
fn each_font_is_embedded_once_and_boxes_keep_their_own() {
    let fonts = fonts_for_foreign_text();
    let [first, second, ..] = fonts.as_slice() else { return };
    let target = temp_target("several-fonts");
    let _ = std::fs::remove_file(&target);
    let at = |y: f64, font: Option<&String>, text: &str| FreeText {
        rect: PageRect { x: 100.0, y, width: 90.0, height: 16.0 },
        ..sample_in(text, TextLook { font: font.cloned(), ..red() })
    };
    let free_texts = vec![
        at(5.0, Some(first), "Ωμέγα"),
        at(25.0, Some(second), "Ωμέγα"),
        at(45.0, Some(first), "Жук"),
        at(65.0, None, "plain"),
    ];
    save_with_edits(&corpus("text.pdf"), &target, &Edits { free_texts, ..Edits::default() }).unwrap();

    let written = Document::load(&target).unwrap();
    let programs = written
        .objects
        .values()
        .filter_map(|object| object.as_dict().ok())
        .filter(|dictionary| dictionary.has(b"FontFile2"))
        .count();
    assert_eq!(programs, 2);
    let families: Vec<Option<String>> = list_annotations(&target, None)
        .unwrap()
        .into_iter()
        .filter_map(|annotation| annotation.free_text)
        .map(|content| content.runs[0].look.font.clone())
        .collect();
    assert_eq!(families, [Some(first.clone()), Some(second.clone()), Some(first.clone()), None]);
    std::fs::remove_file(target).unwrap();
}

#[test]
fn a_font_that_is_not_installed_fails_the_save_instead_of_changing_the_text() {
    let target = temp_target("no-such-font");
    let _ = std::fs::remove_file(&target);
    let free_text = sample_in("hello", TextLook { font: Some("No Such Family 42".to_owned()), ..red() });
    let result = save_with_edits(&corpus("text.pdf"), &target, &Edits { free_texts: vec![free_text], ..Edits::default() });
    assert!(matches!(result, Err(WriteError::NotIncluded(Change::TextBox(_)))));
    assert!(!target.exists());
}

const STYLES: [FontStyle; 4] = [
    FontStyle { bold: false, italic: false },
    FontStyle { bold: true, italic: false },
    FontStyle { bold: false, italic: true },
    FontStyle { bold: true, italic: true },
];

/// How much red there is: a bold face lays down clearly more than its regular.
fn red_amount(page: &RenderedPage) -> usize {
    page.pixels.chunks(4).filter(|pixel| pixel[0] > 170 && pixel[1] < 120 && pixel[2] < 120).count()
}

/// Writes one box per style, and checks that each draws differently, reads
/// back as what it is and renders alike when written again.
fn check_styles(name: &str, font: Option<&str>, styles: &[FontStyle]) {
    let drawn: Vec<RenderedPage> = styles
        .iter()
        .enumerate()
        .map(|(index, &style)| {
            let target = temp_target(&format!("style-{name}-{index}"));
            let again = temp_target(&format!("style-{name}-{index}-again"));
            let _ = std::fs::remove_file(&target);
            let _ = std::fs::remove_file(&again);
            let free_text = sample_in("Hamburg nn", TextLook { font: font.map(str::to_owned), style, ..red() });
            let edits = Edits { free_texts: vec![free_text.clone()], ..Edits::default() };
            save_with_edits(&corpus("text.pdf"), &target, &edits).unwrap();

            let listed = list_annotations(&target, None).unwrap();
            let content = listed[0].free_text.clone().unwrap();
            assert_eq!(content.runs, free_text.runs, "{name}");
            let edits = Edits {
                deleted_annotations: vec![listed[0].id],
                free_texts: vec![FreeText { runs: content.runs, ..free_text }],
                ..Edits::default()
            };
            save_with_edits(&target, &again, &edits).unwrap();
            let page = render(&target, 4.0);
            assert_eq!(page.pixels, render(&again, 4.0).pixels, "{name} {style:?}");
            std::fs::remove_file(target).unwrap();
            std::fs::remove_file(again).unwrap();
            page
        })
        .collect();
    for (index, page) in drawn.iter().enumerate() {
        for other in &drawn[..index] {
            assert_ne!(page.pixels, other.pixels, "{name}: two styles look the same");
        }
    }
    for (style, page) in styles.iter().zip(&drawn).filter(|(style, _)| style.bold) {
        let light = styles.iter().position(|other| other.italic == style.italic && !other.bold);
        if let Some(light) = light {
            let (bold, light) = (red_amount(page), red_amount(&drawn[light]));
            assert!(bold * 10 > light * 11, "{name} {style:?}: {bold} against {light}");
        }
    }
}

#[test]
fn helvetica_comes_in_four_styles() {
    check_styles("helvetica", None, &STYLES);
}

#[test]
fn installed_families_draw_with_their_own_bold_and_italic() {
    // One family with separate files and one variable, when present: their
    // bolds are embedded in different ways.
    let mut checked = 0;
    for family in ["Liberation Sans", "Noto Sans", "Adwaita Sans", "DejaVu Sans"] {
        let fonts = installed_fonts();
        let Some(font) = fonts.iter().find(|font| font.family == family) else { continue };
        let styles: Vec<FontStyle> =
            STYLES.into_iter().filter(|&style| TextFace::load(font, style).is_some()).collect();
        check_styles(&family.replace(' ', "-"), Some(family), &styles);
        checked += 1;
    }
    if checked == 0 {
        eprintln!("skipped: none of the families is installed");
    }
}

#[test]
fn words_in_one_box_can_look_different_and_survive_a_rewrite() {
    const BLUE: Rgb = Rgb::new(0x1e, 0x6f, 0xe0);
    let target = temp_target("runs");
    let again = temp_target("runs-again");
    let _ = std::fs::remove_file(&target);
    let _ = std::fs::remove_file(&again);
    let bold = TextLook { style: FontStyle { bold: true, italic: false }, ..red() };
    let blue = TextLook { color: BLUE, underline: true, ..TextLook::default() };
    // The line break belongs to the bold run, and "ñ" is two bytes long.
    let free_text = FreeText {
        runs: vec![
            TextRun { len: 5, look: red() },
            TextRun { len: 5, look: bold },
            TextRun { len: 5, look: blue },
        ],
        ..sample("uno <dos>\nañil")
    };
    let edits = Edits { free_texts: vec![free_text.clone()], ..Edits::default() };
    save_with_edits(&corpus("text.pdf"), &target, &edits).unwrap();

    let listed = list_annotations(&target, None).unwrap();
    let content = listed[0].free_text.clone().unwrap();
    assert_eq!((&content.text, &content.runs), (&free_text.text, &free_text.runs));
    let edits = Edits {
        deleted_annotations: vec![listed[0].id],
        free_texts: vec![FreeText { runs: content.runs, text: content.text, ..free_text }],
        ..Edits::default()
    };
    save_with_edits(&target, &again, &edits).unwrap();
    let page = render(&target, 4.0);
    assert_eq!(page.pixels, render(&again, 4.0).pixels);

    // Red on the first line only; blue on the second.
    let (_, y0, _, y1) = red_ink(&page, 4.0).unwrap();
    assert!(y0 > 60.0 && y1 < 75.5, "{y0}..{y1}");
    let blue_rows: Vec<u32> = (0..page.height)
        .filter(|y| {
            (0..page.width).any(|x| {
                let offset = ((y * page.width + x) * 4) as usize;
                page.pixels[offset] < 90 && page.pixels[offset + 2] > 190
            })
        })
        .collect();
    assert!(f64::from(blue_rows[0]) / 4.0 > 74.0, "{blue_rows:?}");
    std::fs::remove_file(target).unwrap();
    std::fs::remove_file(again).unwrap();
}

#[test]
fn an_underline_runs_under_the_whole_piece_spaces_included() {
    let target = temp_target("underline");
    let _ = std::fs::remove_file(&target);
    let look = TextLook { underline: true, ..red() };
    let edits = Edits { free_texts: vec![sample_in("mm mm", look)], ..Edits::default() };
    save_with_edits(&corpus("text.pdf"), &target, &edits).unwrap();
    // "mm mm" has nothing below the baseline, so the lowest red is the line.
    let page = render(&target, 8.0);
    let red_in_row = |y: u32| {
        (0..page.width)
            .filter(|x| {
                let offset = ((y * page.width + x) * 4) as usize;
                page.pixels[offset] > 170 && page.pixels[offset + 1] < 120
            })
            .count()
    };
    let widest = (0..page.height).map(red_in_row).max().unwrap();
    // 4 × 8.33 + 2.78 points, unbroken: letters alone never fill a row.
    assert!((widest as f64 / 8.0 - 36.1).abs() < 0.5, "{widest}");
    let listed = list_annotations(&target, None).unwrap();
    assert!(listed[0].free_text.as_ref().unwrap().runs[0].look.underline);
    std::fs::remove_file(target).unwrap();
}

#[test]
fn looks_that_do_not_cover_the_text_fail_the_save() {
    let target = temp_target("bad-runs");
    let _ = std::fs::remove_file(&target);
    for runs in [vec![], all("he", red())] {
        let free_text = FreeText { runs, ..sample("hello") };
        let edits = Edits { free_texts: vec![free_text], ..Edits::default() };
        let result = save_with_edits(&corpus("text.pdf"), &target, &edits);
        assert!(matches!(result, Err(WriteError::NotIncluded(Change::TextBox(_)))));
    }
    assert!(!target.exists());
}
