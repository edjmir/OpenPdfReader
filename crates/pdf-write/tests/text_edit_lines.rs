//! Editing part of a line leaves the rest of it as it was, in PDFs made by the
//! programs people use (`tests/corpus/generate_typeset.py`).

use std::path::{Path, PathBuf};
use std::process::Command;

use lopdf::{dictionary, Dictionary, Document, Object, Stream};
use pdf_core::{PageRect, PdfDocument, RenderedPage, Rotation, TextEdit};
use pdf_render::PopplerDocument;
use pdf_write::{
    review_text_edit, save_encrypted, save_with_edits, Edits, Encryption, Permissions, TextEditReview, TextEditability,
    UnsafeEdit,
};

const PROGRAMS: [&str; 4] = ["pdftex", "luatex", "xetex", "libreoffice"];
const LINE: &str = "Hola mundo, me gusta mucho el clima hoy";
const SCALE: f64 = 2.0;

fn typeset(program: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../tests/corpus/typeset_{program}.pdf"))
}

fn temporary(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("openpdfreader-lines-{}-{name}.pdf", std::process::id()))
}

fn change(original: &str, replacement: &str) -> TextEdit {
    TextEdit {
        original: original.to_owned(),
        replacement: replacement.to_owned(),
        allow_fallback_font: true,
        ..TextEdit::default()
    }
}

fn changes(changes: &[(&str, &str)]) -> Edits {
    Edits { text_edits: changes.iter().map(|(old, new)| change(old, new)).collect(), ..Edits::default() }
}

/// A document that goes away with its file.
struct Opened(PopplerDocument, PathBuf);

impl Drop for Opened {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.1);
    }
}

fn edited(source: &Path, name: &str, edits: &[(&str, &str)]) -> Opened {
    let target = temporary(name);
    save_with_edits(source, &target, &changes(edits)).unwrap();
    Opened(PopplerDocument::open(&target).unwrap(), target)
}

fn place(document: &PopplerDocument, text: &str) -> PageRect {
    let found = document.find_text(0, text).unwrap();
    assert_eq!(found.len(), 1, "“{text}” is there {} times", found.len());
    found[0]
}

fn picture(document: &PopplerDocument) -> RenderedPage {
    document.render_page(0, SCALE, Rotation::R0).unwrap()
}

/// The text of the page as it is copied, with one space between words.
fn copied(document: &PopplerDocument) -> String {
    let (width, height) = document.page_size(0).unwrap();
    let (text, _) = document.select_text(0, (0.0, 0.0), (width, height)).unwrap();
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The part of the page where two pictures differ, in points.
fn difference(before: &RenderedPage, after: &RenderedPage) -> Option<PageRect> {
    assert_eq!((before.width, before.height), (after.width, after.height));
    let (mut left, mut top, mut right, mut bottom) = (usize::MAX, usize::MAX, 0, 0);
    let pixels = before.pixels.chunks_exact(4).zip(after.pixels.chunks_exact(4)).enumerate();
    for (index, _) in pixels.filter(|(_, (before, after))| before != after) {
        let (x, y) = (index % before.width as usize, index / before.width as usize);
        (left, right) = (left.min(x), right.max(x + 1));
        (top, bottom) = (top.min(y), bottom.max(y + 1));
    }
    let point = |pixels: usize| pixels as f64 / SCALE;
    (left != usize::MAX).then(|| PageRect {
        x: point(left),
        y: point(top),
        width: point(right - left),
        height: point(bottom - top),
    })
}

/// Everything that differs is on the line of `old`, and not before it.
fn only_changes_from(before: &PopplerDocument, after: &PopplerDocument, old: PageRect, case: &str) {
    let changed = difference(&picture(before), &picture(after)).unwrap();
    assert!(changed.x > old.x - 1.5, "{case}: {changed:?} before {old:?}");
    assert!(changed.y > old.y - 3.0, "{case}: {changed:?} above {old:?}");
    assert!(changed.y + changed.height < old.y + old.height + 3.0, "{case}: {changed:?} below {old:?}");
}

#[test]
fn any_part_of_a_line_can_change_and_the_rest_only_moves() {
    let cases = [
        // The start, the middle and the end.
        ("Hola mundo", "Adiós mundo"),
        ("gusta", "encanta"),
        ("hoy", "mañana"),
        // Shorter, longer, and the same letters: exactly as long.
        ("mucho", "un"),
        ("me gusta", "a mí me gusta siempre"),
        ("clima", "malic"),
        // Several words, accents and ñ.
        ("gusta mucho", "encantó muchísimo, ¿sabéis?, el año pasado"),
        // A word less.
        ("mucho ", ""),
        ("Hola mundo, ", ""),
        (" hoy", ""),
    ];
    for program in PROGRAMS {
        let before = PopplerDocument::open(&typeset(program)).unwrap();
        let text = copied(&before);
        for (index, (old, new)) in cases.into_iter().enumerate() {
            let case = format!("{program}: {old} → {new}");
            let after = edited(&typeset(program), &format!("part-{program}-{index}"), &[(old, new)]);

            // The words come out apart, all of them, both when copied and searched.
            let line = LINE.replacen(old, new, 1);
            assert_eq!(copied(&after.0), text.replacen(LINE, line.trim(), 1), "{case}");
            place(&after.0, line.trim());

            only_changes_from(&before, &after.0, place(&before, LINE), &case);
            let (kept, rest) = LINE.split_once(old).unwrap();
            if !kept.trim().is_empty() {
                let kept = place(&before, kept.trim());
                let changed = difference(&picture(&before), &picture(&after.0)).unwrap();
                assert!(changed.x > kept.x + kept.width - 1.5, "{case}: {changed:?}");
            }
            // The words after it are as far from each other as they were.
            let rest: Vec<&str> = rest.split_whitespace().filter(|word| word.len() > 3).collect();
            for pair in rest.windows(2) {
                let gap = |document| place(document, pair[1]).x - place(document, pair[0]).x;
                assert!((gap(&before) - gap(&after.0)).abs() < 0.05, "{case}");
            }
        }
    }
}

#[test]
fn what_follows_moves_by_the_difference_in_width() {
    for program in PROGRAMS {
        let before = PopplerDocument::open(&typeset(program)).unwrap();
        let after = edited(&typeset(program), &format!("width-{program}"), &[("gusta", "gustaba")]);
        let wider = place(&after.0, "gustaba").width - place(&before, "gusta").width;
        let moved = place(&after.0, "clima").x - place(&before, "clima").x;
        assert!((moved - wider).abs() < 0.3, "{program}: {moved} instead of {wider}");
        // And nothing when it is as long. (LibreOffice sets letters a few
        // hundredths of a point away from where the font has them.)
        let after = edited(&typeset(program), &format!("same-{program}"), &[("gusta", "satug")]);
        let moved = place(&after.0, "clima").x - place(&before, "clima").x;
        assert!(moved.abs() < 0.1, "{program}: {moved}");
        if program != "libreoffice" {
            let old = place(&before, "gusta");
            let changed = difference(&picture(&before), &picture(&after.0)).unwrap();
            assert!(changed.x + changed.width < old.x + old.width + 1.5, "{program}: {changed:?} {old:?}");
        }
    }
}

#[test]
fn a_line_can_change_twice() {
    for program in PROGRAMS {
        // In one go, the second time what the first one wrote.
        let steps = [("Hola mundo", "Adiós mundo"), ("gusta", "gustaba"), ("Adiós", "Hasta luego,")];
        let line = "Hasta luego, mundo, me gustaba mucho el clima hoy";
        let together = edited(&typeset(program), &format!("twice-{program}"), &steps);
        place(&together.0, line);

        // In a file for each.
        let first = edited(&typeset(program), &format!("first-{program}"), &steps[..1]);
        let second = edited(&first.1, &format!("second-{program}"), &steps[1..2]);
        let third = edited(&second.1, &format!("third-{program}"), &steps[2..]);
        place(&third.0, line);
        let (one, other) = (place(&together.0, "clima"), place(&third.0, "clima"));
        assert!((one.x - other.x).abs() < 0.05, "{program}: {one:?} {other:?}");

        // And back: where it was.
        let before = PopplerDocument::open(&typeset(program)).unwrap();
        let back = edited(&first.1, &format!("back-{program}"), &[("Adiós mundo", "Hola mundo")]);
        assert_eq!(copied(&back.0), copied(&before));
        let (one, other) = (place(&before, "clima"), place(&back.0, "clima"));
        assert!((one.x - other.x).abs() < 0.3, "{program}: {one:?} {other:?}");
    }
}

#[test]
fn bold_italics_and_a_formula_after_the_change_move_with_it() {
    for program in PROGRAMS {
        let before = PopplerDocument::open(&typeset(program)).unwrap();
        let after = edited(&typeset(program), &format!("mixed-{program}"), &[("El valor", "El precio medio")]);
        let old = place(&before, "El valor");
        let moved = place(&after.0, "sale").x - place(&before, "sale").x;
        assert!(moved > 10.0);
        for word in ["muy alto", "bastante raro", "aquí"] {
            let near = |document: &PopplerDocument| {
                let all = document.find_text(0, word).unwrap();
                *all.iter().find(|place| (place.y - old.y).abs() < 6.0).unwrap()
            };
            let (from, to) = (near(&before), near(&after.0));
            assert!((to.x - from.x - moved).abs() < 0.05, "{program}: {word}");
            assert!((to.width - from.width).abs() < 0.05 && (to.y - from.y).abs() < 0.05, "{program}: {word}");
        }

        // The formula, fraction bar and exponent included, is the same drawing:
        // moved by whole pixels, it is the same picture but for the smoothing.
        let ink = |document: &PopplerDocument, shift: f64| {
            let start = near_formula(document, old) + shift;
            let page = picture(document);
            let columns = (start * SCALE) as usize..((start + 45.0) * SCALE) as usize;
            let rows = ((old.y - 8.0) * SCALE) as usize..((old.y + old.height + 8.0) * SCALE) as usize;
            rows.flat_map(|y| columns.clone().map(move |x| (y * page.width as usize + x) * 4))
                .map(|at| 255.0 - f64::from(page.pixels[at]))
                .sum::<f64>()
        };
        let (one, other) = (ink(&before, 0.0), ink(&after.0, 0.0));
        assert!((one - other).abs() < 0.03 * one, "{program}: {one} {other}");
    }
}

/// Where the formula starts on the line at `line`: after the italics.
fn near_formula(document: &PopplerDocument, line: PageRect) -> f64 {
    let all = document.find_text(0, "raro de").unwrap();
    let words = all.iter().find(|place| (place.y - line.y).abs() < 6.0).unwrap();
    words.x + words.width + 1.0
}

#[test]
fn underlines_and_links_stay_with_their_words() {
    for program in PROGRAMS {
        let before = PopplerDocument::open(&typeset(program)).unwrap();
        let after = edited(
            &typeset(program),
            &format!("link-{program}"),
            &[("Lee la guía", "Lee con calma la guía"), ("El plazo", "El nuevo plazo")],
        );
        let link = |document: &PopplerDocument| {
            let links = document.links(0).unwrap();
            assert_eq!(links.len(), 1);
            links[0].rect.x - place(document, "esta página").x
        };
        assert!((link(&before) - link(&after.0)).abs() < 0.1, "{program}: {} {}", link(&before), link(&after.0));

        // The line under the words: as much ink there as before.
        let under = |document: &PopplerDocument| {
            let words = place(document, "subrayado");
            let page = picture(document);
            let bottom = ((words.y + words.height) * SCALE) as usize;
            let middle = ((words.x + words.width / 2.0) * SCALE) as usize;
            (bottom - 6..bottom + 10).any(|y| page.pixels[(y * page.width as usize + middle) * 4] < 160)
                && place(document, "subrayado aquí").width > 0.0
        };
        assert!(under(&before) && under(&after.0), "{program}");
    }
}

#[test]
fn other_columns_and_cells_stay_where_they_are() {
    for program in PROGRAMS {
        let before = PopplerDocument::open(&typeset(program)).unwrap();
        for (index, (old, new, still)) in [
            ("columna izquierda", "parte", "columna derecha"),
            ("izquierda tiene", "tuvo", "columna derecha"),
            ("Ana Ruiz", "Eva Paz", "Lugo"),
            ("Lugo", "Orense", "25"),
        ]
        .into_iter()
        .enumerate()
        {
            let after = edited(&typeset(program), &format!("cells-{program}-{index}"), &[(old, new)]);
            let changed = difference(&picture(&before), &picture(&after.0)).unwrap();
            let limit = place(&before, still).x;
            assert!(changed.x + changed.width < limit, "{program}: {old} → {new} moves “{still}”");
        }
    }
}

#[test]
fn a_justified_line_keeps_its_spaces() {
    for program in PROGRAMS {
        let before = PopplerDocument::open(&typeset(program)).unwrap();
        let after = edited(&typeset(program), &format!("justified-{program}"), &[("valles", "prados verdes")]);
        only_changes_from(&before, &after.0, place(&before, "valles"), program);
        let gap = |document: &PopplerDocument, left: &str, right: &str| {
            let both = place(document, &format!("{left} {right}"));
            let near = |word: &str| {
                let found = document.find_text(0, word).unwrap();
                found.iter().find(|place| (place.y - both.y).abs() < 2.0 && place.x >= both.x - 0.1).unwrap().width
            };
            both.width - near(left) - near(right)
        };
        let usual = gap(&before, "llega", "despacio");
        for (left, right) in [("llega", "despacio"), ("prados", "verdes"), ("consigo", "una")] {
            let found = gap(&after.0, left, right);
            assert!((found - usual).abs() < 0.4, "{program}: {left} {right}: {found} instead of {usual}");
        }
    }
}

#[test]
fn a_protected_copy_has_the_same_change() {
    if Command::new("qpdf").arg("--version").output().is_err() {
        eprintln!("skipping: qpdf is not installed");
        return;
    }
    for program in PROGRAMS {
        let steps = [("Hola mundo", "Adiós mundo")];
        let plain = edited(&typeset(program), &format!("plain-{program}"), &steps);
        let target = temporary(&format!("protected-{program}"));
        let encryption = Encryption {
            user_password: "clave".to_owned(),
            owner_password: "clave".to_owned(),
            permissions: Permissions::default(),
        };
        save_encrypted(&typeset(program), &target, &changes(&steps), &encryption).unwrap();
        let protected = Opened(PopplerDocument::open_with_password(&target, "clave").unwrap(), target);
        assert!(difference(&picture(&plain.0), &picture(&protected.0)).is_none(), "{program}");
        assert_eq!(copied(&plain.0), copied(&protected.0));
    }
}

#[test]
fn another_reader_agrees() {
    // MuPDF shares no code with Poppler.
    if Command::new("mutool").arg("-v").output().is_err() {
        eprintln!("skipping: mutool is not installed");
        return;
    }
    let run = |path: &Path, format: &str, more: &[&str]| {
        Command::new("mutool").args(["draw", "-q", "-F", format]).args(more).arg(path).output().unwrap().stdout
    };
    for program in PROGRAMS {
        let after = edited(&typeset(program), &format!("other-{program}"), &[("Hola mundo", "Adiós mundo")]);
        let words = |path: &Path| {
            let text = String::from_utf8_lossy(&run(path, "txt", &[])).into_owned();
            text.split_whitespace().collect::<Vec<_>>().join(" ")
        };
        assert_eq!(words(&after.1), words(&typeset(program)).replacen("Hola", "Adiós", 1), "{program}");
        // Below the line, the same pixels.
        let below = |path: &Path| {
            let picture = run(path, "pgm", &["-r", "72"]);
            let height = place(&after.0, "Adiós mundo");
            picture[picture.len() - (picture.len() as f64 * (1.0 - (height.y + height.height + 6.0) / after.0.page_size(0).unwrap().1)) as usize..].to_vec()
        };
        assert!(below(&after.1) == below(&typeset(program)), "{program}");
    }
}

#[test]
fn a_line_that_does_not_fit_is_said() {
    for program in PROGRAMS {
        let review = |old: &str, new: &str| review_text_edit(&typeset(program), None, &[], &change(old, new)).crowding;
        assert_eq!(review("Hola mundo", "Adiós mundo"), Default::default(), "{program}");
        assert_eq!(review("valles", "ríos"), Default::default(), "{program}");
        assert_eq!(review("Lugo", "Lu"), Default::default(), "{program}");

        let long = "Hola a todas las personas que han venido a pasar la tarde con sus familias";
        let past = review("Hola mundo", long);
        assert!(past.past_margin && !past.overlaps, "{program}: {past:?}");
        // A justified line is full already.
        assert!(review("valles", "valles verdes").past_margin, "{program}");
        // Onto the next column, and onto the next cell.
        assert!(review("izquierda tiene", "de la parte más izquierda siempre tiene").overlaps, "{program}");
        assert!(review("Lugo", "Santiago de Compostela y alrededores").overlaps, "{program}");
    }
}

/// A page of 300×100 points with `content`, in Helvetica as `F1`.
fn page_with(name: &str, content: &str, resources: Dictionary) -> PathBuf {
    let mut document = Document::with_version("1.5");
    let font = document.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding",
    });
    let mut resources = resources;
    resources.set("Font", dictionary! { "F1" => font });
    let content = document.add_object(Stream::new(Dictionary::new(), content.as_bytes().to_vec()));
    let pages = document.new_object_id();
    let page = document.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => content, "Resources" => resources,
        "MediaBox" => vec![0.into(), 0.into(), 300.into(), 100.into()],
    });
    document.objects.insert(
        pages,
        Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }),
    );
    let catalog = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    document.trailer.set("Root", catalog);
    let path = temporary(name);
    document.save(&path).unwrap();
    path
}

#[test]
fn what_cannot_be_done_safely_is_refused_and_leaves_no_file() {
    let review = |path: &Path, old: &str, new: &str| -> TextEditReview {
        let review = review_text_edit(path, None, &[], &change(old, new));
        let target = temporary("refused");
        if review.verdict != TextEditability::Ok {
            assert!(save_with_edits(path, &target, &changes(&[(old, new)])).is_err());
            assert!(!target.exists());
        }
        review
    };
    let cases = [
        ("lines", "BT /F1 12 Tf 20 60 Td (one two) Tj 0 -20 Td (three four) Tj ET", "two three", UnsafeEdit::SeveralLines),
        ("ocr", "BT 3 Tr /F1 12 Tf 20 60 Td (one two three) Tj ET", "two", UnsafeEdit::Invisible),
        ("vector", "BT /F1 0 Tf 20 60 Td (one two three) Tj ET", "two", UnsafeEdit::UnknownPlace),
    ];
    for (name, content, old, why) in cases {
        let path = page_with(name, content, Dictionary::new());
        assert_eq!(review(&path, old, "x").verdict, TextEditability::Unsafe(why), "{name}");
        std::fs::remove_file(path).unwrap();
    }
}

#[test]
fn words_drawn_one_by_one_move_too() {
    // Every word an operator, or a text object, of its own; word and character
    // spacing, and text that is stretched.
    let cases = [
        "BT /F1 12 Tf 20 60 Td (one) Tj 30 0 Td (two) Tj 30 0 Td (three) Tj ET BT /F1 12 Tf 110 60 Td (four) Tj ET",
        "BT /F1 12 Tf 1 0 0 1 20 60 Tm (one) Tj 1 0 0 1 50 60 Tm (two) Tj 1 0 0 1 80 60 Tm (three) Tj 1 0 0 1 110 60 Tm (four) Tj ET",
        "BT /F1 12 Tf 6 Tw 1 Tc 20 60 Td (one two three four) Tj ET",
        "BT /F1 12 Tf 80 Tz 6 Tw 20 60 Td [(one) -200 ( two) 50 ( three four)] TJ ET",
        "q 2 0 0 2 0 0 cm BT /F1 6 Tf 10 30 Td (one two three four) Tj ET Q",
    ];
    for (index, content) in cases.into_iter().enumerate() {
        let content = format!("{content} BT /F1 12 Tf 20 30 Td (below it all) Tj ET");
        let path = page_with(&format!("spread-{index}"), &content, Dictionary::new());
        let before = PopplerDocument::open(&path).unwrap();
        let after = edited(&path, &format!("spread-after-{index}"), &[("two", "twenty")]);
        assert_eq!(copied(&after.0), "one twenty three four below it all", "{content}");
        let wider = place(&after.0, "twenty").width - place(&before, "two").width;
        for word in ["three", "four"] {
            let moved = place(&after.0, word).x - place(&before, word).x;
            assert!((moved - wider).abs() < 1.2, "{content}: {word} moved {moved}, not {wider}");
        }
        assert_eq!(place(&after.0, "below").x, place(&before, "below").x);
        std::fs::remove_file(path).unwrap();
    }
}

#[test]
fn a_page_drawn_by_two_pages_is_not_changed_behind_the_back_of_one() {
    let path = page_with("shared", "BT /F1 12 Tf 20 60 Td (one two three) Tj ET", Dictionary::new());
    let mut document = Document::load(&path).unwrap();
    let page = document.get_pages()[&1];
    let copy = document.get_dictionary(page).unwrap().clone();
    let pages = copy.get(b"Parent").unwrap().as_reference().unwrap();
    let copy = document.add_object(copy);
    let list = document.get_dictionary_mut(pages).unwrap();
    list.set("Kids", vec![page.into(), copy.into()]);
    list.set("Count", 2);
    document.save(&path).unwrap();
    assert_eq!(
        review_text_edit(&path, None, &[], &change("two", "2")).verdict,
        TextEditability::SharedAcrossPages
    );
    std::fs::remove_file(path).unwrap();
}

#[test]
fn a_picture_inside_the_content_survives_a_change_of_text() {
    let content = "q 20 0 0 20 200 40 cm BI /W 2 /H 2 /CS /G /BPC 8 ID \u{1}\u{40}\u{7f}\u{20} EI Q \
                   BT /F1 12 Tf 20 60 Td (one two three) Tj ET";
    let path = page_with("inline", content, Dictionary::new());
    let before = PopplerDocument::open(&path).unwrap();
    let after = edited(&path, "inline-after", &[("two", "2")]);
    let changed = difference(&picture(&before), &picture(&after.0)).unwrap();
    assert!(changed.x + changed.width < 150.0, "{changed:?}");
    assert_eq!(copied(&after.0), "one 2 three");
    std::fs::remove_file(path).unwrap();
}

#[test]
fn the_dots_of_a_table_of_contents_stay_lined_up() {
    let content = "BT /F1 12 Tf 20 60 Td (Heat source) Tj 80 0 Td [(.) -500 (.) -500 (.) -500 (.) -500 (.) -500 (.)] TJ 90 0 Td (30) Tj ET";
    let path = page_with("dots", content, Dictionary::new());
    let before = PopplerDocument::open(&path).unwrap();
    let after = edited(&path, "dots-after", &[("source", "sources")]);
    let changed = difference(&picture(&before), &picture(&after.0)).unwrap();
    assert!(changed.x + changed.width < 99.5, "{changed:?}");
    std::fs::remove_file(path).unwrap();
}

#[test]
fn a_word_is_not_looked_for_across_two() {
    let path = page_with("across", "BT /F1 12 Tf 20 60 Td (entre los tres) Tj 0 -20 Td (entre si) Tj ET", Dictionary::new());
    let after = edited(&path, "across-after", &[("tres", "dos")]);
    assert_eq!(copied(&after.0), "entre los dos entre si");
    let path_two = page_with("across-two", "BT /F1 12 Tf 20 60 Td (entre si) Tj 0 -20 Td (los tres) Tj ET", Dictionary::new());
    let after = edited(&path_two, "across-two-after", &[("tres", "dos")]);
    assert_eq!(copied(&after.0), "entre si los dos");
    for path in [path, path_two] {
        std::fs::remove_file(path).unwrap();
    }
}
