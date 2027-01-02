//! Pages must look like their reference images. Nothing here writes one: see
//! `docs/REFERENCE_IMAGES.md`.

#[path = "../../../tests/support/golden.rs"]
#[allow(dead_code)]
mod golden;

use std::path::{Path, PathBuf};

use golden::{cases, difference, drawn, references, Versions};
use image::RgbImage;
use pdf_core::{Rgb, Rotation};

/// Runs `check` where only the fonts of the tests are seen. `test` is the name
/// of the test that calls this.
fn with_own_fonts(test: &str, check: impl Fn()) {
    let arguments = ["--exact", test, "--nocapture"].map(String::from);
    let Some(mut again) = golden::with_own_fonts(&arguments) else { return check() };
    let output = again.output().unwrap();
    let said = String::from_utf8_lossy(&output.stdout) + String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{said}");
    assert!(said.contains("1 passed"), "there is no test called {test}");
    println!("{said}");
}

/// Where what was drawn is left when it is not what was expected.
fn results() -> PathBuf {
    Path::new(env!("CARGO_TARGET_TMPDIR")).join("golden")
}

#[test]
fn pages_look_like_their_references() {
    with_own_fonts("pages_look_like_their_references", || {
        let (here, official) = (Versions::here(), Versions::official());
        println!("drawn with {here}");
        let apart = (here != official).then(|| here.folder()).filter(|folder| folder.is_dir());
        let _ = std::fs::remove_dir_all(results());

        let mut failed = Vec::new();
        for case in cases() {
            let file = format!("{}.png", case.reference);
            let expected = apart.as_ref().and_then(|folder| golden::read(&folder.join(&file)));
            let Some(expected) = expected.or_else(|| golden::read(&references().join(&file))) else {
                failed.push(format!("{}: there is no reference image tests/golden/{file}", case.name));
                continue;
            };
            let obtained = case.draw();
            let Some(difference) = difference(&expected, &obtained) else { continue };
            let folder = results().join(case.name);
            std::fs::create_dir_all(&folder).unwrap();
            golden::write(&folder.join("expected.png"), &expected);
            golden::write(&folder.join("obtained.png"), &obtained);
            if let Some(picture) = &difference.picture {
                golden::write(&folder.join("difference.png"), picture);
            }
            failed.push(format!("{}: {}\n    see {}", case.name, difference.said, folder.display()));
        }
        assert!(failed.is_empty(), "\n{}\n\n{}\n", headline(&here, &official, apart.is_some()), failed.join("\n"));
    });
}

/// Whether the fault is for sure of the program.
fn headline(here: &Versions, official: &Versions, apart: bool) -> String {
    let advice = "If the change is wanted: docs/REFERENCE_IMAGES.md";
    if here == official {
        format!("FAULT WITH THE OFFICIAL VERSION ({here}): pages are not drawn as before.\n{advice}")
    } else if apart {
        format!("FAULT WITH A VERSION THAT HAS ITS OWN REFERENCES ({here}): pages are not drawn as before.\n{advice}")
    } else {
        format!(
            "ANOTHER VERSION: the references are of {official},\nand this computer has {here}.\n\
             The change may come from there and not from the program: try with the official version."
        )
    }
}

#[test]
fn the_message_tells_another_version_from_a_fault() {
    let official = Versions::official();
    let other = Versions { poppler: "1.2.3".into(), ..official.clone() };
    assert!(headline(&official, &official, false).starts_with("FAULT WITH THE OFFICIAL VERSION"));
    assert!(headline(&other, &official, true).starts_with("FAULT WITH A VERSION THAT HAS ITS OWN"));
    let said = headline(&other, &official, false);
    assert!(said.starts_with("ANOTHER VERSION") && said.contains("Poppler 1.2.3") && !said.contains("FAULT"));
}

/// One of the files made for the images with `from` changed to `to`, drawn.
/// They must be as long: the index of a PDF counts bytes.
fn changed(name: &str, from: &[u8], to: &[u8]) -> RgbImage {
    assert_eq!(from.len(), to.len());
    let mut bytes = std::fs::read(golden::page(name)).unwrap();
    let at = bytes.windows(from.len()).position(|window| window == from).unwrap();
    bytes[at..at + to.len()].copy_from_slice(to);
    let copy = std::env::temp_dir().join(format!("openpdfreader-golden-{}.pdf", std::process::id()));
    std::fs::write(&copy, bytes).unwrap();
    let drawn = drawn(&copy, 0, Rotation::R0);
    std::fs::remove_file(&copy).unwrap();
    drawn
}

/// Small faults that the comparison must notice, each in a page drawn again.
#[test]
fn small_faults_are_noticed() {
    with_own_fonts("small_faults_are_noticed", || {
        let noticed = |fault: &str, before: &RgbImage, after: &RgbImage| {
            let found = difference(before, after).unwrap_or_else(|| panic!("not noticed: {fault}"));
            println!("{fault}: {}", found.said);
        };
        let fonts = drawn(&golden::page("fonts.pdf"), 0, Rotation::R0);
        assert!(difference(&fonts, &fonts).is_none());
        noticed("a letter half a pixel away", &fonts, &changed("fonts.pdf", b"(Ham) 000 (b) 000 (", b"(Ham) -34 (b) 034 ("));
        noticed("a letter without its accent", &fonts, &changed("fonts.pdf", b"urgefonts \xe1", b"urgefonts a"));
        let drawing = drawn(&golden::page("drawing.pdf"), 0, Rotation::R0);
        noticed("no thin line", &drawing, &changed("drawing.pdf", b"190 110 l S", b"190 110 l n"));

        let mut darker = fonts.clone();
        darker.pixels_mut().for_each(|pixel| pixel.0 = pixel.0.map(|color| color.saturating_sub(5)));
        noticed("the whole page 5 of 255 darker", &fonts, &darker);

        let text = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/text.pdf");
        let marked = golden::drawn_with(&text, &golden::marks(golden::HIGHLIGHT));
        let Rgb { r, g, b } = golden::HIGHLIGHT;
        let lighter = golden::drawn_with(&text, &golden::marks(Rgb::new(r, g + 4, b + 4)));
        noticed("a highlight 4 of 255 lighter", &marked, &lighter);
    });
}

/// The pixels of each mark of ink that touches no other one.
fn marks_of_ink(picture: &RgbImage) -> Vec<Vec<(u32, u32)>> {
    let paper = image::Rgb([255; 3]);
    let mut seen = std::collections::HashSet::new();
    let mut marks = Vec::new();
    for (x, y, _) in picture.enumerate_pixels() {
        let (mut mark, mut next) = (Vec::new(), vec![(x, y)]);
        while let Some((x, y)) = next.pop() {
            if picture.get_pixel_checked(x, y).is_none_or(|pixel| *pixel == paper) || !seen.insert((x, y)) {
                continue;
            }
            mark.push((x, y));
            next.extend((y.saturating_sub(1)..=y + 1).flat_map(|y| (x.saturating_sub(1)..=x + 1).map(move |x| (x, y))));
        }
        if !mark.is_empty() {
            marks.push(mark);
        }
    }
    marks
}

/// The dots of the letters, the accents and the full stops: without any one of
/// them, the page is another one.
#[test]
fn every_small_mark_is_noticed_when_it_goes() {
    let mut smallest = usize::MAX;
    for name in ["embedded_truetype", "embedded_cff", "embedded_type1", "fonts"] {
        let whole = golden::read(&references().join(format!("{name}.png"))).unwrap();
        let small: Vec<_> = marks_of_ink(&whole).into_iter().filter(|mark| mark.len() <= 6).collect();
        println!("{name}: {} marks of 6 pixels or less", small.len());
        assert!(!small.is_empty(), "{name}");
        for mark in small {
            smallest = smallest.min(mark.len());
            // Only what is around it, or this would take many seconds.
            let (left, top) = (mark[0].0.saturating_sub(10), mark[0].1.saturating_sub(10));
            let around = image::imageops::crop_imm(&whole, left, top, 20, 20).to_image();
            let mut without = around.clone();
            mark.iter().for_each(|&(x, y)| without.put_pixel(x - left, y - top, image::Rgb([255; 3])));
            assert!(difference(&around, &around).is_none());
            assert!(difference(&around, &without).is_some(), "{name}: {mark:?}");
        }
    }
    assert_eq!(smallest, 4);
}

#[test]
fn every_reference_is_used() {
    assert_eq!(golden::left_over(&references()), Vec::<PathBuf>::new());
    for entry in std::fs::read_dir(references()).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            assert_ne!(path, Versions::official().folder(), "the official images go in tests/golden/ itself");
            assert_eq!(golden::left_over(&path), Vec::<PathBuf>::new());
        }
    }
}
