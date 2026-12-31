//! The font of a new word that has a letter theirs lacks (`letters_*.pdf` of
//! `tests/corpus/generate_typeset.py`: no font there has a "g").

use std::path::{Path, PathBuf};

use pdf_core::{PageRect, PdfDocument, Rotation, TextEdit};
use pdf_render::PopplerDocument;
use pdf_write::{review_text_edit, save_with_edits, Edits, TextEditability};

const SCALE: f64 = 8.0;
/// The word that changes in each line, and its style.
const WORDS: [(&str, &str); 6] =
    [("mina", "title"), ("luna", "regular"), ("rama", "bold"), ("mira", "italic"), ("sala", "sans"), ("lima", "mono")];

fn corpus(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus").join(name)
}

fn installed(family: &str) -> bool {
    let found = std::process::Command::new("fc-list").arg(family).output();
    found.is_ok_and(|found| !found.stdout.is_empty())
}

/// A file that goes away.
struct Temporary(PathBuf);

impl Temporary {
    fn new(name: &str) -> Self {
        Self(std::env::temp_dir().join(format!("openpdfreader-fonts-{}-{name}.pdf", std::process::id())))
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn change(original: &str, replacement: &str) -> TextEdit {
    TextEdit {
        original: original.to_owned(),
        replacement: replacement.to_owned(),
        allow_fallback_font: true,
        ..TextEdit::default()
    }
}

fn save(source: &Path, name: &str, text_edits: Vec<TextEdit>) -> Temporary {
    let target = Temporary::new(name);
    save_with_edits(source, &target.0, &Edits { text_edits, ..Edits::default() }).unwrap();
    target
}

fn place(document: &PopplerDocument, word: &str) -> PageRect {
    let found = document.find_text(0, word).unwrap();
    assert_eq!(found.len(), 1, "{word}");
    found[0]
}

/// How much ink there is in `area`, and between which rows.
fn ink(document: &PopplerDocument, area: PageRect) -> (f64, usize, usize) {
    let picture = document.render_region(0, area, SCALE, Rotation::R0).unwrap();
    let row = picture.width as usize * 4;
    let dark: Vec<f64> = picture
        .pixels
        .chunks_exact(row)
        .map(|row| row.chunks_exact(4).map(|pixel| 1.0 - f64::from(pixel[0]) / 255.0).sum())
        .collect();
    let first = dark.iter().position(|&ink| ink > 1.0).unwrap();
    let last = dark.iter().rposition(|&ink| ink > 1.0).unwrap();
    (dark.iter().sum(), first, last)
}

/// How the letters that were there already compare once the word has another font:
/// the ink (1 is the same), and how many pixels lower or higher they are.
fn compare(before: &PopplerDocument, after: &PopplerDocument, word: &str) -> (f64, usize) {
    // The "g" that follows goes below the line and starts where the word ended.
    let mut area = place(before, word);
    area.width -= 0.3;
    let (old, new) = (ink(before, area), ink(after, area));
    (new.0 / old.0, old.1.abs_diff(new.1).max(old.2.abs_diff(new.2)))
}

#[test]
fn a_missing_letter_leaves_the_word_as_thick_and_tall_as_the_rest() {
    if !installed("Latin Modern Roman") || !installed("Liberation Serif") {
        eprintln!("skipping: Latin Modern or Liberation is not installed");
        return;
    }
    for program in ["classic", "pdftex", "luatex", "xetex", "libreoffice"] {
        let source = corpus(&format!("letters_{program}.pdf"));
        let before = PopplerDocument::open(&source).unwrap();
        let edits: Vec<TextEdit> = WORDS.iter().map(|(word, _)| change(word, &format!("{word}g"))).collect();
        for (edit, (_, style)) in edits.iter().zip(WORDS) {
            let review = review_text_edit(&source, None, &[], edit);
            assert_eq!(review.verdict, TextEditability::OkWithFallbackFont, "{program}, {style}");
            let used = review.substitute.unwrap();
            assert!(used.missing == "g" && used.equal, "{program}, {style}");
            let kind = match style {
                "sans" => "Sans",
                "mono" => "Mono",
                _ if program == "libreoffice" => "Serif",
                _ => "Roman",
            };
            let maker = if program == "libreoffice" { "Liberation" } else { "Latin Modern" };
            assert_eq!(used.family, format!("{maker} {kind}"), "{program}, {style}");
        }
        let saved = save(&source, program, edits);
        let after = PopplerDocument::open(&saved.0).unwrap();
        for (word, style) in WORDS {
            assert_eq!(place(&after, &format!("{word}g")).x.round(), place(&before, word).x.round());
            let (ink, rows) = compare(&before, &after, word);
            // Two rows are a quarter of a point.
            assert!((ink - 1.0).abs() < 0.05 && rows <= 2, "{program}, {style}: ink {ink:.3}, {rows} rows");
        }
    }
}

/// The names of the fonts that are embedded, without their tags.
fn embedded(path: &Path) -> Vec<String> {
    let document = lopdf::Document::load(path).unwrap();
    let mut names: Vec<String> = document
        .objects
        .values()
        .filter_map(|object| object.as_dict().ok()?.get(b"FontName").ok()?.as_name().ok())
        .map(|name| String::from_utf8_lossy(name).split('+').next_back().unwrap_or_default().to_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn the_same_font_embedded_elsewhere_with_the_letter_is_used_first() {
    // The second document has the same Latin Modern, with a "g".
    for (program, again) in [("luatex", "lunag"), ("pdftex", "lunag")] {
        let both = Temporary::new(&format!("both-{program}"));
        let merge = Edits { merge_with: vec![corpus(&format!("typeset_{program}.pdf"))], ..Edits::default() };
        save_with_edits(&corpus(&format!("letters_{program}.pdf")), &both.0, &merge).unwrap();
        let edit = TextEdit { allow_fallback_font: false, ..change("luna", again) };
        let review = review_text_edit(&both.0, None, &[], &edit);
        assert_eq!((review.verdict, review.substitute), (TextEditability::Ok, None), "{program}");

        let saved = save(&both.0, &format!("again-{program}"), vec![edit]);
        assert_eq!(embedded(&saved.0), embedded(&both.0), "{program}: nothing else is embedded");
        let (before, after) = (PopplerDocument::open(&both.0).unwrap(), PopplerDocument::open(&saved.0).unwrap());
        assert_eq!(after.find_text(0, again).unwrap().len(), 1);
        let (ink, rows) = compare(&before, &after, "luna");
        assert!((ink - 1.0).abs() < 0.02 && rows == 0, "{program}: ink {ink:.3}, {rows} rows");
    }
}

#[test]
fn editing_again_after_saving_does_not_spoil_the_words_of_before() {
    let first = save(&corpus("letters_classic.pdf"), "first", vec![change("luna", "lunag")]);
    let word = PopplerDocument::open(&first.0).unwrap();
    // The same font again, with other letters, on the same page.
    let second = save(&first.0, "second", vec![change("tarde", "bodega")]);
    let after = PopplerDocument::open(&second.0).unwrap();
    assert_eq!(after.find_text(0, "bodega").unwrap().len(), 1);
    let area = place(&word, "lunag");
    assert_eq!(ink(&word, area), ink(&after, area));
}

/// Runs the test `name` again with fontconfig hiding the families that start so.
fn without(starts: &[&str], name: &str) {
    let list = std::process::Command::new("fc-list").arg("--format=%{family[0]}\n").output().unwrap();
    let list = String::from_utf8_lossy(&list.stdout).into_owned();
    let mut families: Vec<&str> = list.lines().filter(|family| starts.iter().any(|start| family.starts_with(start))).collect();
    families.sort_unstable();
    families.dedup();
    let settings = std::env::temp_dir().join(format!("openpdfreader-fonts-{}-{name}.conf", std::process::id()));
    let hidden: String = families
        .iter()
        .map(|family| format!("<pattern><patelt name=\"family\"><string>{family}</string></patelt></pattern>"))
        .collect();
    std::fs::write(&settings, format!(
        "<?xml version=\"1.0\"?><!DOCTYPE fontconfig SYSTEM \"fonts.dtd\"><fontconfig>\
         <include>/etc/fonts/fonts.conf</include>\
         <selectfont><rejectfont>{hidden}</rejectfont></selectfont></fontconfig>"
    ))
    .unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--ignored", "--nocapture"])
        .env("FONTCONFIG_FILE", &settings)
        .output()
        .unwrap();
    std::fs::remove_file(&settings).unwrap();
    let told = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success() && told.contains("1 passed"), "{told}{}", String::from_utf8_lossy(&output.stderr));
}

#[test]
fn without_latin_modern_the_most_alike_is_used() {
    without(&["Latin Modern", "LM ", "CMU ", "NewComputerModern", "NewCM"], "with_other_fonts");
}

#[test]
#[ignore = "run by `without_latin_modern_the_most_alike_is_used`, with its fonts"]
fn with_other_fonts() {
    assert!(!installed("Latin Modern Roman") && !installed("CMU Serif"));
    let source = corpus("letters_classic.pdf");
    let before = PopplerDocument::open(&source).unwrap();
    for (word, style) in WORDS {
        let edit = change(word, &format!("{word}g"));
        let review = review_text_edit(&source, None, &[], &edit);
        assert_eq!(review.verdict, TextEditability::OkWithFallbackFont, "{style}");
        let used = review.substitute.unwrap();
        assert!(!used.equal, "{style}: {}", used.family);
        let saved = save(&source, &format!("other-{word}"), vec![edit]);
        let after = PopplerDocument::open(&saved.0).unwrap();
        // Narrower, its "g" may be where the word was: only the top counts.
        let area = place(&before, word);
        let ((old, top, _), (new, new_top, _)) = (ink(&before, area), ink(&after, area));
        let (ink, rows) = (new / old, top.abs_diff(new_top));
        println!("{style}: {}, ink {ink:.2}, {rows} rows", used.family);
        // It is another font: near, but not the same.
        assert!((0.6..1.6).contains(&ink) && rows <= 10, "{style}: {}, ink {ink:.2}, {rows} rows", used.family);
    }
}

#[test]
fn a_letter_that_no_font_can_have_is_refused() {
    let review = review_text_edit(&corpus("letters_classic.pdf"), None, &[], &change("luna", "luna\u{10FFFD}"));
    assert_eq!((review.verdict, review.substitute), (TextEditability::UnsupportedChars, None));
}
