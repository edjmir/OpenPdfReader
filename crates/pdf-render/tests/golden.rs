//! Pages must look like their reference images. Nothing here writes one: see
//! `docs/REFERENCE_IMAGES.md`.

#[path = "../../../tests/support/golden.rs"]
#[allow(dead_code)]
mod golden;

use std::path::{Path, PathBuf};

use golden::{cases, difference, drawn, references, Versions};
use pdf_core::Rotation;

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

/// The tolerance must not hide faults: one letter of a page, half a pixel away.
#[test]
fn a_letter_moved_half_a_pixel_is_noticed() {
    with_own_fonts("a_letter_moved_half_a_pixel_is_noticed", || {
        let bytes = std::fs::read(golden::page("fonts.pdf")).unwrap();
        let (still, moved): (&[u8], &[u8]) = (b"(Ham) 000 (b) 000 (", b"(Ham) -34 (b) 034 (");
        let at = bytes.windows(still.len()).position(|window| window == still).unwrap();
        let mut changed = bytes.clone();
        changed[at..at + moved.len()].copy_from_slice(moved);
        let copy = std::env::temp_dir().join(format!("openpdfreader-golden-{}.pdf", std::process::id()));
        std::fs::write(&copy, changed).unwrap();
        let after = drawn(&copy, 0, Rotation::R0);
        std::fs::remove_file(&copy).unwrap();

        let before = drawn(&golden::page("fonts.pdf"), 0, Rotation::R0);
        assert!(difference(&before, &before).is_none());
        println!("{}", difference(&before, &after).expect("the moved letter is noticed").said);
    });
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
